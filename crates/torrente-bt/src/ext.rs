//! Extension protocol (BEP 10) messages: handshake, ut_metadata (BEP 9), i2p_pex and i2p_dht
//! (I2P), ut_pex (BEP 11, normal network).

use crate::bencode::{self, Limits, Value};
use std::net::SocketAddr;

use crate::transport::{Network, PeerAddr};

/// Our local extension ids.
pub const UT_METADATA: u8 = 1;
/// Peer exchange: `i2p_pex` on I2P, `ut_pex` on the normal network (never both).
pub const I2P_PEX: u8 = 2;
pub const UT_PEX: u8 = 2;
pub const I2P_DHT: u8 = 3;

/// ut_metadata piece size.
pub const METADATA_PIECE: usize = 16 * 1024;
/// Largest info dictionary we fetch from peers.
pub const MAX_METADATA: usize = 8 * 1024 * 1024;

fn ext_limits() -> Limits {
    Limits {
        max_depth: 8,
        max_items: 4096,
        max_string: 64 * 1024,
    }
}

/// Parsed remote extension handshake.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtHandshake {
    pub ut_metadata: Option<u8>,
    pub i2p_pex: Option<u8>,
    pub ut_pex: Option<u8>,
    pub i2p_dht: Option<u8>,
    pub metadata_size: Option<usize>,
    pub reqq: Option<u32>,
}

/// Builds our handshake. Deliberately without `v` (client name/version), `p` (port)
/// or `yourip`: nothing that identifies the client or the network.
/// On the normal network only standard extensions are offered, so nothing there hints that
/// the client also uses I2P.
pub fn build_handshake(
    metadata_size: Option<usize>,
    pex: bool,
    dht: bool,
    net: Network,
) -> Vec<u8> {
    let mut m = vec![("ut_metadata", Value::Int(UT_METADATA as i64))];
    match net {
        Network::I2p => {
            if pex {
                m.push(("i2p_pex", Value::Int(I2P_PEX as i64)));
            }
            if dht {
                m.push(("i2p_dht", Value::Int(I2P_DHT as i64)));
            }
        }
        Network::Clear => {
            if pex {
                m.push(("ut_pex", Value::Int(UT_PEX as i64)));
            }
        }
    }
    let mut d = vec![("m", Value::dict(m)), ("reqq", Value::Int(250))];
    if let Some(sz) = metadata_size {
        d.push(("metadata_size", Value::Int(sz as i64)));
    }
    Value::dict(d).encode()
}

pub fn parse_handshake(payload: &[u8]) -> Option<ExtHandshake> {
    let v = bencode::decode_with(payload, ext_limits()).ok()?;
    let m = v.get("m")?;
    let id = |k: &str| {
        m.get(k)
            .and_then(Value::as_int)
            .and_then(|i| u8::try_from(i).ok())
            .filter(|&i| i != 0)
    };
    Some(ExtHandshake {
        ut_metadata: id("ut_metadata"),
        i2p_pex: id("i2p_pex"),
        ut_pex: id("ut_pex"),
        i2p_dht: id("i2p_dht"),
        metadata_size: v
            .get("metadata_size")
            .and_then(Value::as_int)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0 && n <= MAX_METADATA),
        reqq: v
            .get("reqq")
            .and_then(Value::as_int)
            .and_then(|n| u32::try_from(n).ok()),
    })
}

/// ut_metadata message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataMsg {
    Request(u32),
    Data {
        piece: u32,
        total_size: usize,
        data: Vec<u8>,
    },
    Reject(u32),
}

impl MetadataMsg {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            MetadataMsg::Request(p) => Value::dict([
                ("msg_type", Value::Int(0)),
                ("piece", Value::Int(*p as i64)),
            ])
            .encode(),
            MetadataMsg::Reject(p) => Value::dict([
                ("msg_type", Value::Int(2)),
                ("piece", Value::Int(*p as i64)),
            ])
            .encode(),
            MetadataMsg::Data {
                piece,
                total_size,
                data,
            } => {
                let mut out = Value::dict([
                    ("msg_type", Value::Int(1)),
                    ("piece", Value::Int(*piece as i64)),
                    ("total_size", Value::Int(*total_size as i64)),
                ])
                .encode();
                out.extend_from_slice(data);
                out
            }
        }
    }

    pub fn decode(payload: &[u8]) -> Option<MetadataMsg> {
        let (v, used) = bencode::decode_prefix(payload, ext_limits()).ok()?;
        let piece = u32::try_from(v.get("piece")?.as_int()?).ok()?;
        match v.get("msg_type")?.as_int()? {
            0 => Some(MetadataMsg::Request(piece)),
            1 => {
                let total = usize::try_from(v.get("total_size")?.as_int()?).ok()?;
                let data = payload[used..].to_vec();
                if total > MAX_METADATA || data.len() > METADATA_PIECE {
                    return None;
                }
                Some(MetadataMsg::Data {
                    piece,
                    total_size: total,
                    data,
                })
            }
            2 => Some(MetadataMsg::Reject(piece)),
            _ => None,
        }
    }
}

/// i2p_pex message: added/dropped peers as 32-byte destination hashes.
pub fn encode_pex(added: &[[u8; 32]], dropped: &[[u8; 32]]) -> Vec<u8> {
    let cat = |v: &[[u8; 32]]| v.iter().flatten().copied().collect::<Vec<u8>>();
    Value::dict([
        ("added", Value::Bytes(cat(added))),
        ("dropped", Value::Bytes(cat(dropped))),
    ])
    .encode()
}

/// Max peers accepted from one PEX message (BEP 11 suggests 50).
pub const MAX_PEX_PEERS: usize = 50;

pub fn decode_pex(payload: &[u8]) -> Option<(Vec<PeerAddr>, Vec<[u8; 32]>)> {
    let v = bencode::decode_with(payload, ext_limits()).ok()?;
    let hashes = |k: &str| -> Vec<[u8; 32]> {
        match v.get(k).and_then(Value::as_bytes) {
            Some(b) if b.len() % 32 == 0 => b
                .as_chunks::<32>()
                .0
                .iter()
                .take(MAX_PEX_PEERS)
                .copied()
                .filter(|h| *h != [0u8; 32])
                .collect(),
            _ => Vec::new(),
        }
    };
    let added = hashes("added").into_iter().map(PeerAddr::Hash).collect();
    Some((added, hashes("dropped")))
}

/// ut_pex message (BEP 11): added / dropped IPv4 and IPv6 peers in compact form.
pub fn encode_ut_pex(added: &[SocketAddr], dropped: &[SocketAddr]) -> Vec<u8> {
    use crate::tracker::{encode_compact_v4, encode_compact_v6};
    let added4 = encode_compact_v4(added);
    let n4 = added4.len() / 6;
    let added6 = encode_compact_v6(added);
    let n6 = added6.len() / 18;
    Value::dict([
        ("added", Value::Bytes(added4)),
        ("added.f", Value::Bytes(vec![0; n4])),
        ("added6", Value::Bytes(added6)),
        ("added6.f", Value::Bytes(vec![0; n6])),
        ("dropped", Value::Bytes(encode_compact_v4(dropped))),
        ("dropped6", Value::Bytes(encode_compact_v6(dropped))),
    ])
    .encode()
}

/// Decodes a ut_pex message: (added peers, dropped addresses).
pub fn decode_ut_pex(payload: &[u8]) -> Option<(Vec<PeerAddr>, Vec<SocketAddr>)> {
    use crate::tracker::{compact_v4, compact_v6};
    let v = bencode::decode_with(payload, ext_limits()).ok()?;
    let get = |k: &str, unit: usize, f: fn(&[u8]) -> Vec<SocketAddr>| -> Vec<SocketAddr> {
        match v.get(k).and_then(Value::as_bytes) {
            Some(b) if b.len() % unit == 0 => f(b),
            _ => Vec::new(),
        }
    };
    let mut added = get("added", 6, compact_v4);
    added.extend(get("added6", 18, compact_v6));
    added.truncate(MAX_PEX_PEERS);
    let mut dropped = get("dropped", 6, compact_v4);
    dropped.extend(get("dropped6", 18, compact_v6));
    dropped.truncate(MAX_PEX_PEERS);
    Some((added.into_iter().map(PeerAddr::Ip).collect(), dropped))
}

/// i2p_dht message: our DHT query port (`rport` = port + 1).
pub fn encode_dht_ports(port: u16) -> Vec<u8> {
    Value::dict([
        ("port", Value::Int(port as i64)),
        ("rport", Value::Int(port as i64 + 1)),
    ])
    .encode()
}

pub fn decode_dht_ports(payload: &[u8]) -> Option<(u16, u16)> {
    let v = bencode::decode_with(payload, ext_limits()).ok()?;
    let port = u16::try_from(v.get("port")?.as_int()?).ok()?;
    let rport = u16::try_from(v.get("rport")?.as_int()?).ok()?;
    (rport == port.wrapping_add(1)).then_some((port, rport))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_roundtrip_has_no_fingerprint() {
        let h = build_handshake(Some(1234), true, true, Network::I2p);
        let text = String::from_utf8_lossy(&h);
        assert!(!text.contains("1:v"), "no client version");
        assert!(!text.contains("1:p"), "no port");
        assert!(!text.contains("yourip"));
        let p = parse_handshake(&h).unwrap();
        assert_eq!(p.ut_metadata, Some(UT_METADATA));
        assert_eq!(p.i2p_pex, Some(I2P_PEX));
        assert_eq!(p.metadata_size, Some(1234));
    }

    #[test]
    fn metadata_messages() {
        for m in [
            MetadataMsg::Request(3),
            MetadataMsg::Reject(1),
            MetadataMsg::Data {
                piece: 0,
                total_size: 5,
                data: b"hello".to_vec(),
            },
        ] {
            assert_eq!(MetadataMsg::decode(&m.encode()), Some(m));
        }
        assert!(MetadataMsg::decode(b"garbage").is_none());
    }

    #[test]
    fn pex_roundtrip_and_limits() {
        let added = vec![[1u8; 32], [2u8; 32]];
        let (a, d) = decode_pex(&encode_pex(&added, &[[3u8; 32]])).unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(d, vec![[3u8; 32]]);
        let many: Vec<[u8; 32]> = (0..200u8).map(|i| [i.max(1); 32]).collect();
        let (a, _) = decode_pex(&encode_pex(&many, &[])).unwrap();
        assert_eq!(a.len(), MAX_PEX_PEERS);
    }

    #[test]
    fn clear_handshake_has_only_standard_extensions() {
        let h = build_handshake(None, true, true, Network::Clear);
        let text = String::from_utf8_lossy(&h);
        assert!(!text.contains("i2p"), "nothing hints at I2P");
        let p = parse_handshake(&h).unwrap();
        assert_eq!(p.ut_pex, Some(UT_PEX));
        assert_eq!(p.i2p_pex, None);
        assert_eq!(p.i2p_dht, None);
    }

    #[test]
    fn ut_pex_roundtrip() {
        let added: Vec<SocketAddr> = vec![
            "1.2.3.4:6881".parse().unwrap(),
            "[2a00::5]:51413".parse().unwrap(),
        ];
        let dropped: Vec<SocketAddr> = vec!["9.8.7.6:1".parse().unwrap()];
        let (a, d) = decode_ut_pex(&encode_ut_pex(&added, &dropped)).unwrap();
        let a: Vec<String> = a.iter().map(|p| p.dial_string()).collect();
        assert_eq!(a, ["1.2.3.4:6881", "[2a00::5]:51413"]);
        assert_eq!(d, dropped);
        let many: Vec<SocketAddr> = (1..=200u16)
            .map(|i| SocketAddr::from(([1, 1, 1, 1], i)))
            .collect();
        let (a, _) = decode_ut_pex(&encode_ut_pex(&many, &[])).unwrap();
        assert_eq!(a.len(), MAX_PEX_PEERS);
    }

    #[test]
    fn dht_ports() {
        assert_eq!(
            decode_dht_ports(&encode_dht_ports(6881)),
            Some((6881, 6882))
        );
        let bad = Value::dict([("port", Value::Int(1)), ("rport", Value::Int(5))]).encode();
        assert_eq!(decode_dht_ports(&bad), None);
    }
}
