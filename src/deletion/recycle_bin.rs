use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, anyhow};
use thiserror::Error;
use widestring::U16CString;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SIMPLEPROGRESS, SHFILEOPSTRUCTW,
    SHFileOperationW,
};

#[derive(Error, Debug)]
pub enum RecycleBinError {
    #[error("Windows API error: {0}")]
    WindowsError(String),
    #[error("Path conversion error: {0}")]
    PathError(String),
    #[error("Operation cancelled by user")]
    Cancelled,
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// Progress callback for deletion operations
pub type ProgressCallback = Box<dyn Fn(u64, u64) + Send + Sync>;

/// Options for recycle bin deletion
#[derive(Debug, Clone)]
pub struct DeleteOptions {
    /// Show progress dialog
    pub show_progress: bool,
    /// Confirm deletion
    pub confirm: bool,
    /// Allow undo (move to recycle bin)
    pub _allow_undo: bool,
}

impl Default for DeleteOptions {
    fn default() -> Self {
        Self {
            show_progress: true,
            confirm: false,
            _allow_undo: true,
        }
    }
}

/// Convert a path to a wide string for Windows API
fn path_to_wide(path: &Path) -> Result<U16CString> {
    let path_str = path.to_string_lossy();
    U16CString::from_str(&path_str)
        .map_err(|e| anyhow!(RecycleBinError::PathError(format!("{}", e))))
}

/// Move files to recycle bin using Windows SHFileOperation
pub fn move_to_recycle_bin<P: AsRef<Path>>(
    paths: &[P],
    options: &DeleteOptions,
    _progress_callback: Option<ProgressCallback>,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }

    // Check for cancellation
    if let Some(flag) = &cancel_flag {
        if flag.load(Ordering::Relaxed) {
            return Err(anyhow!(RecycleBinError::Cancelled));
        }
    }

    // Build the double-null-terminated string of paths
    let mut wide_paths = Vec::new();
    for path in paths {
        let wide = path_to_wide(path.as_ref())?;
        wide_paths.extend_from_slice(wide.as_slice());
        wide_paths.push(0); // Null terminator between paths
    }
    wide_paths.push(0); // Double null terminator at end

    // Build flags
    let mut flags: u32 = 0;
    if options._allow_undo {
        flags |= FOF_ALLOWUNDO.0;
    }
    if !options.confirm {
        flags |= FOF_NOCONFIRMATION.0;
    }
    if options.show_progress {
        flags |= FOF_SIMPLEPROGRESS.0;
    }

    // Create the operation structure
    let mut file_op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: windows::core::PCWSTR(wide_paths.as_ptr()),
        pTo: windows::core::PCWSTR::null(),
        fFlags: flags as u16,
        fAnyOperationsAborted: false.into(),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: windows::core::PCWSTR::null(),
    };

    // Execute the operation
    let result = unsafe { SHFileOperationW(&mut file_op) };

    if result != 0 {
        return Err(anyhow!(RecycleBinError::WindowsError(format!(
            "SHFileOperation failed with code: {}",
            result
        ))));
    }

    // Check if operation was aborted
    if file_op.fAnyOperationsAborted.into() {
        return Err(anyhow!(RecycleBinError::Cancelled));
    }

    Ok(())
}

/// Format bytes to human-readable string
pub fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    const TB: u64 = GB * 1024;

    if bytes >= TB {
        format!("{:.2} TB", bytes as f64 / TB as f64)
    } else if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} bytes", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_size() {
        assert_eq!(format_size(500), "500 bytes");
        assert_eq!(format_size(1024), "1.00 KB");
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_size(1048576), "1.00 MB");
        assert_eq!(format_size(1073741824), "1.00 GB");
    }
}
