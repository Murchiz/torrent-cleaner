use std::path::{Path, PathBuf};
use std::thread;

use anyhow::{Result, ensure};
use crossbeam_channel::bounded;
use sha1::{Digest, Sha1};

use super::reader::{Block, buffer_size, read_files};
use crate::torrent::Torrent;

#[derive(Clone, Copy, Default)]
pub struct Progress {
    pub pieces: usize,
    pub processed: u64,
    pub hashed: u64,
}

#[derive(Debug, Default)]
pub struct VerificationResult {
    pub valid_files: usize,
    pub corrupted_files: Vec<PathBuf>,
    pub missing_files: Vec<PathBuf>,
    pub pieces: Vec<PieceState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PieceState {
    Valid,
    Mismatch,
    Missing,
    Unavailable,
    Downloading,
}

/// A torrent is one continuous byte stream. Keep the digest across file
/// boundaries, but never allocate a whole piece or map a whole file.
pub fn verify_torrent_files(
    folder: &Path,
    torrent: &Torrent,
    progress: impl FnMut(Progress),
) -> Result<VerificationResult> {
    let size = buffer_size(folder, torrent.info.total_length);
    verify_with_buffers(folder, torrent, size, progress)
}

fn verify_with_buffers(
    folder: &Path,
    torrent: &Torrent,
    size: usize,
    mut progress: impl FnMut(Progress),
) -> Result<VerificationResult> {
    let info = &torrent.info;
    ensure!(
        info.piece_length > 0
            && info.total_length.div_ceil(info.piece_length) == info.pieces.len() as u64,
        "Invalid torrent piece count or length"
    );
    ensure!(
        info.files
            .iter()
            .try_fold(0u64, |sum, f| sum.checked_add(f.length))
            == Some(info.total_length),
        "Invalid torrent file lengths"
    );
    let mut result = VerificationResult {
        pieces: Vec::with_capacity(info.pieces.len()),
        ..Default::default()
    };
    let mut done = Progress::default();
    let mut digest = Sha1::new();
    let mut needed = info.total_length.min(info.piece_length);
    let mut incomplete = false;
    let mut contributors = Vec::new();
    let mut damaged = vec![false; info.files.len()];

    thread::scope(|scope| -> Result<()> {
        let (recycle, spare) = bounded(2);
        let (ready, blocks) = bounded(2);
        for _ in 0..2 {
            recycle.send(vec![0; size])?;
        }
        let reader = thread::Builder::new()
            .name("torrent-reader".into())
            .spawn_scoped(scope, move || read_files(folder, torrent, spare, ready))?;
        for block in blocks {
            let (index, buffer, mut left) = match block {
                Block::Data { index, buffer, len } => (index, Some(buffer), len as u64),
                Block::Missing(index) => {
                    let entry = &info.files[index];
                    result.missing_files.push(folder.join(entry.full_path()));
                    (index, None, entry.length)
                }
                Block::SizeMismatch { index, unread } => {
                    damaged[index] = true;
                    (index, None, unread)
                }
            };
            let mut offset = 0;
            while left > 0 {
                let span = left.min(needed);
                if let Some(bytes) = &buffer {
                    if contributors.last() != Some(&index) {
                        contributors.push(index);
                    }
                    let end = offset + span as usize;
                    digest.update(&bytes[offset..end]);
                    offset = end;
                    done.hashed += span;
                } else {
                    // Advance over missing bytes without counting them as disk throughput.
                    incomplete = true;
                }
                left -= span;
                done.processed += span;
                needed -= span;
                if needed == 0 {
                    let actual: [u8; 20] = digest.finalize_reset().into();
                    let state = if incomplete {
                        PieceState::Missing
                    } else if actual != info.pieces[done.pieces] {
                        for &i in &contributors {
                            damaged[i] = true;
                        }
                        PieceState::Mismatch
                    } else {
                        PieceState::Valid
                    };
                    result.pieces.push(state);
                    contributors.clear();
                    incomplete = false;
                    needed = (info.total_length - done.processed).min(info.piece_length);
                    done.pieces += 1;
                }
            }
            if let Some(buffer) = buffer {
                // The reader may already have finished the final file.
                let _ = recycle.send(buffer);
            }
            progress(done);
        }
        reader
            .join()
            .map_err(|_| anyhow::anyhow!("File reader stopped unexpectedly"))?
    })?;
    ensure!(
        done.processed == info.total_length,
        "Incomplete torrent read"
    );
    for (entry, bad) in info.files.iter().zip(damaged) {
        if bad {
            result.corrupted_files.push(folder.join(entry.full_path()));
        }
    }
    result.valid_files =
        info.files.len() - result.corrupted_files.len() - result.missing_files.len();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::torrent::{TorrentFile, TorrentInfo};

    fn torrent(lengths: &[u64], piece_length: u64, data: &[u8]) -> Torrent {
        Torrent {
            info_hash: String::new(),
            info: TorrentInfo {
                files: lengths
                    .iter()
                    .enumerate()
                    .map(|(i, &length)| TorrentFile {
                        path: vec![i.to_string()],
                        length,
                    })
                    .collect(),
                total_length: lengths.iter().sum(),
                piece_length,
                pieces: data
                    .chunks(piece_length as usize)
                    .map(|p| Sha1::digest(p).into())
                    .collect(),
            },
        }
    }

    #[test]
    fn reader_fills_both_buffers_before_the_first_is_recycled() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let t = torrent(&[6], 3, b"abcdef");
        std::fs::write(root.join("0"), b"abcdef").unwrap();
        thread::scope(|scope| {
            let (recycle, spare) = bounded(2);
            let (ready, blocks) = bounded(2);
            recycle.send(vec![0; 2]).unwrap();
            recycle.send(vec![0; 2]).unwrap();
            let reader = scope.spawn(move || read_files(root, &t, spare, ready));
            let receive = || {
                let block = blocks
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
                let Block::Data { buffer, len, .. } = block else {
                    panic!("expected file data");
                };
                assert_eq!(len, 2);
                buffer
            };
            let first = receive();
            let second = receive();
            assert_eq!(first, b"ab");
            assert_eq!(second, b"cd");
            let address = first.as_ptr();
            recycle.send(first).unwrap();
            let third = receive();
            assert_eq!(third.as_ptr(), address);
            assert_eq!(third, b"ef");
            recycle.send(second).unwrap();
            reader.join().unwrap().unwrap();
        });
    }

    #[test]
    fn reused_buffers_can_split_or_span_pieces_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let data = b"abcdefghijklmnopqrstuvwxyz";
        let t = torrent(&[7, 0, 19], 5, data);
        std::fs::write(root.join("0"), &data[..7]).unwrap();
        std::fs::write(root.join("1"), []).unwrap();
        std::fs::write(root.join("2"), &data[7..]).unwrap();
        for size in [1, 3, 5, 11, 32] {
            let mut last = Progress::default();
            let result = verify_with_buffers(root, &t, size, |snapshot| {
                assert!(snapshot.hashed > last.hashed);
                assert!(snapshot.hashed - last.hashed <= size as u64);
                assert_eq!(snapshot.processed, snapshot.hashed);
                last = snapshot;
            })
            .unwrap();
            assert_eq!(last.pieces, t.piece_count());
            assert_eq!(last.processed, data.len() as u64);
            assert_eq!(result.pieces, vec![PieceState::Valid; t.piece_count()]);
            assert_eq!(result.valid_files, 3);
        }
    }

    #[test]
    fn gaps_do_not_shift_later_pieces_or_inflate_speed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let t = torrent(&[6, 5, 5], 4, b"abcdefghijklmnop");
        std::fs::write(root.join("0"), b"abcde").unwrap();
        std::fs::write(root.join("2"), b"lmnop").unwrap();
        let mut last = Progress::default();
        let result = verify_with_buffers(root, &t, 2, |snapshot| last = snapshot).unwrap();
        assert_eq!(last.pieces, 4);
        assert_eq!(last.processed, 16);
        assert_eq!(last.hashed, 10);
        use PieceState::{Missing, Valid};
        assert_eq!(result.pieces, [Valid, Missing, Missing, Valid]);
        assert_eq!(result.corrupted_files, [root.join("0")]);
        assert_eq!(result.missing_files, [root.join("1")]);
    }

    #[test]
    fn read_errors_after_queued_data_reach_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        let t = torrent(&[4, 4], 4, b"abcdefgh");
        std::fs::write(dir.path().join("0"), b"abcd").unwrap();
        std::fs::create_dir(dir.path().join("1")).unwrap();
        let error = verify_with_buffers(dir.path(), &t, 1, |_| {}).unwrap_err();
        assert!(error.to_string().contains("Cannot"));
    }

    #[test]
    fn shared_piece_and_short_tail() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let t = torrent(&[2, 5], 4, b"abcdefg");
        std::fs::write(root.join("1"), b"cdefg").unwrap();
        let check = || verify_torrent_files(root, &t, |_| {}).unwrap();
        assert_eq!(check().missing_files, [root.join("0")]);
        assert_eq!(check().pieces, [PieceState::Missing, PieceState::Valid]);
        std::fs::write(root.join("0"), b"ab").unwrap();
        assert_eq!(check().valid_files, 2);
        std::fs::write(root.join("0"), b"ax").unwrap();
        let result = check();
        assert_eq!(result.pieces, [PieceState::Mismatch, PieceState::Valid]);
        assert_eq!(result.corrupted_files.len(), 2);
        std::fs::write(root.join("0"), b"a").unwrap();
        assert_eq!(check().corrupted_files, [root.join("0")]);
    }

    #[test]
    fn huge_truncated_piece_does_not_allocate_its_declared_size() {
        let dir = tempfile::tempdir().unwrap();
        let size = 130_u64 << 30;
        let mut t = torrent(&[size], 1, b"x");
        t.info.piece_length = size;
        std::fs::write(dir.path().join("0"), b"x").unwrap();
        let mut done = 0;
        let result = verify_torrent_files(dir.path(), &t, |n| done = n.pieces).unwrap();
        assert_eq!(done, 1);
        assert_eq!(result.corrupted_files.len(), 1);
        t.info.piece_length = 0;
        assert!(verify_torrent_files(dir.path(), &t, |_| {}).is_err());
    }
}
