use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::Entry;
use crate::torrent::Torrent;

#[derive(Deserialize)]
pub(super) struct File {
    index: usize,
    name: String,
    size: u64,
}

pub(super) struct Layout {
    pub folder: PathBuf,
    pub paths: Vec<Vec<String>>,
    pub dedicated: bool,
}

fn local(path: &Path) -> bool {
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return false;
    }
    path.is_absolute() && !path.components().any(|p| p == Component::ParentDir)
}

pub(super) fn overlaps(a: &Path, b: &Path) -> bool {
    let a = PathBuf::from(a.to_string_lossy().to_lowercase());
    let b = PathBuf::from(b.to_string_lossy().to_lowercase());
    a.starts_with(&b) || b.starts_with(&a)
}

impl Layout {
    pub fn resolve(entry: &Entry, torrent: &Torrent, mut files: Vec<File>) -> Result<Self> {
        ensure!(
            local(&entry.content_path),
            "No local content path. Wait for metadata or finish moving the torrent."
        );
        ensure!(
            !files.is_empty() && files.len() == torrent.info.files.len(),
            "File list differs from metadata (unsupported padding or incomplete metadata)"
        );
        files.sort_by_key(|file| file.index);
        let mut names = HashSet::new();
        let mut paths = Vec::new();
        for (index, file) in files.iter().enumerate() {
            ensure!(
                file.index == index && file.size == torrent.info.files[index].length,
                "File index or size differs from torrent metadata"
            );
            let name = file.name.replace('\\', "/");
            ensure!(
                names.insert(name.to_lowercase()),
                "Duplicate qBittorrent path"
            );
            let mut path = PathBuf::new();
            for part in name.split('/') {
                ensure!(
                    !part.is_empty() && !part.ends_with(['.', ' ']) && !part.contains([':', '\0']),
                    "Unsafe relative file path returned by qBittorrent"
                );
                path.push(part);
            }
            paths.push(path);
        }
        // file names are relative to actual storage (possibly the temporary
        // download path). Never walk a shared save directory for extra files.
        let dedicated = paths.len() > 1 && !entry.root_path.as_os_str().is_empty();
        let folder = if paths.len() == 1 {
            entry
                .content_path
                .parent()
                .context("Missing parent folder")?
                .to_owned()
        } else {
            entry.content_path.clone()
        };
        let base = [&entry.save_path, &entry.download_path]
            .into_iter()
            .filter(|base| local(base))
            .find(|base| {
                if paths.len() == 1 {
                    base.join(&paths[0]) == entry.content_path
                } else if dedicated {
                    entry.root_path == folder
                        && folder != **base
                        && folder.starts_with(base)
                        && paths.iter().all(|p| base.join(p).starts_with(&folder))
                } else {
                    folder == **base
                }
            })
            .context("Cannot reconcile qBittorrent storage and file paths")?;
        ensure!(
            folder.is_dir(),
            "qBittorrent content directory is not accessible"
        );
        let paths = paths
            .iter()
            .map(|path| {
                let full = base.join(path);
                let relative = full.strip_prefix(&folder)?;
                ensure!(!relative.as_os_str().is_empty(), "Invalid torrent path");
                Ok(relative
                    .iter()
                    .map(|part| part.to_string_lossy().into_owned())
                    .collect())
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            folder,
            paths,
            dedicated,
        })
    }
}
