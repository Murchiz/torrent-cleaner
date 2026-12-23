use std::rc::Rc;
use std::sync::Arc;

use slint::VecModel;

use super::{FileSpan, PieceKind, PiecePage};
use crate::deletion::format_size;
use crate::integrity::PieceState;
use crate::torrent::Torrent;

// Only materialize one map page and the selected piece's file spans in Slint.
const PAGE_SIZE: usize = 128;

pub struct Inspector {
    torrent: Arc<Torrent>,
    states: Vec<PieceState>,
    file_ends: Vec<u64>,
    issues: Vec<usize>,
    missing: usize,
    unavailable: usize,
    downloading: usize,
    download: u64,
}

impl Inspector {
    pub fn new(torrent: Arc<Torrent>, states: Vec<PieceState>) -> Self {
        let info = &torrent.info;
        let mut end = 0;
        let file_ends = info
            .files
            .iter()
            .map(|file| {
                end += file.length;
                end
            })
            .collect();
        let mut issues = Vec::new();
        let mut missing = 0;
        let mut unavailable = 0;
        let mut downloading = 0;
        let mut download = 0;
        for (index, state) in states.iter().enumerate() {
            if *state != PieceState::Valid {
                issues.push(index);
                missing += usize::from(*state == PieceState::Missing);
                unavailable += usize::from(*state == PieceState::Unavailable);
                downloading += usize::from(*state == PieceState::Downloading);
                let start = index as u64 * info.piece_length;
                download += info.piece_length.min(info.total_length - start);
            }
        }
        Self {
            torrent,
            states,
            file_ends,
            issues,
            missing,
            unavailable,
            downloading,
            download,
        }
    }

    pub fn first_page(&self) -> PiecePage {
        self.page(self.issues.first().copied().unwrap_or(0))
    }

    pub fn page(&self, index: usize) -> PiecePage {
        if index >= self.states.len() {
            return PiecePage::default();
        }
        let first = index / PAGE_SIZE * PAGE_SIZE;
        let last = (first + PAGE_SIZE).min(self.states.len());
        let cells = self.states[first..last]
            .iter()
            .map(|state| match state {
                PieceState::Valid => PieceKind::Valid,
                PieceState::Mismatch => PieceKind::Mismatch,
                PieceState::Missing => PieceKind::Missing,
                PieceState::Unavailable => PieceKind::Unavailable,
                PieceState::Downloading => PieceKind::Downloading,
            })
            .collect::<Vec<_>>();
        let before = self.issues.partition_point(|&i| i < index);
        let after = self.issues.partition_point(|&i| i <= index);

        let info = &self.torrent.info;
        let start = index as u64 * info.piece_length;
        let end = start + info.piece_length.min(info.total_length - start);
        let mut files = Vec::new();
        // Pieces use torrent-wide offsets; the table shows offsets within each file.
        let first_file = self.file_ends.partition_point(|&offset| offset <= start);
        for i in first_file..info.files.len() {
            let file = &info.files[i];
            let file_start = self.file_ends[i] - file.length;
            if file_start >= end {
                break;
            }
            if file.length == 0 {
                continue;
            }
            let from = start.max(file_start) - file_start;
            let to = end.min(self.file_ends[i]) - file_start;
            files.push(FileSpan {
                path: file.full_path().to_string_lossy().as_ref().into(),
                bytes: format!("{from}–{}", to - 1).into(),
            });
        }
        PiecePage {
            total: self.states.len() as i32,
            valid: (self.states.len() - self.issues.len()) as i32,
            missing: self.missing as i32,
            mismatches: (self.issues.len() - self.missing - self.unavailable - self.downloading)
                as i32,
            unavailable: self.unavailable as i32,
            downloading: self.downloading as i32,
            download: format_size(self.download).into(),
            first: first as i32,
            previous_page: if first == 0 {
                -1
            } else {
                (first - PAGE_SIZE) as i32
            },
            next_page: if last == self.states.len() {
                -1
            } else {
                last as i32
            },
            previous_issue: self.issues[..before].last().map_or(-1, |&i| i as i32),
            next_issue: self.issues.get(after).map_or(-1, |&i| i as i32),
            selected: index as i32,
            kind: cells[index - first],
            bytes: format!("{start}–{}", end - 1).into(),
            cells: Rc::new(VecModel::from(cells)).into(),
            files: Rc::new(VecModel::from(files)).into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::torrent::{TorrentFile, TorrentInfo};
    use PieceState::{Mismatch, Missing, Valid};
    use slint::Model;

    fn report(lengths: &[u64], states: Vec<PieceState>) -> Inspector {
        let files = lengths
            .iter()
            .enumerate()
            .map(|(i, &length)| TorrentFile {
                path: vec![format!("file-{i}")],
                length,
            })
            .collect();
        let torrent = Torrent {
            info_hash: String::new(),
            info: TorrentInfo {
                files,
                piece_length: 4,
                pieces: vec![[0; 20]; states.len()],
                total_length: lengths.iter().sum(),
            },
        };
        Inspector::new(Arc::new(torrent), states)
    }

    #[test]
    fn shared_piece_is_counted_once_and_empty_files_are_skipped() {
        let inspector = report(&[6, 0, 5], vec![Valid, Mismatch, Missing]);
        let page = inspector.first_page();
        assert_eq!((page.valid, page.mismatches, page.missing), (1, 1, 1));
        assert_eq!(page.download, "7 bytes");
        assert_eq!(page.selected, 1);
        assert_eq!(page.bytes, "4–7");
        assert_eq!(page.files.row_count(), 2);
        let first = page.files.row_data(0).unwrap();
        assert_eq!(first.path, "file-0");
        assert_eq!(first.bytes, "4–5");
        let second = page.files.row_data(1).unwrap();
        assert_eq!(second.path, "file-2");
        assert_eq!(second.bytes, "0–1");
        let tail = inspector.page(page.next_issue as usize);
        assert_eq!(tail.bytes, "8–10");
        assert_eq!(tail.files.row_data(0).unwrap().bytes, "2–4");
        assert_eq!(tail.previous_issue, 1);
        assert_eq!(tail.next_issue, -1);
    }

    #[test]
    fn issue_navigation_crosses_pages_and_limits_map_size() {
        let mut states = vec![Valid; 300];
        states[0] = Missing;
        states[299] = Mismatch;
        let inspector = report(&[1200], states);
        let page = inspector.first_page();
        assert_eq!(page.cells.row_count(), PAGE_SIZE);
        assert_eq!(page.next_page, PAGE_SIZE as i32);
        assert_eq!(page.previous_page, -1);
        assert_eq!(page.next_issue, 299);
        let tail = inspector.page(299);
        assert_eq!(tail.previous_issue, 0);
        assert_eq!(tail.next_page, -1);
        assert_eq!(tail.first, 256);
        assert_eq!(tail.cells.row_count(), 44);
        assert_eq!(tail.cells.row_data(43), Some(PieceKind::Mismatch));
    }

    #[test]
    fn complete_and_empty_torrents_have_no_issues() {
        let page = report(&[4], vec![Valid]).first_page();
        assert_eq!(page.selected, 0);
        assert_eq!((page.previous_issue, page.next_issue), (-1, -1));
        assert_eq!(page.download, "0 bytes");
        assert_eq!(report(&[0], vec![]).first_page().total, 0);
    }
}
