//! Persistent state (torrent list and resume data) in a redb database.
//!
//! Every value goes through a [`Sealer`]: plain by default, and an authenticated cipher when
//! state encryption is on (phase 7). Keys are derived by the sealer too, so an encrypted
//! database does not reveal info-hashes in its keys.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use redb::{Database, ReadableTable, TableDefinition};

use crate::fsutil::create_private_dir;

const TORRENTS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("torrents");
const KV: TableDefinition<&str, &[u8]> = TableDefinition::new("kv");

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("state database error: {0}")]
    Db(Box<redb::Error>),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot decrypt the state (wrong password or corrupt data)")]
    Unseal,
}

fn db<E: Into<redb::Error>>(e: E) -> StateError {
    StateError::Db(Box::new(e.into()))
}

/// Transforms stored keys and values (identity or encryption).
pub trait Sealer: Send + Sync {
    fn key(&self, raw: &[u8]) -> Vec<u8>;
    fn seal(&self, plain: &[u8]) -> Vec<u8>;
    fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, StateError>;
}

/// No encryption.
pub struct Plain;

impl Sealer for Plain {
    fn key(&self, raw: &[u8]) -> Vec<u8> {
        raw.to_vec()
    }
    fn seal(&self, plain: &[u8]) -> Vec<u8> {
        plain.to_vec()
    }
    fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, StateError> {
        Ok(sealed.to_vec())
    }
}

/// The state store. Blocking: call from `spawn_blocking` in async code.
pub struct State {
    db: Database,
    path: PathBuf,
    sealer: Arc<dyn Sealer>,
}

impl State {
    pub fn open(path: &Path, sealer: Arc<dyn Sealer>) -> Result<State, StateError> {
        if let Some(parent) = path.parent() {
            create_private_dir(parent)?;
        }
        let database = Database::create(path).map_err(db)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        let tx = database.begin_write().map_err(db)?;
        tx.open_table(TORRENTS).map_err(db)?;
        tx.open_table(KV).map_err(db)?;
        tx.commit().map_err(db)?;
        Ok(State {
            db: database,
            path: path.to_path_buf(),
            sealer,
        })
    }

    /// Seals `key` together with `value`: the key comes back on reading, so records cannot be
    /// swapped between keys and the store can be re-encrypted without knowing the key names.
    fn seal_bound(&self, key: &[u8], value: &[u8]) -> Vec<u8> {
        let mut plain = Vec::with_capacity(2 + key.len() + value.len());
        plain.extend_from_slice(&(key.len() as u16).to_be_bytes());
        plain.extend_from_slice(key);
        plain.extend_from_slice(value);
        self.sealer.seal(&plain)
    }

    fn open_bound(&self, sealed: &[u8]) -> Result<(Vec<u8>, Vec<u8>), StateError> {
        let plain = self.sealer.open(sealed)?;
        let n = u16::from_be_bytes(
            plain
                .get(..2)
                .ok_or(StateError::Unseal)?
                .try_into()
                .unwrap(),
        ) as usize;
        let key = plain.get(2..2 + n).ok_or(StateError::Unseal)?.to_vec();
        Ok((key, plain[2 + n..].to_vec()))
    }

    /// Every record of both tables, decrypted: (torrent?, key, value).
    fn dump(&self) -> Result<Vec<Record>, StateError> {
        let tx = self.db.begin_read().map_err(db)?;
        let mut out = Vec::new();
        let t = tx.open_table(TORRENTS).map_err(db)?;
        for item in t.iter().map_err(db)? {
            let (_, v) = item.map_err(db)?;
            let (k, v) = self.open_bound(v.value())?;
            out.push((true, k, v));
        }
        let t = tx.open_table(KV).map_err(db)?;
        for item in t.iter().map_err(db)? {
            let (_, v) = item.map_err(db)?;
            let (k, v) = self.open_bound(v.value())?;
            out.push((false, k, v));
        }
        Ok(out)
    }

    /// Re-encrypts the store at `path` from sealer `from` to sealer `to` (turning encryption
    /// on or off, or changing the password). Written to a new file first; the old file is
    /// then overwritten with zeros and replaced, so a crash never loses the state.
    pub fn migrate(
        path: &Path,
        from: Arc<dyn Sealer>,
        to: Arc<dyn Sealer>,
    ) -> Result<(), StateError> {
        let records = State::open(path, from)?.dump()?;
        let tmp = path.with_extension("migrating");
        let _ = wipe_file(&tmp);
        {
            let new = State::open(&tmp, to)?;
            let tx = new.db.begin_write().map_err(db)?;
            {
                let mut tt = tx.open_table(TORRENTS).map_err(db)?;
                let mut kv = tx.open_table(KV).map_err(db)?;
                for (torrent, k, v) in &records {
                    let sealed = new.seal_bound(k, v);
                    if *torrent {
                        tt.insert(new.sealer.key(k).as_slice(), sealed.as_slice())
                            .map_err(db)?;
                    } else {
                        let name = hex_key(&new.sealer.key(k));
                        kv.insert(name.as_str(), sealed.as_slice()).map_err(db)?;
                    }
                }
            }
            tx.commit().map_err(db)?;
        }
        drop(records);
        wipe_file(path)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Stores (or replaces) a torrent's record, keyed by its info-hash.
    pub fn put_torrent(&self, info_hash: &[u8; 20], record: &[u8]) -> Result<(), StateError> {
        let tx = self.db.begin_write().map_err(db)?;
        {
            let mut t = tx.open_table(TORRENTS).map_err(db)?;
            t.insert(
                self.sealer.key(info_hash).as_slice(),
                self.seal_bound(info_hash, record).as_slice(),
            )
            .map_err(db)?;
        }
        tx.commit().map_err(db)
    }

    /// Stores several records in one transaction.
    pub fn put_torrents(&self, records: &[([u8; 20], Vec<u8>)]) -> Result<(), StateError> {
        let tx = self.db.begin_write().map_err(db)?;
        {
            let mut t = tx.open_table(TORRENTS).map_err(db)?;
            for (ih, rec) in records {
                t.insert(
                    self.sealer.key(ih).as_slice(),
                    self.seal_bound(ih, rec).as_slice(),
                )
                .map_err(db)?;
            }
        }
        tx.commit().map_err(db)
    }

    /// Makes the stored torrents exactly `records`: writes them and deletes every other
    /// record, in one transaction (so a missed removal can never leave a stale entry).
    pub fn sync_torrents(&self, records: &[([u8; 20], Vec<u8>)]) -> Result<(), StateError> {
        let live: HashSet<Vec<u8>> = records.iter().map(|(ih, _)| self.sealer.key(ih)).collect();
        let tx = self.db.begin_write().map_err(db)?;
        {
            let mut t = tx.open_table(TORRENTS).map_err(db)?;
            let mut stale = Vec::new();
            for item in t.iter().map_err(db)? {
                let (k, _) = item.map_err(db)?;
                if !live.contains(k.value()) {
                    stale.push(k.value().to_vec());
                }
            }
            for k in stale {
                t.remove(k.as_slice()).map_err(db)?;
            }
            for (ih, rec) in records {
                t.insert(
                    self.sealer.key(ih).as_slice(),
                    self.seal_bound(ih, rec).as_slice(),
                )
                .map_err(db)?;
            }
        }
        tx.commit().map_err(db)
    }

    pub fn remove_torrent(&self, info_hash: &[u8; 20]) -> Result<(), StateError> {
        let tx = self.db.begin_write().map_err(db)?;
        {
            let mut t = tx.open_table(TORRENTS).map_err(db)?;
            t.remove(self.sealer.key(info_hash).as_slice())
                .map_err(db)?;
        }
        tx.commit().map_err(db)
    }

    /// All stored torrent records (decrypted).
    pub fn torrents(&self) -> Result<Vec<Vec<u8>>, StateError> {
        let tx = self.db.begin_read().map_err(db)?;
        let t = tx.open_table(TORRENTS).map_err(db)?;
        let mut out = Vec::new();
        for item in t.iter().map_err(db)? {
            let (_, v) = item.map_err(db)?;
            out.push(self.open_bound(v.value())?.1);
        }
        Ok(out)
    }

    pub fn put(&self, key: &str, value: &[u8]) -> Result<(), StateError> {
        let k = hex_key(&self.sealer.key(key.as_bytes()));
        let tx = self.db.begin_write().map_err(db)?;
        {
            let mut t = tx.open_table(KV).map_err(db)?;
            t.insert(
                k.as_str(),
                self.seal_bound(key.as_bytes(), value).as_slice(),
            )
            .map_err(db)?;
        }
        tx.commit().map_err(db)
    }

    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StateError> {
        let k = hex_key(&self.sealer.key(key.as_bytes()));
        let tx = self.db.begin_read().map_err(db)?;
        let t = tx.open_table(KV).map_err(db)?;
        match t.get(k.as_str()).map_err(db)? {
            Some(v) => {
                let (name, value) = self.open_bound(v.value())?;
                // A record moved under another key is rejected.
                if name != key.as_bytes() {
                    return Err(StateError::Unseal);
                }
                Ok(Some(value))
            }
            None => Ok(None),
        }
    }

    pub fn delete(&self, key: &str) -> Result<(), StateError> {
        let k = hex_key(&self.sealer.key(key.as_bytes()));
        let tx = self.db.begin_write().map_err(db)?;
        {
            let mut t = tx.open_table(KV).map_err(db)?;
            t.remove(k.as_str()).map_err(db)?;
        }
        tx.commit().map_err(db)
    }

    /// Deletes every key/value record whose name starts with `prefix`. Names are hashed in
    /// the table, so this opens each record to read its bound name.
    pub fn delete_prefix(&self, prefix: &str) -> Result<usize, StateError> {
        let tx = self.db.begin_write().map_err(db)?;
        let mut n = 0;
        {
            let mut t = tx.open_table(KV).map_err(db)?;
            let mut doomed = Vec::new();
            for item in t.iter().map_err(db)? {
                let (k, v) = item.map_err(db)?;
                if let Ok((name, _)) = self.open_bound(v.value()) {
                    if name.starts_with(prefix.as_bytes()) {
                        doomed.push(k.value().to_owned());
                    }
                }
            }
            for k in doomed {
                t.remove(k.as_str()).map_err(db)?;
                n += 1;
            }
        }
        tx.commit().map_err(db)?;
        Ok(n)
    }

    /// Deletes every record and compacts the file so freed pages holding old records are
    /// released. Pages may still survive on disk (filesystem/SSD behaviour): use [`wipe`]
    /// for a full reset, and state encryption for real protection.
    ///
    /// [`wipe`]: State::wipe
    pub fn clear(&mut self) -> Result<(), StateError> {
        let tx = self.db.begin_write().map_err(db)?;
        tx.delete_table(TORRENTS).map_err(db)?;
        tx.delete_table(KV).map_err(db)?;
        tx.open_table(TORRENTS).map_err(db)?;
        tx.open_table(KV).map_err(db)?;
        tx.commit().map_err(db)?;
        // Compaction may need several passes to move every page.
        while self.db.compact().map_err(db)? {}
        Ok(())
    }

    /// Closes the database, overwrites the file with zeros and deletes it
    /// (`torrente reset`). Best effort: copy-on-write filesystems and SSDs may keep old blocks.
    pub fn wipe(self) -> Result<(), StateError> {
        let path = self.path.clone();
        drop(self);
        wipe_file(&path)
    }
}

/// Overwrites a file with zeros, syncs it and removes it.
pub fn wipe_file(path: &Path) -> Result<(), StateError> {
    let len = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    {
        let mut f = std::fs::OpenOptions::new().write(true).open(path)?;
        let zeros = vec![0u8; 64 * 1024];
        let mut left = len;
        while left > 0 {
            let n = left.min(zeros.len() as u64) as usize;
            f.write_all(&zeros[..n])?;
            left -= n as u64;
        }
        f.sync_all()?;
    }
    std::fs::remove_file(path)?;
    Ok(())
}

/// A decrypted record: (in the torrents table?, key, value).
type Record = (bool, Vec<u8>, Vec<u8>);

fn hex_key(k: &[u8]) -> String {
    k.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_records() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state/state.redb");
        {
            let s = State::open(&p, Arc::new(Plain)).unwrap();
            s.put_torrent(&[1; 20], b"one").unwrap();
            s.put_torrents(&[([2; 20], b"two".to_vec()), ([1; 20], b"uno".to_vec())])
                .unwrap();
            s.put("settings", b"x").unwrap();
        }
        let mut s = State::open(&p, Arc::new(Plain)).unwrap();
        let mut all = s.torrents().unwrap();
        all.sort();
        assert_eq!(all, vec![b"two".to_vec(), b"uno".to_vec()]);
        assert_eq!(s.get("settings").unwrap(), Some(b"x".to_vec()));
        s.remove_torrent(&[2; 20]).unwrap();
        assert_eq!(s.torrents().unwrap().len(), 1);
        s.delete("settings").unwrap();
        assert_eq!(s.get("settings").unwrap(), None);
        s.clear().unwrap();
        assert!(s.torrents().unwrap().is_empty());
        s.put_torrent(&[3; 20], b"secret-name").unwrap();
        s.wipe().unwrap();
        assert!(!p.exists());
    }

    #[test]
    fn sync_removes_stale_records() {
        let d = tempfile::tempdir().unwrap();
        let s = State::open(&d.path().join("s.redb"), Arc::new(Plain)).unwrap();
        s.put_torrents(&[([1; 20], b"a".to_vec()), ([2; 20], b"b".to_vec())])
            .unwrap();
        s.sync_torrents(&[([2; 20], b"b2".to_vec())]).unwrap();
        assert_eq!(s.torrents().unwrap(), vec![b"b2".to_vec()]);
        s.sync_torrents(&[]).unwrap();
        assert!(s.torrents().unwrap().is_empty());
    }

    #[test]
    fn migrates_between_plain_and_encrypted() {
        use crate::crypto::Encrypted;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.redb");
        {
            let s = State::open(&p, Arc::new(Plain)).unwrap();
            s.put_torrent(&[7; 20], b"Some Torrent Name record")
                .unwrap();
            s.put("identity.private_key", b"KEYDATA-123").unwrap();
        }
        let enc: Arc<dyn Sealer> =
            Arc::new(Encrypted::create(&d.path().join("state.key"), "pw").unwrap());
        State::migrate(&p, Arc::new(Plain), enc.clone()).unwrap();
        // Nothing readable on disk any more.
        let raw = std::fs::read(&p).unwrap();
        for needle in [&b"Some Torrent"[..], b"KEYDATA", b"identity", &[7u8; 20]] {
            assert!(!raw.windows(needle.len()).any(|w| w == needle));
        }
        assert!(!p.with_extension("migrating").exists());
        {
            let s = State::open(&p, enc.clone()).unwrap();
            assert_eq!(
                s.torrents().unwrap(),
                vec![b"Some Torrent Name record".to_vec()]
            );
            assert_eq!(
                s.get("identity.private_key").unwrap(),
                Some(b"KEYDATA-123".to_vec())
            );
            // The wrong key cannot read it.
            let other: Arc<dyn Sealer> =
                Arc::new(Encrypted::create(&d.path().join("other.key"), "pw2").unwrap());
            drop(s);
            assert!(State::open(&p, other).unwrap().torrents().is_err());
        }
        // And back to plain.
        State::migrate(&p, enc, Arc::new(Plain)).unwrap();
        let s = State::open(&p, Arc::new(Plain)).unwrap();
        assert_eq!(
            s.get("identity.private_key").unwrap(),
            Some(b"KEYDATA-123".to_vec())
        );
        assert_eq!(s.torrents().unwrap().len(), 1);
    }
}
