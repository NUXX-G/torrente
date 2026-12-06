//! Torrent metainfo (BEP 3, v1). Parsed with strict limits.

use std::path::PathBuf;

use sha1::{Digest, Sha1};

use crate::bencode::{self, Limits, Value};
use crate::pathsafe::{validate_component, validate_relative, PathError};

/// Maximum size of a .torrent file / info dictionary we accept.
pub const MAX_METAINFO: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 100_000;
const MAX_PIECE_LEN: u64 = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum MetainfoError {
    #[error("the torrent file is larger than {MAX_METAINFO} bytes")]
    TooLarge,
    #[error("invalid bencode: {0}")]
    Bencode(#[from] bencode::DecodeError),
    #[error("missing or invalid field: {0}")]
    Field(&'static str),
    #[error("unsafe path in torrent: {0}")]
    Path(#[from] PathError),
    #[error("BitTorrent v2-only torrents are not supported yet")]
    V2Only,
    #[error("too many files in torrent")]
    TooManyFiles,
}

/// 20-byte SHA-1 info-hash.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InfoHash(pub [u8; 20]);

impl InfoHash {
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
    pub fn from_hex(s: &str) -> Option<InfoHash> {
        let v = hex::decode(s.trim()).ok()?;
        Some(InfoHash(v.try_into().ok()?))
    }
}

impl std::fmt::Debug for InfoHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "InfoHash({})", &self.to_hex()[..8])
    }
}

impl std::fmt::Display for InfoHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// One file inside the torrent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    /// Path relative to the torrent's root folder (already validated).
    pub path: PathBuf,
    pub length: u64,
    /// Offset of the first byte in the torrent's linear byte space.
    pub offset: u64,
    /// BEP 47 padding file: never written to disk.
    pub padding: bool,
}

/// Parsed and validated metainfo.
#[derive(Debug, Clone)]
pub struct Metainfo {
    pub info_hash: InfoHash,
    /// Root name (folder for multi-file torrents, file name for single-file ones).
    pub name: String,
    pub piece_length: u64,
    pub pieces: Vec<[u8; 20]>,
    pub files: Vec<FileInfo>,
    pub total_length: u64,
    pub multi_file: bool,
    pub private: bool,
    /// Tiers of announce URLs, as found in the file (not filtered).
    pub trackers: Vec<Vec<String>>,
    pub comment: Option<String>,
    pub created_by: Option<String>,
    pub creation_date: Option<i64>,
    /// Exact bencoded info dictionary (served to peers via ut_metadata).
    pub info_bytes: Vec<u8>,
}

fn utf8_field<'a>(d: &'a Value, key: &str) -> Option<&'a str> {
    // Prefer the explicit UTF-8 variant some clients add.
    d.get(&format!("{key}.utf-8"))
        .and_then(Value::as_str)
        .or_else(|| d.get(key).and_then(Value::as_str))
}

impl Metainfo {
    /// Parses a complete .torrent file.
    pub fn from_bytes(data: &[u8]) -> Result<Metainfo, MetainfoError> {
        if data.len() > MAX_METAINFO {
            return Err(MetainfoError::TooLarge);
        }
        let limits = Limits {
            max_depth: 32,
            max_items: 2_000_000,
            max_string: MAX_METAINFO,
        };
        let (root, info_raw) = bencode::decode_with_info(data, limits)?;
        let info_raw = info_raw.ok_or(MetainfoError::Field("info"))?;
        let mut m = Self::from_info_bytes(info_raw)?;

        let mut tiers: Vec<Vec<String>> = Vec::new();
        if let Some(list) = root.get("announce-list").and_then(Value::as_list) {
            for tier in list.iter().take(64) {
                let urls: Vec<String> = tier
                    .as_list()
                    .unwrap_or_default()
                    .iter()
                    .take(64)
                    .filter_map(|u| u.as_str().map(|s| s.trim().to_owned()))
                    .filter(|s| !s.is_empty())
                    .collect();
                if !urls.is_empty() {
                    tiers.push(urls);
                }
            }
        }
        if let Some(a) = root.get("announce").and_then(Value::as_str) {
            let a = a.trim().to_owned();
            if !a.is_empty() && !tiers.iter().flatten().any(|u| *u == a) {
                tiers.insert(0, vec![a]);
            }
        }
        m.trackers = tiers;
        m.comment = utf8_field(&root, "comment").map(str::to_owned);
        m.created_by = root
            .get("created by")
            .and_then(Value::as_str)
            .map(str::to_owned);
        m.creation_date = root.get("creation date").and_then(Value::as_int);
        Ok(m)
    }

    /// Parses an info dictionary (e.g. obtained from peers for a magnet link).
    pub fn from_info_bytes(info_raw: &[u8]) -> Result<Metainfo, MetainfoError> {
        if info_raw.len() > MAX_METAINFO {
            return Err(MetainfoError::TooLarge);
        }
        let info = bencode::decode(info_raw)?;
        info.as_dict().ok_or(MetainfoError::Field("info"))?;
        let info_hash = InfoHash(Sha1::digest(info_raw).into());

        let name = utf8_field(&info, "name").ok_or(MetainfoError::Field("name"))?;
        validate_component(name)?;
        let piece_length = info
            .get("piece length")
            .and_then(Value::as_int)
            .filter(|&n| n > 0 && (n as u64) <= MAX_PIECE_LEN)
            .ok_or(MetainfoError::Field("piece length"))? as u64;
        let pieces_raw = match info.get("pieces").and_then(Value::as_bytes) {
            Some(p) => p,
            None if info.get("meta version").and_then(Value::as_int) == Some(2) => {
                return Err(MetainfoError::V2Only)
            }
            None => return Err(MetainfoError::Field("pieces")),
        };
        if pieces_raw.is_empty() || pieces_raw.len() % 20 != 0 {
            return Err(MetainfoError::Field("pieces"));
        }
        let pieces: Vec<[u8; 20]> = pieces_raw
            .chunks_exact(20)
            .map(|c| c.try_into().expect("chunk of 20"))
            .collect();

        let mut files = Vec::new();
        let mut offset: u64 = 0;
        let multi_file;
        if let Some(list) = info.get("files").and_then(Value::as_list) {
            multi_file = true;
            if list.is_empty() {
                return Err(MetainfoError::Field("files"));
            }
            if list.len() > MAX_FILES {
                return Err(MetainfoError::TooManyFiles);
            }
            for f in list {
                let length =
                    f.get("length")
                        .and_then(Value::as_int)
                        .filter(|&n| n >= 0)
                        .ok_or(MetainfoError::Field("files.length"))? as u64;
                let path_list = f
                    .get("path.utf-8")
                    .or_else(|| f.get("path"))
                    .and_then(Value::as_list)
                    .ok_or(MetainfoError::Field("files.path"))?;
                let comps: Vec<String> = path_list
                    .iter()
                    .map(|c| c.as_str().map(str::to_owned))
                    .collect::<Option<_>>()
                    .ok_or(MetainfoError::Field("files.path"))?;
                let rel = validate_relative(&comps)?;
                let padding = f
                    .get("attr")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.contains('p'));
                files.push(FileInfo {
                    path: PathBuf::from(name).join(rel),
                    length,
                    offset,
                    padding,
                });
                offset = offset
                    .checked_add(length)
                    .ok_or(MetainfoError::Field("files.length"))?;
            }
        } else {
            multi_file = false;
            let length = info
                .get("length")
                .and_then(Value::as_int)
                .filter(|&n| n >= 0)
                .ok_or(MetainfoError::Field("length"))? as u64;
            files.push(FileInfo {
                path: PathBuf::from(name),
                length,
                offset: 0,
                padding: false,
            });
            offset = length;
        }
        let total_length = offset;
        if total_length == 0 {
            return Err(MetainfoError::Field("length"));
        }
        let expected = total_length.div_ceil(piece_length);
        if expected != pieces.len() as u64 {
            return Err(MetainfoError::Field("pieces count"));
        }
        // Duplicate paths (case-insensitive, for Windows/macOS) are rejected.
        let mut seen = std::collections::HashSet::new();
        for f in &files {
            if !f.padding && !seen.insert(f.path.to_string_lossy().to_lowercase()) {
                return Err(MetainfoError::Field("duplicate file path"));
            }
        }

        Ok(Metainfo {
            info_hash,
            name: name.to_owned(),
            piece_length,
            pieces,
            files,
            total_length,
            multi_file,
            private: info.get("private").and_then(Value::as_int) == Some(1),
            trackers: Vec::new(),
            comment: None,
            created_by: None,
            creation_date: None,
            info_bytes: info_raw.to_vec(),
        })
    }

    pub fn num_pieces(&self) -> u32 {
        self.pieces.len() as u32
    }

    /// Length of piece `index` (the last one may be shorter).
    pub fn piece_size(&self, index: u32) -> u64 {
        let start = index as u64 * self.piece_length;
        (self.total_length - start).min(self.piece_length)
    }

    /// All announce URLs, flattened in tier order.
    pub fn all_trackers(&self) -> impl Iterator<Item = &str> {
        self.trackers.iter().flatten().map(String::as_str)
    }

    /// Indices of files overlapping piece `index`.
    pub fn files_for_piece(&self, index: u32) -> impl Iterator<Item = usize> + '_ {
        let start = index as u64 * self.piece_length;
        let end = start + self.piece_size(index);
        self.files
            .iter()
            .enumerate()
            .filter(move |(_, f)| f.length > 0 && f.offset < end && f.offset + f.length > start)
            .map(|(i, _)| i)
    }

    /// Range of pieces `[first, last]` covering file `idx` (None for empty files).
    pub fn pieces_for_file(&self, idx: usize) -> Option<(u32, u32)> {
        let f = self.files.get(idx)?;
        if f.length == 0 {
            return None;
        }
        let first = (f.offset / self.piece_length) as u32;
        let last = ((f.offset + f.length - 1) / self.piece_length) as u32;
        Some((first, last))
    }

    /// Builds a .torrent file from this metainfo (used when saving magnet results).
    pub fn to_torrent_bytes(&self) -> Vec<u8> {
        let mut out = b"d".to_vec();
        if let Some(first) = self.trackers.first().and_then(|t| t.first()) {
            Value::bytes("announce").encode_into(&mut out);
            Value::bytes(first.as_bytes()).encode_into(&mut out);
            Value::bytes("announce-list").encode_into(&mut out);
            Value::List(
                self.trackers
                    .iter()
                    .map(|t| Value::List(t.iter().map(|u| Value::bytes(u.as_bytes())).collect()))
                    .collect(),
            )
            .encode_into(&mut out);
        }
        Value::bytes("info").encode_into(&mut out);
        out.extend_from_slice(&self.info_bytes);
        out.push(b'e');
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a .torrent for tests from in-memory file contents.
    pub fn make_torrent(files: &[(&str, &[u8])], piece_length: u64, trackers: &[&str]) -> Vec<u8> {
        let mut all = Vec::new();
        for (_, d) in files {
            all.extend_from_slice(d);
        }
        let mut pieces = Vec::new();
        for chunk in all.chunks(piece_length as usize) {
            pieces.extend_from_slice(&Sha1::digest(chunk));
        }
        let mut info = vec![
            ("piece length", Value::Int(piece_length as i64)),
            ("pieces", Value::Bytes(pieces)),
        ];
        if files.len() == 1 {
            info.push(("name", Value::bytes(files[0].0)));
            info.push(("length", Value::Int(files[0].1.len() as i64)));
        } else {
            info.push(("name", Value::bytes("root")));
            info.push((
                "files",
                Value::List(
                    files
                        .iter()
                        .map(|(n, d)| {
                            Value::dict([
                                ("length", Value::Int(d.len() as i64)),
                                (
                                    "path",
                                    Value::List(n.split('/').map(Value::bytes).collect()),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ));
        }
        let mut root = vec![("info", Value::dict(info))];
        if let Some(t) = trackers.first() {
            root.push(("announce", Value::bytes(*t)));
            root.push((
                "announce-list",
                Value::List(vec![Value::List(
                    trackers.iter().map(|t| Value::bytes(*t)).collect(),
                )]),
            ));
        }
        Value::dict(root).encode()
    }

    #[test]
    fn single_file() {
        let data = vec![7u8; 1000];
        let t = make_torrent(&[("file.bin", &data)], 256, &["http://t.i2p/a"]);
        let m = Metainfo::from_bytes(&t).unwrap();
        assert_eq!(m.name, "file.bin");
        assert_eq!(m.total_length, 1000);
        assert_eq!(m.num_pieces(), 4);
        assert_eq!(m.piece_size(3), 1000 - 768);
        assert!(!m.multi_file);
        assert_eq!(m.all_trackers().collect::<Vec<_>>(), ["http://t.i2p/a"]);
        // Info-hash is SHA-1 of the exact info dictionary bytes.
        assert_eq!(m.info_hash.0, <[u8; 20]>::from(Sha1::digest(&m.info_bytes)));
        // Round trip through to_torrent_bytes keeps the hash.
        let again = Metainfo::from_bytes(&m.to_torrent_bytes()).unwrap();
        assert_eq!(again.info_hash, m.info_hash);
    }

    #[test]
    fn multi_file_layout() {
        let a = vec![1u8; 300];
        let b = vec![2u8; 200];
        let t = make_torrent(&[("dir/a.txt", &a), ("b.txt", &b)], 256, &[]);
        let m = Metainfo::from_bytes(&t).unwrap();
        assert!(m.multi_file);
        assert_eq!(
            m.files[0].path,
            PathBuf::from("root").join("dir").join("a.txt")
        );
        assert_eq!(m.files[1].offset, 300);
        assert_eq!(m.files_for_piece(1).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(m.pieces_for_file(1), Some((1, 1)));
    }

    #[test]
    fn rejects_malicious_paths() {
        let d = [0u8; 10];
        for bad in ["../evil", "a/../../evil", "CON", "x/NUL.txt", "a:b"] {
            let t = make_torrent(&[(bad, &d), ("ok", &d)], 16, &[]);
            assert!(Metainfo::from_bytes(&t).is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_inconsistent_pieces() {
        let info = Value::dict([
            ("name", Value::bytes("x")),
            ("length", Value::Int(100)),
            ("piece length", Value::Int(10)),
            ("pieces", Value::Bytes(vec![0; 20])),
        ]);
        let t = Value::dict([("info", info)]).encode();
        assert!(Metainfo::from_bytes(&t).is_err());
    }

    #[test]
    fn parses_the_sample_torrents_if_present() {
        // Local test material (never committed). Every announce URL in these files is an
        // internet tracker, which Torrente must ignore.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../torrentsPruebas");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for e in entries.flatten() {
            let data = std::fs::read(e.path()).unwrap();
            let m = Metainfo::from_bytes(&data).expect("sample torrent parses");
            assert!(m.total_length > 0);
            assert!(m.all_trackers().count() > 0);
            assert_eq!(
                crate::tracker::i2p_trackers(m.all_trackers()).len(),
                0,
                "no internet tracker may be used"
            );
        }
    }
}
