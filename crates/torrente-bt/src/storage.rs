//! Disk storage. Pieces are assembled in memory (write cache in [`crate::pieces`]) and
//! written in one go from the blocking thread pool once their hash is verified. Hashing
//! also runs on the blocking pool, so the async runtime never stalls on disk or CPU work.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sha1::{Digest, Sha1};

use crate::metainfo::Metainfo;
use crate::pathsafe::safe_join;
use crate::pieces::Bitfield;

const MAX_OPEN_FILES: usize = 64;

#[derive(Debug, Clone)]
struct FileSlot {
    path: PathBuf,
    length: u64,
    offset: u64,
    padding: bool,
}

/// Files of one torrent under a base directory.
pub struct Storage {
    base: PathBuf,
    files: Vec<FileSlot>,
    piece_len: u64,
    total_len: u64,
    preallocate: bool,
    /// Cached open files: (handle, opened for writing).
    handles: Mutex<HashMap<usize, (File, bool)>>,
    /// Pieces verified on disk: the only ones that may be read for uploading.
    have: Mutex<Bitfield>,
}

/// Recursive copy (regular files and directories only: links are not followed).
fn copy_all(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    if meta.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_all(&e.path(), &dst.join(e.file_name()))?;
        }
    } else if meta.is_file() {
        std::fs::copy(src, dst)?;
    }
    Ok(())
}

fn remove_all(p: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(p)?.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

/// Largest block a peer may request.
pub const MAX_READ: u32 = 128 * 1024;

impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Storage")
            .field("files", &self.files.len())
            .finish()
    }
}

fn io_err<E: std::fmt::Display>(e: E) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, e.to_string())
}

/// SHA-1 of a piece, computed on the blocking pool.
pub async fn hash_piece(data: Vec<u8>) -> (Vec<u8>, [u8; 20]) {
    tokio::task::spawn_blocking(move || {
        let h: [u8; 20] = Sha1::digest(&data).into();
        (data, h)
    })
    .await
    .expect("hash task")
}

impl Storage {
    /// Prepares storage for `meta` under `base`. Every path is validated again here.
    pub fn new(base: &Path, meta: &Metainfo, preallocate: bool) -> io::Result<Storage> {
        let mut files = Vec::with_capacity(meta.files.len());
        for f in &meta.files {
            let path = safe_join(base, &f.path).map_err(io_err)?;
            files.push(FileSlot {
                path,
                length: f.length,
                offset: f.offset,
                padding: f.padding,
            });
        }
        Ok(Storage {
            base: base.to_path_buf(),
            files,
            piece_len: meta.piece_length,
            total_len: meta.total_length,
            preallocate,
            handles: Mutex::new(HashMap::new()),
            have: Mutex::new(Bitfield::new(meta.num_pieces())),
        })
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn file_path(&self, idx: usize) -> Option<&Path> {
        self.files.get(idx).map(|f| f.path.as_path())
    }

    /// (file index, offset within file, offset within buffer, length) for a byte range.
    fn segments(&self, start: u64, len: u64) -> Vec<(usize, u64, usize, usize)> {
        let end = start + len;
        let first = self
            .files
            .partition_point(|f| f.offset + f.length <= start)
            .min(self.files.len());
        let mut out = Vec::new();
        for (i, f) in self.files.iter().enumerate().skip(first) {
            if f.offset >= end {
                break;
            }
            if f.length == 0 {
                continue;
            }
            let s = start.max(f.offset);
            let e = end.min(f.offset + f.length);
            if s < e {
                out.push((i, s - f.offset, (s - start) as usize, (e - s) as usize));
            }
        }
        out
    }

    fn with_file<T>(
        &self,
        idx: usize,
        create: bool,
        op: impl FnOnce(&mut File) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut handles = self.handles.lock().expect("handles lock");
        if create && matches!(handles.get(&idx), Some((_, false))) {
            handles.remove(&idx);
        }
        if !handles.contains_key(&idx) {
            let slot = &self.files[idx];
            // Re-check for symlinks planted after the torrent was added.
            let rel = slot.path.strip_prefix(&self.base).map_err(io_err)?;
            safe_join(&self.base, rel).map_err(io_err)?;
            if create {
                if let Some(parent) = slot.path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            let file = OpenOptions::new()
                .read(true)
                .write(create)
                .create(create)
                .truncate(false)
                .open(&slot.path)?;
            if create && self.preallocate && file.metadata()?.len() < slot.length {
                file.set_len(slot.length)?;
            }
            if handles.len() >= MAX_OPEN_FILES {
                if let Some(k) = handles.keys().next().copied() {
                    handles.remove(&k);
                }
            }
            handles.insert(idx, (file, create));
        }
        let (f, _) = handles.get_mut(&idx).expect("handle present");
        op(f)
    }

    /// Writes a verified piece (blocking; call through [`Storage::write_piece`]).
    fn write_piece_sync(&self, index: u32, data: &[u8]) -> io::Result<()> {
        let start = index as u64 * self.piece_len;
        for (fi, foff, boff, len) in self.segments(start, data.len() as u64) {
            if self.files[fi].padding {
                continue;
            }
            self.with_file(fi, true, |f| {
                f.seek(SeekFrom::Start(foff))?;
                f.write_all(&data[boff..boff + len])
            })?;
        }
        Ok(())
    }

    fn read_sync(&self, start: u64, len: usize) -> io::Result<Vec<u8>> {
        if start + len as u64 > self.total_len {
            return Err(io_err("read beyond end of torrent"));
        }
        let mut buf = vec![0u8; len];
        for (fi, foff, boff, l) in self.segments(start, len as u64) {
            if self.files[fi].padding {
                continue; // padding is all zeros
            }
            self.with_file(fi, false, |f| {
                f.seek(SeekFrom::Start(foff))?;
                f.read_exact(&mut buf[boff..boff + l])
            })?;
        }
        Ok(buf)
    }

    /// Marks pieces as verified on disk (after a check or a resume).
    pub fn set_have(&self, bf: &Bitfield) {
        *self.have.lock().expect("have lock") = bf.clone();
    }

    fn piece_size(&self, index: u32) -> u64 {
        let start = index as u64 * self.piece_len;
        self.total_len.saturating_sub(start).min(self.piece_len)
    }

    /// Writes a piece whose hash was already verified, then marks it readable.
    pub async fn write_piece(self: &Arc<Self>, index: u32, data: Vec<u8>) -> io::Result<Vec<u8>> {
        let me = self.clone();
        let data =
            tokio::task::spawn_blocking(move || me.write_piece_sync(index, &data).map(|_| data))
                .await
                .map_err(io::Error::other)??;
        self.have.lock().expect("have lock").set(index);
        Ok(data)
    }

    pub async fn read_block(
        self: &Arc<Self>,
        piece: u32,
        offset: u32,
        len: u32,
    ) -> io::Result<Vec<u8>> {
        let valid = len > 0
            && len <= MAX_READ
            && offset as u64 + len as u64 <= self.piece_size(piece)
            && self.have.lock().expect("have lock").get(piece);
        if !valid {
            return Err(io_err("invalid block request"));
        }
        let me = self.clone();
        let start = piece as u64 * self.piece_len + offset as u64;
        tokio::task::spawn_blocking(move || me.read_sync(start, len as usize))
            .await
            .map_err(io::Error::other)?
    }

    /// Re-verifies all data on disk. Missing files simply mean missing pieces.
    pub async fn check(
        self: &Arc<Self>,
        hashes: Arc<Vec<[u8; 20]>>,
        progress: impl Fn(u32) + Send + Sync + 'static,
    ) -> Bitfield {
        let me = self.clone();
        let progress = Arc::new(progress);
        let n = hashes.len() as u32;
        let parallel = std::thread::available_parallelism()
            .map(|p| p.get())
            .unwrap_or(2)
            .clamp(1, 8) as u32;
        let mut tasks = Vec::new();
        for t in 0..parallel {
            let me = me.clone();
            let hashes = hashes.clone();
            let progress = progress.clone();
            tasks.push(tokio::task::spawn_blocking(move || {
                let mut ok = Vec::new();
                let mut i = t;
                while i < n {
                    let start = i as u64 * me.piece_len;
                    let len = (me.total_len - start).min(me.piece_len) as usize;
                    if let Ok(data) = me.read_sync(start, len) {
                        let h: [u8; 20] = Sha1::digest(&data).into();
                        if h == hashes[i as usize] {
                            ok.push(i);
                        }
                    }
                    progress(i);
                    i += parallel;
                }
                ok
            }));
        }
        let mut bf = Bitfield::new(n);
        for t in tasks {
            if let Ok(v) = t.await {
                for i in v {
                    bf.set(i);
                }
            }
        }
        self.set_have(&bf);
        bf
    }

    /// Closes cached file handles (before moving or deleting files).
    pub fn close(&self) {
        self.handles.lock().expect("handles lock").clear();
    }

    /// Moves the torrent's files under `new_base` (rename, or copy + delete across
    /// filesystems) and returns storage pointing there. Refuses to overwrite anything.
    /// Blocking: call from `spawn_blocking`.
    pub fn relocate(&self, new_base: &Path, meta: &Metainfo) -> io::Result<Storage> {
        self.close();
        // Top-level entries of the torrent under the old base (its folder, or its one file).
        let mut roots: Vec<PathBuf> = Vec::new();
        for f in &meta.files {
            if let Some(first) = f.path.components().next() {
                let r = PathBuf::from(first.as_os_str());
                if !roots.contains(&r) {
                    roots.push(r);
                }
            }
        }
        std::fs::create_dir_all(new_base)?;
        for r in &roots {
            let dst = safe_join(new_base, r).map_err(io_err)?;
            if dst.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} already exists", dst.display()),
                ));
            }
        }
        for r in &roots {
            let src = safe_join(&self.base, r).map_err(io_err)?;
            let dst = safe_join(new_base, r).map_err(io_err)?;
            if !src.exists() {
                continue; // nothing downloaded there (all files skipped)
            }
            if std::fs::rename(&src, &dst).is_err() {
                copy_all(&src, &dst)?;
                remove_all(&src)?;
            }
        }
        let moved = Storage::new(new_base, meta, self.preallocate)?;
        moved.set_have(&self.have.lock().expect("have lock").clone());
        Ok(moved)
    }

    /// Deletes the torrent's files and the empty directories left behind.
    pub fn delete_files(&self) -> io::Result<()> {
        self.close();
        for f in &self.files {
            match std::fs::remove_file(&f.path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            let mut dir = f.path.parent();
            while let Some(d) = dir {
                if d == self.base || std::fs::remove_dir(d).is_err() {
                    break;
                }
                dir = d.parent();
            }
        }
        Ok(())
    }

    /// Size of file `idx` on disk (0 if missing).
    pub fn on_disk_len(&self, idx: usize) -> u64 {
        self.files
            .get(idx)
            .and_then(|f| std::fs::metadata(&f.path).ok())
            .map(|m| m.len())
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metainfo::tests::make_torrent;

    #[tokio::test]
    async fn write_read_check_delete() {
        let a: Vec<u8> = (0..300u32).map(|i| i as u8).collect();
        let b: Vec<u8> = (0..200u32).map(|i| (i * 3) as u8).collect();
        let t = make_torrent(&[("d/a.bin", &a), ("b.bin", &b)], 128, &[]);
        let m = Metainfo::from_bytes(&t).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Storage::new(dir.path(), &m, true).unwrap());

        let mut all = a.clone();
        all.extend_from_slice(&b);
        // Write pieces out of order.
        for i in [3u32, 0, 2, 1] {
            let start = (i * 128) as usize;
            let end = (start + 128).min(all.len());
            s.write_piece(i, all[start..end].to_vec()).await.unwrap();
        }
        assert_eq!(std::fs::read(dir.path().join("root/d/a.bin")).unwrap(), a);
        assert_eq!(std::fs::read(dir.path().join("root/b.bin")).unwrap(), b);
        assert_eq!(s.read_block(2, 10, 100).await.unwrap(), all[266..366]);

        let have = s.check(Arc::new(m.pieces.clone()), |_| {}).await;
        assert!(have.is_full());

        // Corrupt one byte: that piece fails the check.
        s.close();
        let mut bad = b.clone();
        bad[0] ^= 1;
        std::fs::write(dir.path().join("root/b.bin"), &bad).unwrap();
        let have = s.check(Arc::new(m.pieces.clone()), |_| {}).await;
        assert!(!have.get(2));
        assert_eq!(have.count(), 3);

        s.delete_files().unwrap();
        assert!(!dir.path().join("root").exists());
    }

    #[tokio::test]
    async fn missing_files_check_as_empty() {
        let d = vec![1u8; 100];
        let m = Metainfo::from_bytes(&make_torrent(&[("x.bin", &d)], 64, &[])).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Storage::new(dir.path(), &m, false).unwrap());
        assert_eq!(s.check(Arc::new(m.pieces.clone()), |_| {}).await.count(), 0);
        assert!(s.read_block(0, 0, 10).await.is_err());
    }

    #[tokio::test]
    async fn reads_only_verified_pieces_within_bounds() {
        let d = vec![5u8; 100];
        let m = Metainfo::from_bytes(&make_torrent(&[("x.bin", &d)], 64, &[])).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Storage::new(dir.path(), &m, false).unwrap());
        s.write_piece(0, d[..64].to_vec()).await.unwrap();
        assert_eq!(s.read_block(0, 0, 64).await.unwrap(), d[..64]);
        assert!(s.read_block(1, 0, 10).await.is_err(), "piece not verified");
        assert!(s.read_block(0, 60, 10).await.is_err(), "beyond piece end");
        assert!(s.read_block(0, 0, 0).await.is_err(), "empty");
        assert!(s.read_block(0, 0, MAX_READ + 1).await.is_err(), "too large");
    }

    #[tokio::test]
    async fn hashing_on_pool() {
        let (data, h) = hash_piece(b"abc".to_vec()).await;
        assert_eq!(data, b"abc");
        assert_eq!(hex::encode(h), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }
}
