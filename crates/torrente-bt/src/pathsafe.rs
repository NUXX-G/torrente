//! Validation of file paths coming from torrents (untrusted input).
//!
//! Every component must be safe on Linux, Windows and macOS at the same time, so a torrent
//! created on one system can never write outside the destination folder on another.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("empty path component")]
    Empty,
    #[error("parent directory reference ('..') in torrent path")]
    ParentDir,
    #[error("absolute path in torrent")]
    Absolute,
    #[error("reserved Windows name in torrent path: {0}")]
    Reserved(String),
    #[error("invalid character in torrent path")]
    InvalidChar,
    #[error("path component too long")]
    TooLong,
    #[error("path is too deep")]
    TooDeep,
    #[error("refusing to follow a symbolic link at {0}")]
    Symlink(PathBuf),
}

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    "CONIN$", "CONOUT$", "COM¹", "COM²", "COM³", "LPT¹", "LPT²", "LPT³",
];

/// Maximum bytes per component (common filesystem limit) and nesting depth.
const MAX_COMPONENT: usize = 255;
const MAX_DEPTH: usize = 64;

/// Validates one path component from a torrent.
pub fn validate_component(c: &str) -> Result<(), PathError> {
    if c.is_empty() {
        return Err(PathError::Empty);
    }
    if c == "." || c == ".." {
        return Err(PathError::ParentDir);
    }
    if c.len() > MAX_COMPONENT {
        return Err(PathError::TooLong);
    }
    // Invalid on Windows (and '/' everywhere). Control characters are rejected too.
    if c.chars().any(|ch| {
        matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control()
    }) {
        return Err(PathError::InvalidChar);
    }
    // Windows strips trailing dots and spaces, which could alias other names.
    if c.ends_with('.') || c.ends_with(' ') {
        return Err(PathError::InvalidChar);
    }
    let stem = c.split('.').next().unwrap_or(c).trim_end();
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        return Err(PathError::Reserved(c.to_owned()));
    }
    Ok(())
}

/// Validates a list of components and returns the relative path.
pub fn validate_relative(components: &[String]) -> Result<PathBuf, PathError> {
    if components.is_empty() {
        return Err(PathError::Empty);
    }
    if components.len() > MAX_DEPTH {
        return Err(PathError::TooDeep);
    }
    let mut p = PathBuf::new();
    for c in components {
        validate_component(c)?;
        p.push(c);
    }
    // Defence in depth: the resulting path must be purely relative and normal.
    if p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(PathError::Absolute);
    }
    Ok(p)
}

/// Joins `rel` to `base` and checks that no existing component (inside `base`) is a
/// symbolic link, so nothing can be redirected outside the destination folder.
pub fn safe_join(base: &Path, rel: &Path) -> Result<PathBuf, PathError> {
    if rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(PathError::Absolute);
    }
    let mut cur = base.to_path_buf();
    for c in rel.components() {
        cur.push(c);
        if let Ok(meta) = std::fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return Err(PathError::Symlink(cur));
            }
        }
    }
    Ok(cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(parts: &[&str]) -> Result<PathBuf, PathError> {
        validate_relative(&parts.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn accepts_normal_paths() {
        assert!(v(&["Album", "01 - Track.flac"]).is_ok());
        assert!(v(&["ñandú", "日本語.txt"]).is_ok());
        assert!(v(&[".hidden"]).is_ok());
    }

    #[test]
    fn rejects_traversal_and_absolute() {
        assert_eq!(v(&["..", "etc"]), Err(PathError::ParentDir));
        assert_eq!(v(&["a", "."]), Err(PathError::ParentDir));
        assert_eq!(v(&["/etc"]), Err(PathError::InvalidChar));
        assert_eq!(v(&["C:\\Windows"]), Err(PathError::InvalidChar));
        assert_eq!(v(&["a/../../b"]), Err(PathError::InvalidChar));
        assert_eq!(v(&[]), Err(PathError::Empty));
        assert_eq!(v(&["a", ""]), Err(PathError::Empty));
    }

    #[test]
    fn rejects_windows_reserved_and_chars() {
        for bad in ["CON", "nul", "Aux.txt", "COM1", "lpt9.log", "con .txt"] {
            assert!(matches!(v(&[bad]), Err(PathError::Reserved(_))), "{bad}");
        }
        for bad in [
            "a:b", "a*b", "a?b", "a|b", "a\"b", "a<b", "a>b", "a\u{0}b", "a\nb", "trail.", "trail ",
        ] {
            assert_eq!(v(&[bad]), Err(PathError::InvalidChar), "{bad:?}");
        }
        assert!(v(&["CONSOLE.txt"]).is_ok());
    }

    #[test]
    fn rejects_too_long() {
        assert_eq!(v(&[&"a".repeat(300)]), Err(PathError::TooLong));
        let deep: Vec<&str> = std::iter::repeat_n("d", 100).collect();
        assert_eq!(v(&deep), Err(PathError::TooDeep));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks() {
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), base.path().join("link")).unwrap();
        let r = safe_join(base.path(), Path::new("link/file"));
        assert!(matches!(r, Err(PathError::Symlink(_))));
        assert!(safe_join(base.path(), Path::new("ok/file")).is_ok());
    }

    #[test]
    fn safe_join_rejects_absolute() {
        let base = tempfile::tempdir().unwrap();
        assert!(safe_join(base.path(), Path::new("../x")).is_err());
    }
}
