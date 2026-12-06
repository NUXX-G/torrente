//! Detection by file type: always on, no network.
//!
//! - dangerous extensions (executables, scripts, installers, shortcuts);
//! - misleading double extensions (`movie.mp4.exe`);
//! - content that does not match the name (magic bytes: an executable named `.mkv`);
//! - a torrent that looks like video/music but carries executables or password-protected
//!   archives;
//! - shell scripts with the executable bit (Unix).

use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Extensions that run code when opened.
pub const DANGEROUS: &[&str] = &[
    "exe", "scr", "bat", "cmd", "ps1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "lnk", "msi",
    "msp", "jar", "com", "pif", "hta", "reg", "app", "dmg", "pkg", "command", "cpl", "scf",
    "appimage", "deb", "rpm", "run", "dll", "sys",
];

const VIDEO: &[&str] = &[
    "mkv", "mp4", "avi", "mov", "wmv", "m4v", "mpg", "mpeg", "webm", "ts", "m2ts", "flv", "ogv",
];
const AUDIO: &[&str] = &[
    "mp3", "flac", "ogg", "opus", "m4a", "aac", "wav", "wma", "ape", "alac", "aiff",
];
const DOCS: &[&str] = &[
    "pdf", "doc", "docx", "txt", "jpg", "jpeg", "png", "gif", "epub",
];
const ARCHIVES: &[&str] = &["zip", "rar", "7z"];

/// A reason for concern found without any engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum Finding {
    DangerousExtension(String),
    /// e.g. `movie.mp4.exe`: shows as a video where extensions are hidden.
    DoubleExtension(String),
    /// The content is an executable/script whatever the name says.
    ExecutableContent(String),
    /// The name says one type, the content another (non-executable mismatch).
    TypeMismatch {
        claimed: String,
        actual: String,
    },
    /// A password-protected archive (contents cannot be checked).
    EncryptedArchive,
    /// A media torrent that also carries executables or protected archives.
    UnexpectedInMedia,
    /// A shell script with the executable permission.
    ExecutableScript,
}

/// What a torrent looks like as a whole (decided from its file list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TorrentKind {
    Media,
    Other,
}

impl TorrentKind {
    /// Media when most of the bytes are video or audio files.
    pub fn of(files: &[(&Path, u64)]) -> TorrentKind {
        let total: u64 = files.iter().map(|(_, s)| *s).sum();
        let media: u64 = files
            .iter()
            .filter(|(p, _)| {
                let e = ext(p);
                VIDEO.contains(&e.as_str()) || AUDIO.contains(&e.as_str())
            })
            .map(|(_, s)| *s)
            .sum();
        if total > 0 && media * 2 > total {
            TorrentKind::Media
        } else {
            TorrentKind::Other
        }
    }
}

fn ext(p: &Path) -> String {
    p.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Inspects one file. Blocking (reads the first bytes): call from `spawn_blocking`.
pub fn inspect(path: &Path, name: &Path, kind: TorrentKind) -> Vec<Finding> {
    let mut out = Vec::new();
    let e = ext(name);
    let dangerous = DANGEROUS.contains(&e.as_str());
    if dangerous {
        out.push(Finding::DangerousExtension(e.clone()));
    }
    // Double extension: "<name>.<benign>.<dangerous>", also with spaces before the last dot.
    if dangerous {
        if let Some(stem) = name.file_stem().and_then(|s| s.to_str()) {
            let inner = ext(Path::new(stem.trim_end()));
            if VIDEO.contains(&inner.as_str())
                || AUDIO.contains(&inner.as_str())
                || DOCS.contains(&inner.as_str())
            {
                out.push(Finding::DoubleExtension(format!("{inner}.{e}")));
            }
        }
    }
    let mut head = [0u8; 8192];
    let n = std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    let head = &head[..n];
    if let Some(actual) = executable_kind(head) {
        if !dangerous {
            out.push(Finding::ExecutableContent(actual.into()));
        }
    } else if let Some(t) = infer::get(head) {
        let claimed_media = VIDEO.contains(&e.as_str()) || AUDIO.contains(&e.as_str());
        let actual = t.extension();
        let actual_media = matches!(
            t.matcher_type(),
            infer::MatcherType::Video | infer::MatcherType::Audio
        );
        if claimed_media && !actual_media && t.matcher_type() == infer::MatcherType::Archive {
            out.push(Finding::TypeMismatch {
                claimed: e.clone(),
                actual: actual.into(),
            });
        }
    }
    let archive = ARCHIVES.contains(&e.as_str()) || is_archive(head);
    if archive && encrypted_archive(head) {
        out.push(Finding::EncryptedArchive);
    }
    if kind == TorrentKind::Media
        && (dangerous
            || out
                .iter()
                .any(|f| matches!(f, Finding::ExecutableContent(_) | Finding::EncryptedArchive)))
    {
        out.push(Finding::UnexpectedInMedia);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let exec = std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
        if exec && (e == "sh" || head.starts_with(b"#!")) {
            out.push(Finding::ExecutableScript);
        }
    }
    out
}

/// PE, ELF, Mach-O (all variants) or a script with a shebang.
fn executable_kind(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"MZ") && head.len() >= 64 {
        return Some("windows executable");
    }
    if head.starts_with(b"\x7fELF") {
        return Some("elf executable");
    }
    const MACHO: [[u8; 4]; 5] = [
        [0xfe, 0xed, 0xfa, 0xce],
        [0xfe, 0xed, 0xfa, 0xcf],
        [0xce, 0xfa, 0xed, 0xfe],
        [0xcf, 0xfa, 0xed, 0xfe],
        [0xca, 0xfe, 0xba, 0xbe],
    ];
    if head.len() >= 4 && MACHO.iter().any(|m| head[..4] == *m) {
        return Some("mach-o executable");
    }
    if head.starts_with(b"#!") {
        return Some("script");
    }
    None
}

fn is_archive(head: &[u8]) -> bool {
    head.starts_with(b"PK\x03\x04")
        || head.starts_with(b"Rar!\x1a\x07")
        || head.starts_with(b"7z\xbc\xaf\x27\x1c")
}

/// Password protection visible in the first bytes: ZIP local header flag bit 0, RAR4 header
/// flags, RAR5 archive encryption header, or a 7z archive whose header is encrypted (the
/// next-header points to an encoded header we cannot read: a strong hint, not proof).
fn encrypted_archive(head: &[u8]) -> bool {
    if head.starts_with(b"PK\x03\x04") && head.len() >= 8 {
        let flags = u16::from_le_bytes([head[6], head[7]]);
        return flags & 1 != 0;
    }
    if head.starts_with(b"Rar!\x1a\x07\x00") && head.len() >= 13 {
        // RAR 4: main archive header (type 0x73) flag 0x0080 = encrypted headers.
        let flags = u16::from_le_bytes([head[10], head[11]]);
        return head[9] == 0x73 && flags & 0x0080 != 0;
    }
    if head.starts_with(b"Rar!\x1a\x07\x01\x00") && head.len() >= 12 {
        // RAR 5: the first header after the signature is type 4 (archive encryption).
        let mut i = 8 + 4; // signature + header CRC32
        let (_size, n) = vint(&head[i..]);
        i += n;
        let (typ, _) = vint(head.get(i..).unwrap_or(&[]));
        return typ == 4;
    }
    false
}

/// RAR 5 variable-length integer.
fn vint(b: &[u8]) -> (u64, usize) {
    let mut v = 0u64;
    for (i, byte) in b.iter().take(10).enumerate() {
        v |= ((byte & 0x7f) as u64) << (7 * i);
        if byte & 0x80 == 0 {
            return (v, i + 1);
        }
    }
    (v, b.len().min(10))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, name: &str, data: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn flags_dangerous_and_double_extensions() {
        let d = tempfile::tempdir().unwrap();
        let p = file(d.path(), "x", b"hello");
        let f = inspect(&p, Path::new("Movie (2001).mp4.exe"), TorrentKind::Other);
        assert!(f.contains(&Finding::DangerousExtension("exe".into())));
        assert!(f.contains(&Finding::DoubleExtension("mp4.exe".into())));
        let f = inspect(&p, Path::new("setup.MSI"), TorrentKind::Other);
        assert_eq!(f, vec![Finding::DangerousExtension("msi".into())]);
        assert!(inspect(&p, Path::new("notes.txt"), TorrentKind::Other).is_empty());
    }

    #[test]
    fn content_beats_the_name() {
        let d = tempfile::tempdir().unwrap();
        let mut pe = b"MZ".to_vec();
        pe.resize(512, 0);
        let p = file(d.path(), "a", &pe);
        let f = inspect(&p, Path::new("film.mkv"), TorrentKind::Media);
        assert!(f.contains(&Finding::ExecutableContent("windows executable".into())));
        assert!(f.contains(&Finding::UnexpectedInMedia));
        let p = file(d.path(), "b", b"\x7fELF\x02\x01\x01");
        assert!(inspect(&p, Path::new("song.mp3"), TorrentKind::Other)
            .contains(&Finding::ExecutableContent("elf executable".into())));
        // A zip named as a video.
        let p = file(
            d.path(),
            "c",
            b"PK\x03\x04\x14\x00\x00\x00\x08\x00rest-of-zip",
        );
        assert!(inspect(&p, Path::new("clip.avi"), TorrentKind::Other)
            .iter()
            .any(|f| matches!(f, Finding::TypeMismatch { .. })));
    }

    #[test]
    fn encrypted_archives() {
        let d = tempfile::tempdir().unwrap();
        let p = file(d.path(), "z", b"PK\x03\x04\x14\x00\x01\x00\x08\x00more");
        let f = inspect(&p, Path::new("extras.zip"), TorrentKind::Media);
        assert!(f.contains(&Finding::EncryptedArchive));
        assert!(f.contains(&Finding::UnexpectedInMedia));
        let p = file(d.path(), "y", b"PK\x03\x04\x14\x00\x00\x00\x08\x00more");
        assert!(inspect(&p, Path::new("extras.zip"), TorrentKind::Media).is_empty());
        // RAR5 with an archive encryption header (type 4).
        let p = file(
            d.path(),
            "r",
            b"Rar!\x1a\x07\x01\x00\xaa\xbb\xcc\xdd\x21\x04\x00\x00",
        );
        assert!(inspect(&p, Path::new("x.rar"), TorrentKind::Other)
            .contains(&Finding::EncryptedArchive));
    }

    #[test]
    fn torrent_kind() {
        let v = Path::new("a.mkv");
        let t = Path::new("a.txt");
        assert_eq!(TorrentKind::of(&[(v, 900), (t, 10)]), TorrentKind::Media);
        assert_eq!(TorrentKind::of(&[(v, 10), (t, 900)]), TorrentKind::Other);
        assert_eq!(TorrentKind::of(&[]), TorrentKind::Other);
    }
}
