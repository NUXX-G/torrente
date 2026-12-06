//! Creating .torrent files with I2P trackers.
//!
//! For privacy the file carries no `created by` (client name) and no `creation date`
//! (a timestamp that could help correlate the creator) unless explicitly requested.

use std::io::Read;
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};

use crate::bencode::Value;
use crate::pathsafe::validate_component;
use crate::tracker::i2p_trackers;

#[derive(Debug, Clone, Default)]
pub struct CreateOptions {
    pub trackers: Vec<String>,
    /// Power of two between 16 KiB and 16 MiB; chosen automatically when `None`.
    pub piece_length: Option<u64>,
    pub private: bool,
    pub comment: Option<String>,
    pub include_creation_date: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("nothing to share (no regular files found)")]
    Empty,
    #[error("only .i2p trackers can be used: {0}")]
    NotI2p(String),
    #[error("invalid file name: {0}")]
    BadName(String),
    #[error("invalid piece length")]
    PieceLength,
}

/// Picks a piece length giving roughly 1000–2000 pieces.
pub fn auto_piece_length(total: u64) -> u64 {
    let mut pl: u64 = 16 * 1024;
    while pl < 16 * 1024 * 1024 && total / pl > 1500 {
        pl *= 2;
    }
    pl
}

fn collect(
    root: &Path,
    rel: &Path,
    out: &mut Vec<(PathBuf, Vec<String>, u64)>,
) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(root.join(rel))?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let ft = e.file_type()?;
        if ft.is_symlink() {
            continue; // never follow links out of the shared folder
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let r = rel.join(&name);
        if ft.is_dir() {
            collect(root, &r, out)?;
        } else if ft.is_file() {
            let comps: Vec<String> = r
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            out.push((root.join(&r), comps, e.metadata()?.len()));
        }
    }
    Ok(())
}

/// Builds a .torrent for a file or a directory (blocking; run on a blocking thread).
pub fn create_torrent(path: &Path, opts: &CreateOptions) -> Result<Vec<u8>, CreateError> {
    let valid = i2p_trackers(opts.trackers.iter().map(String::as_str));
    if let Some(bad) = opts
        .trackers
        .iter()
        .find(|t| !valid.contains(&t.trim().to_owned()))
    {
        return Err(CreateError::NotI2p(bad.clone()));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| CreateError::BadName(path.display().to_string()))?;
    validate_component(&name).map_err(|_| CreateError::BadName(name.clone()))?;
    let meta = std::fs::symlink_metadata(path)?;
    let mut files = Vec::new();
    if meta.is_file() {
        files.push((path.to_path_buf(), Vec::new(), meta.len()));
    } else if meta.is_dir() {
        collect(path, Path::new(""), &mut files)?;
    }
    files.retain(|f| f.2 > 0 || meta.is_file());
    if files.is_empty() {
        return Err(CreateError::Empty);
    }
    for (_, comps, _) in &files {
        for c in comps {
            validate_component(c).map_err(|_| CreateError::BadName(c.clone()))?;
        }
    }
    let total: u64 = files.iter().map(|f| f.2).sum();
    if total == 0 {
        return Err(CreateError::Empty);
    }
    let pl = opts
        .piece_length
        .unwrap_or_else(|| auto_piece_length(total));
    if !pl.is_power_of_two() || !(16 * 1024..=16 * 1024 * 1024).contains(&pl) {
        return Err(CreateError::PieceLength);
    }
    // Hash all files as one continuous stream.
    let mut pieces = Vec::new();
    let mut buf = vec![0u8; pl as usize];
    let mut filled = 0usize;
    for (p, _, _) in &files {
        let mut f = std::fs::File::open(p)?;
        loop {
            let n = f.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
            if filled == buf.len() {
                pieces.extend_from_slice(&Sha1::digest(&buf));
                filled = 0;
            }
        }
    }
    if filled > 0 {
        pieces.extend_from_slice(&Sha1::digest(&buf[..filled]));
    }
    let mut info = vec![
        ("name", Value::bytes(name.as_bytes())),
        ("piece length", Value::Int(pl as i64)),
        ("pieces", Value::Bytes(pieces)),
    ];
    if meta.is_file() {
        info.push(("length", Value::Int(total as i64)));
    } else {
        info.push((
            "files",
            Value::List(
                files
                    .iter()
                    .map(|(_, comps, len)| {
                        Value::dict([
                            ("length", Value::Int(*len as i64)),
                            (
                                "path",
                                Value::List(
                                    comps.iter().map(|c| Value::bytes(c.as_bytes())).collect(),
                                ),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ));
    }
    if opts.private {
        info.push(("private", Value::Int(1)));
    }
    let mut root = vec![("info", Value::dict(info))];
    if let Some(first) = valid.first() {
        root.push(("announce", Value::bytes(first.as_bytes())));
        root.push((
            "announce-list",
            Value::List(
                valid
                    .iter()
                    .map(|t| Value::List(vec![Value::bytes(t.as_bytes())]))
                    .collect(),
            ),
        ));
    }
    if let Some(c) = &opts.comment {
        root.push(("comment", Value::bytes(c.as_bytes())));
    }
    if opts.include_creation_date {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        root.push(("creation date", Value::Int(now as i64)));
    }
    Ok(Value::dict(root).encode())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metainfo::Metainfo;

    #[test]
    fn creates_valid_multi_file_torrent() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("share");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.txt"), vec![1u8; 40_000]).unwrap();
        std::fs::write(root.join("sub/b.txt"), vec![2u8; 30_000]).unwrap();
        let t = create_torrent(
            &root,
            &CreateOptions {
                trackers: vec!["http://opentracker.dg2.i2p/a".into()],
                ..CreateOptions::default()
            },
        )
        .unwrap();
        let text = String::from_utf8_lossy(&t);
        assert!(!text.contains("created by"));
        assert!(!text.contains("creation date"));
        let m = Metainfo::from_bytes(&t).unwrap();
        assert_eq!(m.total_length, 70_000);
        assert_eq!(m.files.len(), 2);
        assert_eq!(
            m.all_trackers().collect::<Vec<_>>(),
            ["http://opentracker.dg2.i2p/a"]
        );
        assert_eq!(m.piece_length, 16 * 1024);
    }

    #[test]
    fn refuses_internet_trackers_and_empty() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x.bin");
        std::fs::write(&f, b"data").unwrap();
        let opts = CreateOptions {
            trackers: vec!["http://tracker.example.com/announce".into()],
            ..CreateOptions::default()
        };
        assert!(matches!(
            create_torrent(&f, &opts),
            Err(CreateError::NotI2p(_))
        ));
        let empty = d.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        assert!(matches!(
            create_torrent(&empty, &CreateOptions::default()),
            Err(CreateError::Empty)
        ));
    }

    #[test]
    fn piece_length_scales() {
        assert_eq!(auto_piece_length(1000), 16 * 1024);
        assert_eq!(auto_piece_length(4 << 30), 4 * 1024 * 1024);
        assert!(auto_piece_length(1 << 40) <= 16 * 1024 * 1024);
    }
}
