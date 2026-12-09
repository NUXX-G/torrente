//! Serialisation of [`ResumeData`] (bencode, versioned) for the persistent state store.

use std::path::PathBuf;

use crate::bencode::{self, Limits, Value};
use crate::metainfo::InfoHash;
use crate::torrent::ResumeData;

const VERSION: i64 = 1;

#[derive(Debug, thiserror::Error)]
pub enum ResumeError {
    #[error("corrupt resume record: {0}")]
    Corrupt(&'static str),
    #[error("resume record version {0} is not supported")]
    Version(i64),
    #[error(transparent)]
    Bencode(#[from] bencode::DecodeError),
}

impl ResumeData {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut d: Vec<(&str, Value)> = vec![
            ("v", Value::Int(VERSION)),
            ("ih", Value::Bytes(self.info_hash.0.to_vec())),
            ("name", Value::bytes(self.name.as_bytes())),
            (
                "dir",
                Value::bytes(self.save_dir.to_string_lossy().as_bytes()),
            ),
            ("prio", Value::Bytes(self.file_priorities.clone())),
            ("seq", Value::Int(self.sequential as i64)),
            ("paused", Value::Int(self.paused as i64)),
            ("up", Value::Int(self.uploaded as i64)),
            ("down", Value::Int(self.downloaded as i64)),
            ("added", Value::Int(self.added_at as i64)),
            ("seedsec", Value::Int(self.seeding_secs as i64)),
            ("dl", Value::Int(self.down_limit as i64)),
            ("ul", Value::Int(self.up_limit as i64)),
            (
                "tr",
                Value::List(
                    self.trackers
                        .iter()
                        .map(|t| Value::bytes(t.as_bytes()))
                        .collect(),
                ),
            ),
        ];
        if let Some(t) = &self.torrent {
            d.push(("torrent", Value::Bytes(t.clone())));
        }
        if let Some(m) = &self.magnet {
            d.push(("magnet", Value::bytes(m.as_bytes())));
        }
        if let Some(h) = &self.have {
            d.push(("have", Value::Bytes(h.clone())));
        }
        if let Some(c) = self.completed_at {
            d.push(("done", Value::Int(c as i64)));
        }
        if self.network == crate::transport::Network::Clear {
            d.push(("net", Value::Int(1)));
        }
        if self.awaiting_files {
            d.push(("choose", Value::Int(1)));
        }
        Value::dict(d).encode()
    }

    pub fn from_bytes(b: &[u8]) -> Result<ResumeData, ResumeError> {
        let v = bencode::decode_with(
            b,
            Limits {
                max_depth: 8,
                max_items: 100_000,
                max_string: 64 * 1024 * 1024,
            },
        )?;
        let int = |k: &'static str| -> Result<u64, ResumeError> {
            v.get(k)
                .and_then(Value::as_int)
                .filter(|i| *i >= 0)
                .map(|i| i as u64)
                .ok_or(ResumeError::Corrupt(k))
        };
        let version = v
            .get("v")
            .and_then(Value::as_int)
            .ok_or(ResumeError::Corrupt("v"))?;
        if version != VERSION {
            return Err(ResumeError::Version(version));
        }
        let ih: [u8; 20] = v
            .get("ih")
            .and_then(Value::as_bytes)
            .and_then(|b| b.try_into().ok())
            .ok_or(ResumeError::Corrupt("ih"))?;
        let s = |k: &'static str| -> Result<String, ResumeError> {
            v.get(k)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or(ResumeError::Corrupt(k))
        };
        let r = ResumeData {
            info_hash: InfoHash(ih),
            name: s("name")?,
            torrent: v
                .get("torrent")
                .and_then(Value::as_bytes)
                .map(<[u8]>::to_vec),
            magnet: v.get("magnet").and_then(Value::as_str).map(str::to_owned),
            save_dir: PathBuf::from(s("dir")?),
            have: v.get("have").and_then(Value::as_bytes).map(<[u8]>::to_vec),
            file_priorities: v
                .get("prio")
                .and_then(Value::as_bytes)
                .map(<[u8]>::to_vec)
                .unwrap_or_default(),
            sequential: int("seq")? != 0,
            paused: int("paused")? != 0,
            uploaded: int("up")?,
            downloaded: int("down")?,
            added_at: int("added")?,
            completed_at: v
                .get("done")
                .and_then(Value::as_int)
                .map(|i| i.max(0) as u64),
            seeding_secs: int("seedsec")?,
            down_limit: int("dl")?,
            up_limit: int("ul")?,
            trackers: v
                .get("tr")
                .and_then(Value::as_list)
                .map(|l| {
                    l.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            // Optional: records written before this field existed are on I2P.
            network: match v.get("net").and_then(Value::as_int) {
                Some(1) => crate::transport::Network::Clear,
                _ => crate::transport::Network::I2p,
            },
            // Optional: records written before this field existed lack it.
            awaiting_files: v
                .get("choose")
                .and_then(Value::as_int)
                .is_some_and(|i| i != 0),
        };
        if r.torrent.is_none() && r.magnet.is_none() {
            return Err(ResumeError::Corrupt("source"));
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let r = ResumeData {
            info_hash: InfoHash([7; 20]),
            name: "x".into(),
            torrent: Some(vec![1, 2, 3]),
            magnet: None,
            save_dir: PathBuf::from("/tmp/a b"),
            have: Some(vec![0xff, 0x80]),
            file_priorities: vec![0, 1, 2],
            sequential: true,
            paused: false,
            uploaded: 10,
            downloaded: 20,
            added_at: 30,
            completed_at: Some(40),
            seeding_secs: 50,
            down_limit: 60,
            up_limit: 70,
            trackers: vec!["http://a.i2p/a".into()],
            awaiting_files: true,
            network: crate::transport::Network::Clear,
        };
        let back = ResumeData::from_bytes(&r.to_bytes()).unwrap();
        assert_eq!(format!("{r:?}"), format!("{back:?}"));
        assert!(ResumeData::from_bytes(b"de").is_err());
        assert!(ResumeData::from_bytes(b"garbage").is_err());
    }
}
