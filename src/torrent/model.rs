use std::path::PathBuf;

/// Represents a file entry in a torrent
#[derive(Debug, Clone)]
pub struct TorrentFile {
    /// Path components (e.g., ["folder", "subfolder", "file.txt"])
    pub path: Vec<String>,
    /// File size in bytes
    pub length: u64,
}

impl TorrentFile {
    /// Get the full path as a PathBuf
    pub fn full_path(&self) -> PathBuf {
        self.path.iter().fold(PathBuf::new(), |mut acc, component| {
            acc.push(component);
            acc
        })
    }
}

/// Represents the info dictionary of a torrent
#[derive(Debug, Clone)]
pub struct TorrentInfo {
    /// Piece length in bytes
    pub piece_length: u64,
    /// SHA-1 hashes of each piece (20 bytes each)
    pub pieces: Vec<[u8; 20]>,
    /// Files in the torrent (single file mode has one entry)
    pub files: Vec<TorrentFile>,
    /// Total size of all files combined
    pub total_length: u64,
}

/// Represents a parsed .torrent file
#[derive(Debug, Clone)]
pub struct Torrent {
    /// SHA-1 of the original bencoded info value, not a re-encoding.
    pub info_hash: String,
    /// The info dictionary
    pub info: TorrentInfo,
}

impl Torrent {
    /// Get number of pieces
    pub fn piece_count(&self) -> usize {
        self.info.pieces.len()
    }
}
