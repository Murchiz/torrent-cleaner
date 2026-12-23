use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel};

use crate::deletion::{DeleteOptions, format_size, move_to_recycle_bin};
use crate::integrity::{Progress, SpeedMeter, VerificationResult, verify_torrent_files};
use crate::scanner::{Candidate, cleanup, scan};
use crate::torrent::{Torrent, parse_torrent_file};
use crate::ui::inspector::Inspector;
use crate::ui::{FileItem, MainWindow};

mod library;

#[derive(Default)]
struct FileLists {
    cleanup: Vec<FileItem>,
    manifest: Vec<FileItem>,
    missing: Vec<FileItem>,
}

fn size_change(current: u64, expected: u64) -> String {
    if current == expected {
        return "Same size".into();
    }
    let sign = if current > expected { "+" } else { "−" };
    format!("{sign}{}", format_size(current.abs_diff(expected)))
}

fn file_lists(
    torrent: &Torrent,
    folder: Option<&Path>,
    candidates: &[Candidate],
    verified: Option<&VerificationResult>,
) -> FileLists {
    let mut lists = FileLists::default();
    let mut suspect_rows = HashMap::new();
    for (index, item) in candidates.iter().enumerate() {
        if item.damaged {
            suspect_rows.insert(&item.path, index);
        }
        let relative = folder
            .and_then(|dir| item.path.strip_prefix(dir).ok())
            .unwrap_or(&item.path);
        lists.cleanup.push(FileItem {
            path: relative.to_string_lossy().as_ref().into(),
            current: if item.is_dir {
                "—".into()
            } else {
                format_size(item.size).into()
            },
            kind: if item.is_dir {
                "Empty folder"
            } else {
                "Extra file"
            }
            .into(),
            selected: item.selected,
            ..Default::default()
        });
    }

    let missing: HashSet<_> = verified.iter().flat_map(|v| &v.missing_files).collect();
    let suspect: HashSet<_> = verified.iter().flat_map(|v| &v.corrupted_files).collect();
    for file in &torrent.info.files {
        let path = file.full_path();
        let mut row = FileItem {
            path: path.to_string_lossy().as_ref().into(),
            expected: format_size(file.length).into(),
            current: "—".into(),
            kind: "Torrent".into(),
            ..Default::default()
        };
        if let Some(folder) = folder {
            let full = folder.join(&path);
            let damaged = suspect.contains(&full);
            let index = suspect_rows.get(&full).copied();
            // Reuse the worker's results rather than stat every verified file on the UI thread.
            let current = if missing.contains(&full) {
                None
            } else if let Some(i) = index {
                Some(candidates[i].size)
            } else if verified.is_some() && !damaged {
                Some(file.length)
            } else {
                full.metadata()
                    .ok()
                    .filter(|m| m.is_file())
                    .map(|m| m.len())
            };
            if let Some(size) = current {
                row.current = format_size(size).into();
                if damaged || size != file.length {
                    row.kind = if damaged { "Suspect" } else { "Size differs" }.into();
                    row.warning = true;
                    row.change = size_change(size, file.length).into();
                }
                if let Some(i) = index {
                    lists.cleanup[i] = row.clone();
                    lists.cleanup[i].selected = candidates[i].selected;
                }
            } else {
                row.kind = "Missing".into();
                row.warning = true;
                lists.missing.push(row.clone());
            }
        }
        lists.manifest.push(row);
    }
    lists
}

#[derive(Default)]
struct AppState {
    library: library::Library,
    torrent: Option<Arc<Torrent>>,
    folder: Option<PathBuf>,
    candidates: Vec<Candidate>,
    inspector: Option<Inspector>,
    rows: Rc<VecModel<FileItem>>,
    timer: Timer,
}

impl AppState {
    fn clear_inspector(&mut self, window: &MainWindow) {
        self.inspector = None;
        window.set_qb_map(false);
        window.set_qb_checked(false);
        window.set_inspecting(false);
        window.set_piece_page(Default::default());
    }

    fn refresh(
        &mut self,
        window: &MainWindow,
        verified: Option<(VerificationResult, Vec<Candidate>)>,
    ) -> Result<()> {
        let previous = std::mem::take(&mut self.candidates);
        self.sync_library(window);
        self.clear_inspector(window);
        self.rows.set_vec(Vec::new());
        self.update_selection(window);
        window.set_ready(false);
        window.set_active_tab(0);
        window.set_manifest(Default::default());
        window.set_missing(Default::default());
        window.set_progress(0.);
        window.set_piece_status("".into());
        window.set_has_issues(false);
        let Some(torrent) = &self.torrent else {
            window.set_status_message("Choose a torrent to compare with this folder.".into());
            return Ok(());
        };
        window.set_torrent_size(format_size(torrent.info.total_length).into());
        let verification = if let Some((result, mut candidates)) = verified {
            // Never silently reselect unchecked extras or select files that
            // appeared while a long check was in progress.
            let selected: HashSet<_> = previous
                .iter()
                .filter(|item| item.selected)
                .map(|item| &item.path)
                .collect();
            for item in &mut candidates {
                item.selected &= selected.contains(&item.path);
            }
            self.candidates = candidates;
            Some(result)
        } else {
            if let Some(folder) = &self.folder
                && self.library.dedicated != Some(false)
            {
                self.candidates = scan(folder, torrent, &[])?;
                if self.library.dedicated.is_some() || window.get_qb_matched() {
                    for item in &mut self.candidates {
                        item.selected = false;
                    }
                }
            }
            None
        };
        let lists = file_lists(
            torrent,
            self.folder.as_deref(),
            &self.candidates,
            verification.as_ref(),
        );
        window.set_manifest(Rc::new(VecModel::from(lists.manifest)).into());
        window.set_missing(Rc::new(VecModel::from(lists.missing)).into());
        if self.folder.is_none() {
            window.set_status_message("Choose the folder containing the torrent files.".into());
            return Ok(());
        }
        self.rows.set_vec(lists.cleanup);
        window.set_ready(true);
        self.update_selection(window);
        if let Some(v) = verification {
            let inspector = Inspector::new(torrent.clone(), v.pieces);
            let page = inspector.first_page();
            window.set_progress(1.);
            window.set_piece_status(format!("{} pieces checked", torrent.piece_count()).into());
            window.set_has_issues(
                page.mismatches + page.missing > 0
                    || !v.corrupted_files.is_empty()
                    || !v.missing_files.is_empty(),
            );
            window.set_piece_page(page);
            self.inspector = Some(inspector);
            window.set_status_message(
                format!(
                    "{} valid   •   {} suspect   •   {} missing",
                    v.valid_files,
                    v.corrupted_files.len(),
                    v.missing_files.len()
                )
                .into(),
            );
        } else {
            window.set_status_message(
                "Scan complete. Review the cleanup list before removing items.".into(),
            );
        }
        Ok(())
    }

    fn update_selection(&self, window: &MainWindow) {
        let mut count = 0;
        let mut size = 0;
        for item in self.candidates.iter().filter(|c| c.selected) {
            count += 1;
            size += item.size;
        }
        window.set_selected_count(count);
        window.set_selected_size(format_size(size).into());
    }

    fn select(&mut self, window: &MainWindow, index: Option<usize>, checked: bool) {
        for (i, item) in self.candidates.iter_mut().enumerate() {
            if index.is_none_or(|n| n == i) && item.selected != checked {
                item.selected = checked;
                if let Some(mut row) = self.rows.row_data(i) {
                    row.selected = checked;
                    self.rows.set_row_data(i, row);
                }
            }
        }
        self.update_selection(window);
    }
}

pub struct App {
    window: MainWindow,
}

fn report(window: &MainWindow, result: Result<()>) {
    if let Err(error) = result {
        window.set_has_issues(true);
        window.set_status_message(format!("Error: {error:#}").into());
    }
}

impl App {
    pub fn new() -> Result<Self> {
        Ok(Self {
            window: MainWindow::new()?,
        })
    }

    pub fn run(&mut self) -> Result<()> {
        let window = &self.window;
        let state = Rc::new(RefCell::new(AppState::default()));
        window.set_items(state.borrow().rows.clone().into());
        library::setup(window, &state);

        window.on_select_torrent({
            let weak = window.as_weak();
            let state = state.clone();
            move || {
                let Some(win) = weak.upgrade() else { return };
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Torrent files", &["torrent"])
                    .pick_file()
                {
                    let result = parse_torrent_file(&path).and_then(|torrent| {
                        win.set_torrent_path(path.to_string_lossy().as_ref().into());
                        let mut state = state.borrow_mut();
                        if state.library.dedicated.take().is_some() {
                            state.folder = None;
                            win.set_folder_path("".into());
                        }
                        state.torrent = Some(Arc::new(torrent));
                        state.refresh(&win, None)
                    });
                    report(&win, result);
                }
            }
        });
        window.on_select_folder({
            let weak = window.as_weak();
            let state = state.clone();
            move || {
                let Some(win) = weak.upgrade() else { return };
                if let Some(path) = rfd::FileDialog::new().pick_folder() {
                    win.set_folder_path(path.to_string_lossy().as_ref().into());
                    let mut state = state.borrow_mut();
                    state.folder = Some(path);
                    report(&win, state.refresh(&win, None));
                }
            }
        });
        window.on_toggle_item({
            let weak = window.as_weak();
            let state = state.clone();
            move |index, checked| {
                if let Some(win) = weak.upgrade() {
                    state
                        .borrow_mut()
                        .select(&win, Some(index as usize), checked);
                }
            }
        });
        window.on_toggle_all({
            let weak = window.as_weak();
            let state = state.clone();
            move |checked| {
                if let Some(win) = weak.upgrade() {
                    state.borrow_mut().select(&win, None, checked);
                }
            }
        });
        window.on_delete_selected({
            let weak = window.as_weak();
            let state = state.clone();
            move || {
                let Some(win) = weak.upgrade() else { return };
                library::delete(&win, &state);
            }
        });
        window.on_inspect_piece({
            let weak = window.as_weak();
            let state = state.clone();
            move |index| {
                let Some(win) = weak.upgrade() else { return };
                if let Some(inspector) = &state.borrow().inspector {
                    if (0..win.get_piece_page().total).contains(&index) {
                        win.set_piece_page(inspector.page(index as usize));
                    }
                }
            }
        });
        window.on_verify({
            let weak = window.as_weak();
            move || {
                let Some(win) = weak.upgrade() else { return };
                if win.get_qb_auto() && win.get_qb_matched() {
                    library::check(&win, &state, false);
                    return;
                }
                let mut current = state.borrow_mut();
                let (Some(folder), Some(torrent)) =
                    (current.folder.clone(), current.torrent.clone())
                else {
                    return;
                };
                let total = torrent.piece_count();
                let bytes = torrent.info.total_length;
                let started = Instant::now();
                let mut meter = SpeedMeter::default();
                let done = Arc::new(Mutex::new(Progress::default()));
                let progress = done.clone();
                let shared = current.library.dedicated == Some(false);
                let worker = std::thread::Builder::new().spawn(move || -> Result<_> {
                    let result = verify_torrent_files(&folder, &torrent, |n| {
                        *progress.lock().unwrap() = n;
                    })?;
                    let candidates = if shared {
                        Vec::new()
                    } else {
                        scan(&folder, &torrent, &result.corrupted_files)?
                    };
                    Ok((result, candidates))
                });
                let mut worker = match worker {
                    Ok(handle) => Some(handle),
                    Err(e) => return report(&win, Err(e.into())),
                };
                current.clear_inspector(&win);
                win.set_busy(true);
                win.set_has_issues(false);
                win.set_progress(0.);
                win.set_piece_status(format!("0 / {total} pieces").into());
                win.set_status_message("Checking file integrity…".into());
                // Sample progress on the UI thread instead of queuing an event per piece.
                let weak = weak.clone();
                let state = Rc::downgrade(&state);
                current
                    .timer
                    .start(TimerMode::Repeated, Duration::from_millis(100), move || {
                        let (Some(win), Some(state)) = (weak.upgrade(), state.upgrade()) else {
                            return;
                        };
                        let snapshot = *done.lock().unwrap();
                        win.set_progress(snapshot.processed as f32 / bytes.max(1) as f32);
                        win.set_piece_status(
                            format!("{} / {total} pieces", snapshot.pieces).into(),
                        );
                        win.set_status_message(
                            meter.status(started.elapsed(), snapshot, bytes).into(),
                        );
                        if worker.as_ref().is_some_and(|job| job.is_finished()) {
                            let mut state = state.borrow_mut();
                            state.timer.stop();
                            win.set_busy(false);
                            let result = worker
                                .take()
                                .unwrap()
                                .join()
                                .unwrap_or_else(|_| {
                                    Err(anyhow::anyhow!("Verification stopped unexpectedly"))
                                })
                                .and_then(|v| state.refresh(&win, Some(v)));
                            report(&win, result);
                        }
                    });
            }
        });
        window.run()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::torrent::{TorrentFile, TorrentInfo};
    use sha1::{Digest, Sha1};
    use std::fs;

    #[test]
    fn missing_and_suspect_rows_follow_relative_paths_and_actual_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let torrent = Torrent {
            info_hash: String::new(),
            info: TorrentInfo {
                files: ["short", "long", "changed", "absent", "good"]
                    .into_iter()
                    .map(|name| TorrentFile {
                        path: vec![name.into(), "data".into()],
                        length: 4,
                    })
                    .collect(),
                piece_length: 4,
                pieces: vec![Sha1::digest(b"abcd").into(); 5],
                total_length: 20,
            },
        };
        for (name, data) in [
            ("short", "ab"),
            ("long", "abcdef"),
            ("changed", "abcd"),
            ("good", "abcd"),
        ] {
            fs::create_dir(root.join(name)).unwrap();
            fs::write(root.join(name).join("data"), data).unwrap();
        }
        let unloaded = file_lists(&torrent, None, &[], None);
        assert!(unloaded.missing.is_empty());
        let initial = file_lists(&torrent, Some(root), &[], None);
        assert_eq!(initial.missing.len(), 1);
        assert_eq!(initial.manifest[0].kind, "Size differs");

        fs::write(root.join("changed/data"), "abce").unwrap();
        let result = verify_torrent_files(root, &torrent, |_| {}).unwrap();
        let candidates = scan(root, &torrent, &result.corrupted_files).unwrap();
        let lists = file_lists(&torrent, Some(root), &candidates, Some(&result));
        assert_eq!(lists.missing.len(), 1);
        assert_eq!(
            Path::new(lists.missing[0].path.as_str()),
            Path::new("absent").join("data")
        );
        assert_eq!(lists.missing[0].expected, "4 bytes");
        assert_eq!(lists.missing[0].current, "—");
        assert_eq!(lists.cleanup.len(), 3);
        for (i, (current, change)) in [
            ("2 bytes", "−2 bytes"),
            ("6 bytes", "+2 bytes"),
            ("4 bytes", "Same size"),
        ]
        .into_iter()
        .enumerate()
        {
            let row = &lists.manifest[i];
            assert_eq!(row.kind, "Suspect");
            assert_eq!(row.expected, "4 bytes");
            assert_eq!(row.current, current);
            assert_eq!(row.change, change);
            assert!(!row.selected);
            assert!(lists.cleanup.contains(row));
        }
        assert!(!lists.manifest[4].warning);
    }
}
