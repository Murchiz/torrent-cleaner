use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crate::torrent::Torrent;

#[derive(Debug)]
pub struct Candidate {
    pub path: PathBuf,
    pub size: u64,
    pub is_dir: bool,
    pub damaged: bool,
    pub selected: bool,
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes junctions, which can point outside the selected folder.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

pub fn scan(root: &Path, torrent: &Torrent, damaged: &[PathBuf]) -> io::Result<Vec<Candidate>> {
    // Preserve the filename fallback for torrents with a different root layout.
    let expected: HashSet<_> = torrent
        .info
        .files
        .iter()
        .filter_map(|f| f.full_path().file_name().map(|n| n.to_owned()))
        .collect();
    let damaged: HashSet<_> = damaged.iter().collect();
    let mut items = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        let mut empty = true;
        for entry in fs::read_dir(&dir)? {
            empty = false;
            let entry = entry?;
            let metadata = entry.metadata()?;
            if is_link(&metadata) {
                continue;
            }
            let path = entry.path();
            // qBittorrent can hide skipped files, boundary pieces and partial
            // downloads under names not present in the torrent manifest.
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name == ".unwanted"
                || name.ends_with(".!qb")
                || (name.starts_with('.') && name.ends_with(".parts"))
            {
                continue;
            }
            if metadata.is_dir() {
                pending.push(path);
            } else if metadata.is_file() {
                let bad = damaged.contains(&path);
                if bad || !expected.contains(&entry.file_name()) {
                    items.push(Candidate {
                        path,
                        size: metadata.len(),
                        is_dir: false,
                        damaged: bad,
                        // A failed piece can span files. Whole-file removal is opt-in.
                        selected: !bad,
                    });
                }
            }
        }
        if empty && dir != root {
            items.push(Candidate {
                path: dir,
                size: 0,
                is_dir: true,
                damaged: false,
                selected: true,
            });
        }
    }
    items.sort_by(|a, b| b.damaged.cmp(&a.damaged).then_with(|| a.path.cmp(&b.path)));
    Ok(items)
}

pub fn cleanup(
    root: &Path,
    items: &[Candidate],
    recycle: impl FnOnce(&[&Path]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut files = Vec::new();
    let mut dirs = BTreeSet::new();
    for item in items.iter().filter(|item| item.selected) {
        let relative = item.path.strip_prefix(root)?;
        let mut path = root.to_owned();
        for component in relative.components() {
            anyhow::ensure!(
                matches!(component, std::path::Component::Normal(_)),
                "Invalid path"
            );
            path.push(component);
            let metadata = fs::symlink_metadata(&path)?;
            anyhow::ensure!(!is_link(&metadata), "Link detected. Scan the folder again.");
            if path == item.path && !item.is_dir {
                anyhow::ensure!(metadata.is_file(), "File changed. Scan the folder again.");
                files.push(item.path.as_path());
            } else {
                anyhow::ensure!(metadata.is_dir(), "Folder changed. Scan the folder again.");
                dirs.insert(path.clone());
            }
        }
    }
    if !files.is_empty() {
        recycle(&files)?;
    }
    // Parents sort before their descendants. Never pass a folder to recursive
    // shell deletion: new files or unchecked siblings must survive cleanup.
    for dir in dirs.into_iter().rev() {
        match fs::remove_dir(dir) {
            Ok(()) => {}
            Err(e) if matches!(e.kind(), ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::torrent::{TorrentFile, TorrentInfo};

    #[test]
    fn empty_only_cleanup_keeps_root_and_unchecked_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let t = Torrent {
            info_hash: String::new(),
            info: TorrentInfo {
                files: vec![],
                pieces: vec![],
                piece_length: 1,
                total_length: 0,
            },
        };
        assert!(scan(root, &t, &[]).unwrap().is_empty());
        fs::create_dir_all(root.join("parent/child")).unwrap();
        fs::create_dir(root.join("keep")).unwrap();
        let mut items = scan(root, &t, &[]).unwrap();
        for item in &mut items {
            item.selected = item.path != root.join("keep");
        }
        cleanup(root, &items, |_| panic!("no files to recycle")).unwrap();
        assert!(root.join("keep").is_dir());
        assert!(!root.join("parent").exists());
    }

    #[test]
    fn only_selected_files_and_empty_descendants_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("empty/nested")).unwrap();
        fs::create_dir(root.join("extra")).unwrap();
        fs::create_dir(root.join("changed")).unwrap();
        for name in ["keep", "unchecked", "extra/junk"] {
            fs::write(root.join(name), "x").unwrap();
        }
        let t = Torrent {
            info_hash: String::new(),
            info: TorrentInfo {
                files: vec![TorrentFile {
                    path: vec!["keep".into()],
                    length: 1,
                }],
                pieces: vec![[0; 20]],
                piece_length: 1,
                total_length: 1,
            },
        };
        let mut items = scan(root, &t, &[]).unwrap();
        assert_eq!(items.len(), 4);
        for item in &mut items {
            item.selected = item.path != root.join("unchecked");
        }
        fs::write(root.join("changed/new"), "x").unwrap();
        cleanup(root, &items, |files| {
            assert_eq!(files, [root.join("extra/junk")]);
            fs::remove_file(files[0])?;
            Ok(())
        })
        .unwrap();
        assert!(!root.join("empty").exists());
        assert!(!root.join("extra").exists());
        for name in ["keep", "unchecked", "changed/new"] {
            assert!(root.join(name).exists());
        }
    }
}
