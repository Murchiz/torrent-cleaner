use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread;

use anyhow::{Context, ensure};

use super::*;
use crate::integrity::PieceState;
use crate::qbittorrent::{
    Client, Entry,
    credentials::{self, Credentials, Login},
};
use crate::ui::LibraryRow;

type State = Rc<RefCell<AppState>>;

#[derive(Default)]
pub(super) struct Library {
    client: Option<Client>,
    entries: Vec<Entry>,
    // None = manually picked sources; false = never scan the shared save folder.
    pub dedicated: Option<bool>,
    cancel: Option<Arc<AtomicBool>>,
}

impl AppState {
    pub(super) fn sync_library(&self, win: &MainWindow) {
        let matched = self.torrent.as_ref().and_then(|t| {
            self.library
                .entries
                .iter()
                .find(|entry| entry.matches(&t.info_hash))
        });
        win.set_qb_matched(matched.is_some() && self.folder.is_some());
        win.set_qb_imported(self.library.dedicated.is_some());
        win.set_qb_shared(self.library.dedicated == Some(false));
        win.set_qb_name(matched.map(|e| e.name.as_str()).unwrap_or_default().into());
    }

    fn show_library(&self, win: &MainWindow, query: &str) {
        let query = query.trim().to_lowercase();
        let rows = self
            .library
            .entries
            .iter()
            .filter(|entry| {
                query.is_empty()
                    || entry.name.to_lowercase().contains(&query)
                    || entry.hash.contains(&query)
            })
            .map(|entry| LibraryRow {
                name: entry.name.as_str().into(),
                hash: entry.hash.as_str().into(),
                path: entry.content_path.to_string_lossy().as_ref().into(),
                status: format!("{} · {:.1}%", entry.status(), entry.progress * 100.).into(),
            })
            .collect::<Vec<_>>();
        win.set_qb_rows(Rc::new(VecModel::from(rows)).into());
        self.sync_library(win);
    }

    fn show_pieces(
        &mut self,
        win: &MainWindow,
        pieces: Vec<PieceState>,
        checked: bool,
    ) -> Result<()> {
        self.refresh(win, None)?;
        let torrent = self.torrent.clone().context("No torrent selected")?;
        let inspector = Inspector::new(torrent, pieces);
        let page = inspector.first_page();
        let label = if checked { "Rechecked" } else { "Snapshot" };
        win.set_status_message(
            format!(
                "qBittorrent · {label} · {} available · {} unavailable · {} downloading",
                page.valid, page.unavailable, page.downloading
            )
            .into(),
        );
        win.set_has_issues(page.valid != page.total);
        win.set_progress(page.valid as f32 / page.total.max(1) as f32);
        win.set_piece_page(page);
        win.set_qb_map(true);
        win.set_qb_checked(checked);
        self.inspector = Some(inspector);
        Ok(())
    }
}

fn error(win: &MainWindow, err: anyhow::Error) {
    win.set_qb_message(format!("{err:#}").into());
    report(win, Err(err));
}

// Only the worker does HTTP. Serialize jobs with the native verifier; the UI
// timer owns the completion callback, never credentials or a strong window.
fn run<T: Send + 'static>(
    win: &MainWindow,
    state: &State,
    message: &str,
    monitor: bool,
    work: impl FnOnce(Arc<AtomicBool>, Sender<(String, f64)>) -> Result<T> + Send + 'static,
    finish: impl FnOnce(&mut AppState, &MainWindow, T) -> Result<()> + 'static,
) {
    if win.get_busy() {
        return;
    }
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let job = thread::Builder::new()
        .name("qbit-api".into())
        .spawn(move || work(flag, tx));
    let mut job = match job {
        Ok(job) => Some((job, finish)),
        Err(e) => return error(win, e.into()),
    };
    win.set_busy(true);
    win.set_qb_monitor(monitor);
    win.set_qb_message(message.into());
    if !win.get_library_open() {
        win.set_status_message(message.into());
        win.set_piece_status("".into());
        win.set_progress(0.);
        win.set_has_issues(false);
    }
    state.borrow_mut().library.cancel = Some(cancel);
    let weak = win.as_weak();
    let weak_state = Rc::downgrade(state);
    state
        .borrow()
        .timer
        .start(TimerMode::Repeated, Duration::from_millis(100), move || {
            let (Some(win), Some(state)) = (weak.upgrade(), weak_state.upgrade()) else {
                return;
            };
            for (message, progress) in rx.try_iter() {
                win.set_status_message(message.into());
                win.set_progress(progress.clamp(0., 1.) as f32);
            }
            if job.as_ref().is_some_and(|(thread, _)| thread.is_finished()) {
                let mut state = state.borrow_mut();
                state.timer.stop();
                state.library.cancel = None;
                win.set_busy(false);
                win.set_qb_monitor(false);
                win.set_qb_message("".into());
                let (thread, finish) = job.take().unwrap();
                let result = thread
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("qBittorrent worker failed")))
                    .and_then(|result| finish(&mut state, &win, result));
                if let Err(err) = result {
                    error(&win, err);
                }
            }
        });
}

fn connect(win: &MainWindow, state: &State, login: Login, remember: bool) {
    run(
        win,
        state,
        "Connecting to local Web UI…",
        false,
        move |_, _| {
            let client = Client::connect(&login)?;
            let entries = client.library()?;
            if remember {
                credentials::save(&login)?;
            } else {
                credentials::forget()?;
            }
            Ok((client, entries))
        },
        |state, win, (client, entries)| {
            win.set_qb_version(client.version.as_str().into());
            state.library.client = Some(client);
            state.library.entries = entries;
            state.show_library(win, "");
            if !win.get_library_open() {
                win.set_status_message("Connected to qBittorrent.".into());
            }
            Ok(())
        },
    );
}

pub(super) fn setup(window: &MainWindow, state: &State) {
    window.on_qb_connect({
        let weak = window.as_weak();
        let state = state.clone();
        move |port, use_key, user, secret, remember| {
            let Some(win) = weak.upgrade() else { return };
            let Ok(port) = port.parse::<u16>() else {
                win.set_qb_message("Enter a port from 1 to 65535.".into());
                return;
            };
            let auth = if use_key {
                Credentials::ApiKey {
                    api_key: secret.trim().to_owned(),
                }
            } else {
                Credentials::Password {
                    user: user.to_string(),
                    password: secret.to_string(),
                }
            };
            connect(&win, &state, Login { port, auth }, remember);
        }
    });
    window.on_qb_disconnect({
        let state = state.clone();
        let weak = window.as_weak();
        move || {
            let Some(win) = weak.upgrade() else { return };
            if let Err(e) = credentials::forget() {
                return error(&win, e);
            }
            let mut state = state.borrow_mut();
            if let Some(client) = state.library.client.take() {
                let _ = thread::Builder::new().spawn(move || client.logout());
            }
            let imported = state.library.dedicated.is_some();
            state.library = Library::default();
            win.set_qb_version("".into());
            win.set_qb_message("Disconnected. Saved login removed.".into());
            if imported {
                state.torrent = None;
                state.folder = None;
                win.set_torrent_path("".into());
                win.set_folder_path("".into());
            }
            state.show_library(&win, "");
            if imported || win.get_qb_map() {
                report(&win, state.refresh(&win, None));
            }
        }
    });
    window.on_qb_search({
        let state = state.clone();
        let weak = window.as_weak();
        move |query| {
            if let Some(win) = weak.upgrade() {
                state.borrow().show_library(&win, &query);
            }
        }
    });
    window.on_qb_refresh({
        let state = state.clone();
        let weak = window.as_weak();
        move || {
            let Some(win) = weak.upgrade() else { return };
            let Some(client) = state.borrow().library.client.clone() else {
                return;
            };
            run(
                &win,
                &state,
                "Refreshing library…",
                false,
                move |_, _| client.library(),
                |state, win, entries| {
                    state.library.entries = entries;
                    state.show_library(win, "");
                    Ok(())
                },
            );
        }
    });
    window.on_qb_open({
        let state = state.clone();
        let weak = window.as_weak();
        move |hash| {
            let Some(win) = weak.upgrade() else { return };
            let Some(client) = state.borrow().library.client.clone() else {
                return;
            };
            run(
                &win,
                &state,
                "Loading torrent metadata…",
                false,
                move |_, _| {
                    let import = client.import(&hash)?;
                    let pieces = client.pieces(&import.torrent, &import.folder)?;
                    Ok((import, pieces))
                },
                |state, win, (import, pieces)| {
                    state.library.dedicated = Some(import.dedicated);
                    win.set_torrent_path(import.entry.name.as_str().into());
                    win.set_folder_path(import.folder.to_string_lossy().as_ref().into());
                    state.folder = Some(import.folder);
                    state.torrent = Some(Arc::new(import.torrent));
                    win.set_library_open(false);
                    state.show_pieces(win, pieces, false)
                },
            );
        }
    });
    window.on_qb_check({
        let state = state.clone();
        let weak = window.as_weak();
        move |repair| {
            if let Some(win) = weak.upgrade() {
                check(&win, &state, repair);
            }
        }
    });
    window.on_qb_cancel({
        let state = state.clone();
        move || {
            if let Some(cancel) = &state.borrow().library.cancel {
                cancel.store(true, Ordering::Relaxed);
            }
        }
    });
    match credentials::load() {
        Ok(Some(login)) => connect(window, state, login, true),
        Err(e) => error(window, e),
        _ => {}
    }
}

pub(super) fn check(win: &MainWindow, state: &State, repair: bool) {
    let current = state.borrow();
    let (Some(client), Some(torrent), Some(folder)) = (
        current.library.client.clone(),
        current.torrent.clone(),
        current.folder.clone(),
    ) else {
        return;
    };
    let checked = win.get_qb_checked();
    // Keep the last map available on a failed preflight, but a retry must
    // recheck before it can start the torrent.
    win.set_qb_checked(false);
    win.set_inspecting(false);
    drop(current);
    run(
        win,
        state,
        "Validating qBittorrent paths…",
        true,
        move |cancel, tx| {
            let progress = |message: &str, fraction| {
                let _ = tx.send((message.to_owned(), fraction));
            };
            if !(repair && checked) {
                let pieces = client.recheck(&torrent, &folder, &cancel, progress)?;
                if !repair || pieces.iter().all(|p| *p == PieceState::Valid) {
                    return Ok((pieces, true));
                }
            }
            let pieces = client.repair(&torrent, &folder, &cancel, progress)?;
            Ok((pieces, false))
        },
        |state, win, (pieces, checked)| state.show_pieces(win, pieces, checked),
    );
}

fn remove(state: &mut AppState, win: &MainWindow) -> Result<()> {
    let folder = state.folder.as_ref().context("Select a folder")?;
    ensure!(
        state.library.dedicated != Some(false),
        "Cannot clean a shared download folder"
    );
    let result = cleanup(folder, &state.candidates, |files| {
        move_to_recycle_bin(files, &DeleteOptions::default(), None, None)
    });
    result.and(state.refresh(win, None))
}

pub(super) fn delete(win: &MainWindow, state: &State) {
    let current = state.borrow();
    let client = current.library.client.clone();
    let imported = current.library.dedicated.is_some();
    let (Some(folder), Some(torrent)) = (current.folder.clone(), current.torrent.clone()) else {
        return;
    };
    drop(current);
    if let Some(client) = client {
        run(
            win,
            state,
            "Checking for active downloads…",
            false,
            move |_, _| client.allow_cleanup(&torrent, &folder, imported),
            |state, win, ()| remove(state, win),
        );
    } else {
        report(win, remove(&mut state.borrow_mut(), win));
    }
}
