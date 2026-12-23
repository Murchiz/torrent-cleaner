use std::path::{Path, PathBuf};

use widestring::{U16Str, U16String};

#[allow(dead_code)]
/// Convert a string to a wide (UTF-16) string
pub fn to_wide(s: &str) -> U16String {
    U16String::from_str(s)
}

#[allow(dead_code)]
/// Convert a wide (UTF-16) string slice to a regular string
pub fn from_wide(wide: &U16Str) -> String {
    wide.to_string_lossy()
}

#[allow(dead_code)]
/// Normalize a path for Windows long path support
/// Adds the \\?\ prefix at 260 UTF-16 code units.
pub fn normalize_path(path: &Path) -> PathBuf {
    let path_str = path.to_string_lossy();

    if path_str.starts_with(r"\\?\")
        || path_str.starts_with(r"\\.\")
        || path_str.encode_utf16().count() < 260
    {
        return path.to_path_buf();
    }

    if let Some(share) = path_str.strip_prefix(r"\\") {
        return PathBuf::from(format!(r"\\?\UNC\{share}"));
    }

    PathBuf::from(format!(r"\\?\{path_str}"))
}

#[allow(dead_code)]
/// Check if a path contains non-ASCII characters
pub fn has_non_ascii(path: &Path) -> bool {
    let path_str = path.to_string_lossy();
    !path_str.is_ascii()
}

#[allow(dead_code)]
/// Sanitize a filename by replacing invalid characters
pub fn sanitize_filename(name: &str) -> String {
    let invalid_chars = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    let mut result: String = name
        .chars()
        .map(|c| if invalid_chars.contains(&c) { '_' } else { c })
        .collect();

    // Trim trailing spaces and dots (Windows restriction)
    result = result
        .trim_end_matches(|c: char| c == ' ' || c == '.')
        .to_string();

    // If empty after sanitization, return underscore
    if result.is_empty() {
        return "_".to_string();
    }

    result
}

#[allow(dead_code)]
/// Display a path without the long path prefix
pub fn display_path(path: &Path) -> String {
    let path_str = path.to_string_lossy();

    if let Some(share) = path_str.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }

    path_str
        .strip_prefix(r"\\?\")
        .unwrap_or(&path_str)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_to_wide_from_wide() {
        let original = "Hello, World! Привет, мир!";
        let wide = to_wide(original);
        let result = from_wide(wide.as_ustr());
        assert_eq!(original, result);
    }

    #[test]
    fn test_normalize_path() {
        let short_path = Path::new("C:\\Users\\test\\file.txt");
        assert_eq!(normalize_path(short_path), short_path);

        let short = format!(r"C:\{}\file.txt", "é".repeat(247));
        assert_eq!(short.encode_utf16().count(), 259);
        assert_eq!(normalize_path(Path::new(&short)), Path::new(&short));

        let long = format!("{short}x");
        let normalized = normalize_path(Path::new(&long));
        assert_eq!(normalized, PathBuf::from(format!(r"\\?\{long}")));
        assert_eq!(normalize_path(&normalized), normalized);
    }

    #[test]
    fn long_unc_path_round_trips() {
        let share = format!(r"server\share\{}\file.txt", "a".repeat(245));
        let original = format!(r"\\{share}");
        let normalized = normalize_path(Path::new(&original));
        assert_eq!(normalized, PathBuf::from(format!(r"\\?\UNC\{share}")));
        assert_eq!(display_path(&normalized), original);
    }

    #[test]
    fn test_has_non_ascii() {
        let ascii_path = Path::new("C:\\Users\\test\\file.txt");
        assert!(!has_non_ascii(ascii_path));

        let cyrillic_path = Path::new("C:\\Users\\тест\\файл.txt");
        assert!(has_non_ascii(cyrillic_path));
    }

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(sanitize_filename("file<name>.txt"), "file_name_.txt");
        assert_eq!(sanitize_filename("file name.txt "), "file name.txt");
        assert_eq!(sanitize_filename("..."), "_");
    }

    #[test]
    fn test_display_path() {
        let long_path = Path::new("\\\\?\\C:\\Users\\test\\file.txt");
        assert_eq!(display_path(long_path), "C:\\Users\\test\\file.txt");

        let unc_path = Path::new(r"\\?\UNC\server\share\file.txt");
        assert_eq!(display_path(unc_path), "\\\\server\\share\\file.txt");
    }
}
