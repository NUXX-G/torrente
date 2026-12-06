//! Tracker announces over I2P (HTTP). UDP announces (Proposal 160) live in `udp_tracker`.

use std::sync::Arc;
use std::time::Duration;

use torrente_http::{urlencode_bytes, Limits as HttpLimits, Request};
use torrente_sam::{is_i2p_host, Destination};

use crate::bencode::{self, Limits, Value};
use crate::metainfo::InfoHash;
use crate::transport::{PeerAddr, Transport};

/// Maximum tracker response size and peers accepted per response.
pub const MAX_TRACKER_RESPONSE: usize = 512 * 1024;
pub const MAX_PEERS_PER_RESPONSE: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum TrackerError {
    #[error("not an I2P tracker (ignored for privacy)")]
    NotI2p,
    #[error("unsupported tracker URL")]
    Unsupported,
    #[error("network error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] torrente_http::Error),
    #[error("tracker error: {0}")]
    Failure(String),
    #[error("invalid tracker response")]
    Invalid,
}

/// Keeps only announce URLs whose host is an I2P address (http, https and udp).
/// Everything else would expose the user's IP and is silently ignored.
pub fn i2p_trackers<'a>(urls: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for u in urls {
        let Ok(parsed) = url::Url::parse(u.trim()) else {
            continue;
        };
        if !matches!(parsed.scheme(), "http" | "https" | "udp") {
            continue;
        }
        let Some(host) = parsed.host_str() else {
            continue;
        };
        if is_i2p_host(host) && !out.iter().any(|x| x == u.trim()) {
            out.push(u.trim().to_owned());
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    None,
    Started,
    Completed,
    Stopped,
}

impl Event {
    fn as_str(self) -> Option<&'static str> {
        match self {
            Event::None => None,
            Event::Started => Some("started"),
            Event::Completed => Some("completed"),
            Event::Stopped => Some("stopped"),
        }
    }
    pub fn udp_code(self) -> i32 {
        match self {
            Event::None => 0,
            Event::Completed => 1,
            Event::Started => 2,
            Event::Stopped => 3,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AnnounceRequest {
    pub info_hash: InfoHash,
    pub peer_id: [u8; 20],
    pub uploaded: u64,
    pub downloaded: u64,
    pub left: u64,
    pub event: Event,
    pub num_want: u32,
}

#[derive(Debug, Clone)]
pub struct AnnounceResponse {
    pub interval: Duration,
    pub min_interval: Option<Duration>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub peers: Vec<PeerAddr>,
    pub warning: Option<String>,
}

/// Builds the announce URL (BitTorrent over I2P: `ip=<b64 dest>.i2p`, fake `port=6881`,
/// `compact=1`).
pub fn announce_url(base: &str, req: &AnnounceRequest, announce_ip: &str) -> String {
    let sep = if base.contains('?') { '&' } else { '?' };
    let mut url = format!(
        "{base}{sep}info_hash={}&peer_id={}&port=6881&uploaded={}&downloaded={}&left={}&compact=1&numwant={}&ip={}",
        urlencode_bytes(&req.info_hash.0),
        urlencode_bytes(&req.peer_id),
        req.uploaded,
        req.downloaded,
        req.left,
        req.num_want,
        urlencode_bytes(announce_ip.as_bytes()),
    );
    if let Some(e) = req.event.as_str() {
        url.push_str("&event=");
        url.push_str(e);
    }
    url
}

/// Parses an announce response. Compact peers are 32-byte destination hashes; the
/// deprecated dictionary form carries base64 destinations. IPv4/IPv6 peers are dropped.
pub fn parse_announce_response(body: &[u8]) -> Result<AnnounceResponse, TrackerError> {
    let limits = Limits {
        max_depth: 8,
        max_items: 10_000,
        max_string: MAX_TRACKER_RESPONSE,
    };
    let v = bencode::decode_with(body, limits).map_err(|_| TrackerError::Invalid)?;
    v.as_dict().ok_or(TrackerError::Invalid)?;
    if let Some(reason) = v.get("failure reason").and_then(Value::as_bytes) {
        let msg: String = String::from_utf8_lossy(reason).chars().take(200).collect();
        return Err(TrackerError::Failure(msg));
    }
    let secs = |k: &str| {
        v.get(k)
            .and_then(Value::as_int)
            .filter(|&n| n > 0)
            .map(|n| Duration::from_secs((n as u64).clamp(60, 6 * 3600)))
    };
    let interval = secs("interval").unwrap_or(Duration::from_secs(30 * 60));
    let mut peers = Vec::new();
    match v.get("peers") {
        Some(Value::Bytes(b)) => {
            // A length that is not a multiple of 32 is an IPv4 compact list (6 bytes per
            // peer) from a misconfigured tracker: ignore it entirely.
            if b.len() % 32 == 0 {
                for h in b.chunks_exact(32).take(MAX_PEERS_PER_RESPONSE) {
                    let hash: [u8; 32] = h.try_into().expect("32 bytes");
                    if hash != [0u8; 32] {
                        peers.push(PeerAddr::Hash(hash));
                    }
                }
            }
        }
        Some(Value::List(list)) => {
            for p in list.iter().take(MAX_PEERS_PER_RESPONSE) {
                if let Some(ip) = p.get("ip").and_then(Value::as_str) {
                    // Only full I2P destinations are accepted; IP addresses are rejected.
                    if let Ok(d) = Destination::from_b64(ip) {
                        peers.push(PeerAddr::Dest(Arc::new(d)));
                    }
                }
            }
        }
        _ => {}
    }
    let count = |k: &str| {
        v.get(k)
            .and_then(Value::as_int)
            .and_then(|n| u32::try_from(n).ok())
    };
    Ok(AnnounceResponse {
        interval,
        min_interval: secs("min interval"),
        seeders: count("complete"),
        leechers: count("incomplete"),
        peers,
        warning: v
            .get("warning message")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(200).collect()),
    })
}

/// Announces to an HTTP(S) tracker over an I2P stream.
pub async fn http_announce(
    transport: &dyn Transport,
    url: &str,
    req: &AnnounceRequest,
    timeout: Duration,
) -> Result<AnnounceResponse, TrackerError> {
    let parsed = url::Url::parse(url).map_err(|_| TrackerError::Unsupported)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(TrackerError::Unsupported);
    }
    let host = parsed.host_str().ok_or(TrackerError::Unsupported)?;
    if !is_i2p_host(host) {
        return Err(TrackerError::NotI2p);
    }
    // I2P streams are end-to-end encrypted; https over I2P is not used by trackers, so an
    // https URL is contacted as plain HTTP inside the I2P stream.
    let full = announce_url(url, req, &transport.announce_ip()).replacen("https://", "http://", 1);
    let stream = transport.connect_host(host).await?;
    let limits = HttpLimits {
        max_body: MAX_TRACKER_RESPONSE,
        timeout,
        ..HttpLimits::default()
    };
    let resp = torrente_http::send(stream, &Request::get(full), limits).await?;
    if !resp.is_success() {
        return Err(TrackerError::Failure(format!("HTTP {}", resp.status)));
    }
    parse_announce_response(&resp.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::memory::fake_destination;

    #[test]
    fn filters_internet_trackers() {
        let urls = [
            "udp://tracker.publicbt.com:80/announce",
            "http://125.227.35.196:6969/announce",
            "http://[2001:db8::1]:6969/announce",
            "http://tracker2.postman.i2p/announce.php",
            "udp://opentracker.dg2.i2p:6969/",
            "http://w7tpbzncbcocrqtwwm3nezhnnsw4ozadvi2hmvzdhrqzfxfum7wa.b32.i2p/a",
            "http://evil.i2p.example.com/announce",
            "wss://tracker.i2p/announce",
            "http://tracker2.postman.i2p/announce.php",
        ];
        assert_eq!(
            i2p_trackers(urls),
            [
                "http://tracker2.postman.i2p/announce.php",
                "udp://opentracker.dg2.i2p:6969/",
                "http://w7tpbzncbcocrqtwwm3nezhnnsw4ozadvi2hmvzdhrqzfxfum7wa.b32.i2p/a"
            ]
        );
    }

    #[test]
    fn url_has_i2p_parameters() {
        let req = AnnounceRequest {
            info_hash: InfoHash([0xAB; 20]),
            peer_id: *b"ABCDEFGHIJKLMNOPQRST",
            uploaded: 1,
            downloaded: 2,
            left: 3,
            event: Event::Started,
            num_want: 50,
        };
        let u = announce_url("http://t.i2p/a?passkey=x", &req, "AAA~-=.i2p");
        assert!(u.starts_with("http://t.i2p/a?passkey=x&info_hash=%AB%AB"));
        assert!(u.contains("&port=6881&"));
        assert!(u.contains("&compact=1&"));
        assert!(u.contains("&ip=AAA~-%3D.i2p"));
        assert!(u.ends_with("&event=started"));
    }

    #[test]
    fn parses_compact_and_dict_peers() {
        let mut peers = vec![1u8; 32];
        peers.extend_from_slice(&[2u8; 32]);
        peers.extend_from_slice(&[0u8; 32]); // terminator-like zero hash is skipped
        let body = Value::dict([
            ("interval", Value::Int(1800)),
            ("complete", Value::Int(3)),
            ("incomplete", Value::Int(4)),
            ("peers", Value::Bytes(peers)),
        ])
        .encode();
        let r = parse_announce_response(&body).unwrap();
        assert_eq!(r.peers.len(), 2);
        assert_eq!(r.seeders, Some(3));
        assert_eq!(r.interval, Duration::from_secs(1800));

        let d = fake_destination(9);
        let body = Value::dict([(
            "peers",
            Value::List(vec![
                Value::dict([("ip", Value::bytes(format!("{}.i2p", d.to_b64())))]),
                Value::dict([("ip", Value::bytes("10.0.0.1")), ("port", Value::Int(1))]),
                Value::dict([("ip", Value::bytes("2001:db8::1"))]),
            ]),
        )])
        .encode();
        let r = parse_announce_response(&body).unwrap();
        assert_eq!(r.peers.len(), 1, "IP peers must be rejected");
        assert_eq!(r.peers[0].hash(), d.hash());
    }

    #[test]
    fn rejects_ipv4_compact_and_reports_failures() {
        let body = Value::dict([("peers", Value::Bytes(vec![10, 0, 0, 1, 0x1A, 0xE1]))]).encode();
        assert!(parse_announce_response(&body).unwrap().peers.is_empty());
        let body = Value::dict([("failure reason", Value::bytes("unregistered"))]).encode();
        assert!(matches!(
            parse_announce_response(&body),
            Err(TrackerError::Failure(m)) if m == "unregistered"
        ));
        assert!(parse_announce_response(b"garbage").is_err());
    }
}
