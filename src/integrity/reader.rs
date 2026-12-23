use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender};

use crate::torrent::Torrent;

pub(super) enum Block {
    Data {
        index: usize,
        buffer: Vec<u8>,
        len: usize,
    },
    Missing(usize),
    SizeMismatch {
        index: usize,
        unread: u64,
    },
}

/// One reader visits each file once, in torrent order. The only two buffers
/// circulate between this thread and the hasher, independent of piece size.
pub(super) fn read_files(
    folder: &Path,
    torrent: &Torrent,
    spare: Receiver<Vec<u8>>,
    ready: Sender<Block>,
) -> Result<()> {
    let mut buffer = spare.recv()?;
    for (index, entry) in torrent.info.files.iter().enumerate() {
        let path = folder.join(entry.full_path());
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::FILE_FLAG_SEQUENTIAL_SCAN;
            options.custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0);
        }
        let mut file = match options.open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                ready.send(Block::Missing(index))?;
                continue;
            }
            Err(e) => return Err(e).with_context(|| format!("Cannot open {}", path.display())),
        };
        let size = file.metadata()?.len();
        let mut left = entry.length;
        while left > 0 {
            let limit = left.min(buffer.len() as u64) as usize;
            let len = match file.read(&mut buffer[..limit]) {
                Ok(0) => break,
                Ok(len) => len,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e).with_context(|| format!("Cannot read {}", path.display())),
            };
            left -= len as u64;
            ready.send(Block::Data { index, buffer, len })?;
            buffer = spare.recv()?;
        }
        if size != entry.length || left > 0 {
            ready.send(Block::SizeMismatch {
                index,
                unread: left,
            })?;
        }
    }
    Ok(())
}

pub(super) fn buffer_size(folder: &Path, total: u64) -> usize {
    // Favor longer reads on rotating media. USB bridges and network shares
    // may not report seek cost; use the sequential HDD policy in that case.
    let limit = match incurs_seek_penalty(folder) {
        Some(false) => 1024 * 1024,
        _ => 2 * 1024 * 1024,
    };
    total.clamp(1, limit) as usize
}

#[cfg(not(windows))]
fn incurs_seek_penalty(_: &Path) -> Option<bool> {
    None
}

#[cfg(windows)]
fn incurs_seek_penalty(folder: &Path) -> Option<bool> {
    use std::ffi::OsString;
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
        STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
    };
    use windows::core::{HSTRING, PCWSTR};

    let path = HSTRING::from(folder.as_os_str());
    let mut mount = vec![0; path.len() + 2];
    let mut volume = [0; 50];
    // SAFETY: both APIs write to sized buffers; mount is NUL terminated on success.
    unsafe {
        GetVolumePathNameW(&path, &mut mount).ok()?;
        GetVolumeNameForVolumeMountPointW(PCWSTR(mount.as_ptr()), &mut volume).ok()?;
    }
    let end = volume.iter().position(|&c| c == 0)?;
    let name = OsString::from_wide(volume[..end].strip_suffix(&[b'\\' as u16])?);
    let file = File::options().access_mode(0).open(name).ok()?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut descriptor = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0;
    // SAFETY: synchronous query; the handle and both typed buffers remain live.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of_val(&query) as u32,
            Some((&raw mut descriptor).cast()),
            size_of_val(&descriptor) as u32,
            Some(&mut returned),
            None,
        )
        .ok()?;
    }
    (returned as usize >= size_of_val(&descriptor)).then_some(descriptor.IncursSeekPenalty)
}
