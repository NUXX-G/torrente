//! Persistent state (torrent list and resume data) in a redb database.
//!
//! Every value goes through a [`Sealer`]: plain by default, and an authenticated cipher when
//! state encryption is on (phase 7). Keys are derived by the sealer too, so an encrypted
//! database does not reveal info-hashes in its keys.

use std::path::Path;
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
            sealer,
        })
    }

    /// Stores (or replaces) a torrent's record, keyed by its info-hash.
    pub fn put_torrent(&self, info_hash: &[u8; 20], record: &[u8]) -> Result<(), StateError> {
        let tx = self.db.begin_write().map_err(db)?;
        {
            let mut t = tx.open_table(TORRENTS).map_err(db)?;
            t.insert(
                self.sealer.key(info_hash).as_slice(),
                self.sealer.seal(record).as_slice(),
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
                    self.sealer.seal(rec).as_slice(),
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
            out.push(self.sealer.open(v.value())?);
        }
        Ok(out)
    }

    pub fn put(&self, key: &str, value: &[u8]) -> Result<(), StateError> {
        let k = hex_key(&self.sealer.key(key.as_bytes()));
        let tx = self.db.begin_write().map_err(db)?;
        {
            let mut t = tx.open_table(KV).map_err(db)?;
            t.insert(k.as_str(), self.sealer.seal(value).as_slice())
                .map_err(db)?;
        }
        tx.commit().map_err(db)
    }

    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StateError> {
        let k = hex_key(&self.sealer.key(key.as_bytes()));
        let tx = self.db.begin_read().map_err(db)?;
        let t = tx.open_table(KV).map_err(db)?;
        match t.get(k.as_str()).map_err(db)? {
            Some(v) => Ok(Some(self.sealer.open(v.value())?)),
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

    /// Deletes every record (used by `torrente reset` and when history is disabled).
    pub fn clear(&self) -> Result<(), StateError> {
        let tx = self.db.begin_write().map_err(db)?;
        tx.delete_table(TORRENTS).map_err(db)?;
        tx.delete_table(KV).map_err(db)?;
        tx.open_table(TORRENTS).map_err(db)?;
        tx.open_table(KV).map_err(db)?;
        tx.commit().map_err(db)
    }
}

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
        let s = State::open(&p, Arc::new(Plain)).unwrap();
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
    }
}
