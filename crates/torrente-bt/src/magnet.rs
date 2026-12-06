//! Magnet links (BEP 9).

use data_encoding::BASE32;
use percent_encoding::percent_decode_str;

use crate::metainfo::InfoHash;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Magnet {
    pub info_hash: InfoHash,
    pub name: Option<String>,
    /// All `tr=` parameters, unfiltered (the engine keeps only I2P trackers).
    pub trackers: Vec<String>,
    /// `x.pe=` peer hints (only I2P destinations are used).
    pub peers: Vec<String>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MagnetError {
    #[error("not a magnet link")]
    NotMagnet,
    #[error("magnet link without a BitTorrent v1 info-hash (xt=urn:btih:)")]
    NoInfoHash,
    #[error("invalid info-hash in magnet link")]
    BadHash,
}

impl Magnet {
    pub fn parse(uri: &str) -> Result<Magnet, MagnetError> {
        let uri = uri.trim();
        let query = uri
            .strip_prefix("magnet:?")
            .or_else(|| uri.strip_prefix("MAGNET:?"))
            .ok_or(MagnetError::NotMagnet)?;
        if query.len() > 64 * 1024 {
            return Err(MagnetError::NotMagnet);
        }
        let mut info_hash = None;
        let mut name = None;
        let mut trackers = Vec::new();
        let mut peers = Vec::new();
        for pair in query.split('&') {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let v = percent_decode_str(&v.replace('+', " "))
                .decode_utf8_lossy()
                .into_owned();
            match k {
                "xt" => {
                    if let Some(h) = v
                        .strip_prefix("urn:btih:")
                        .or_else(|| v.strip_prefix("URN:BTIH:"))
                    {
                        info_hash = Some(parse_btih(h)?);
                    }
                }
                "dn" => name = Some(v.chars().take(512).collect()),
                k if k == "tr" || k.starts_with("tr.") => {
                    if trackers.len() < 64 && !trackers.contains(&v) {
                        trackers.push(v)
                    }
                }
                "x.pe" => {
                    if peers.len() < 64 {
                        peers.push(v)
                    }
                }
                _ => {}
            }
        }
        Ok(Magnet {
            info_hash: info_hash.ok_or(MagnetError::NoInfoHash)?,
            name,
            trackers,
            peers,
        })
    }

    /// Builds a magnet URI.
    pub fn to_uri(&self) -> String {
        use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
        let mut s = format!("magnet:?xt=urn:btih:{}", self.info_hash.to_hex());
        if let Some(n) = &self.name {
            s.push_str("&dn=");
            s.push_str(&utf8_percent_encode(n, NON_ALPHANUMERIC).to_string());
        }
        for t in &self.trackers {
            s.push_str("&tr=");
            s.push_str(&utf8_percent_encode(t, NON_ALPHANUMERIC).to_string());
        }
        s
    }
}

fn parse_btih(h: &str) -> Result<InfoHash, MagnetError> {
    match h.len() {
        40 => InfoHash::from_hex(h).ok_or(MagnetError::BadHash),
        32 => {
            let v = BASE32
                .decode(h.to_ascii_uppercase().as_bytes())
                .map_err(|_| MagnetError::BadHash)?;
            Ok(InfoHash(v.try_into().map_err(|_| MagnetError::BadHash)?))
        }
        _ => Err(MagnetError::BadHash),
    }
}

/// Random, generic peer ID: 20 alphanumeric characters with no client name or version.
pub fn random_peer_id() -> [u8; 20] {
    use rand::Rng;
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    let mut id = [0u8; 20];
    for b in &mut id {
        *b = CHARS[rng.random_range(0..CHARS.len())];
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_base32() {
        let m = Magnet::parse(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=My+File%20x&tr=http%3A%2F%2Ft.i2p%2Fa&tr=udp://x.com:80",
        )
        .unwrap();
        assert_eq!(
            m.info_hash.to_hex(),
            "0123456789abcdef0123456789abcdef01234567"
        );
        assert_eq!(m.name.as_deref(), Some("My File x"));
        assert_eq!(m.trackers, ["http://t.i2p/a", "udp://x.com:80"]);

        let b32 = BASE32.encode(&[0xAA; 20]);
        let m = Magnet::parse(&format!("magnet:?xt=urn:btih:{b32}")).unwrap();
        assert_eq!(m.info_hash.0, [0xAA; 20]);
    }

    #[test]
    fn roundtrip() {
        let m = Magnet {
            info_hash: InfoHash([7; 20]),
            name: Some("a b/ñ".into()),
            trackers: vec!["http://t.i2p/a?x=1&y=2".into()],
            peers: vec![],
        };
        assert_eq!(Magnet::parse(&m.to_uri()).unwrap(), m);
    }

    #[test]
    fn errors() {
        assert_eq!(Magnet::parse("http://x"), Err(MagnetError::NotMagnet));
        assert_eq!(Magnet::parse("magnet:?dn=x"), Err(MagnetError::NoInfoHash));
        assert_eq!(
            Magnet::parse("magnet:?xt=urn:btih:zz"),
            Err(MagnetError::BadHash)
        );
    }

    #[test]
    fn peer_id_is_generic() {
        let a = random_peer_id();
        let b = random_peer_id();
        assert_ne!(a, b);
        assert!(a.iter().all(u8::is_ascii_alphanumeric));
        assert_ne!(a[0], b'-', "no Azureus-style client prefix");
    }
}
