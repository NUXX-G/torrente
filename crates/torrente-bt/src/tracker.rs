//! Tracker announces over HTTP(S). On I2P the stream goes through SAM and peers are
//! destinations; on the normal network it is a TCP (optionally TLS) connection and peers are
//! IP addresses. UDP announces live in `udp_tracker` (I2P, Proposal 160) and `udp_clear`
//! (BEP 15).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use torrente_http::{urlencode_bytes, Limits as HttpLimits, Request};
use torrente_sam::{is_i2p_host, Destination};

use crate::bencode::{self, Limits, Value};
use crate::metainfo::InfoHash;
use crate::transport::{Network, PeerAddr, Transport};

/// Maximum tracker response size and peers accepted per response.
pub const MAX_TRACKER_RESPONSE: usize = 512 * 1024;
pub const MAX_PEERS_PER_RESPONSE: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum TrackerError {
    #[error("not an I2P tracker (ignored for privacy)")]
    NotI2p,
    #[error("I2P trackers are not used on the normal network")]
    NotClear,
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
    filter_trackers(urls, is_i2p_host)
}

/// Keeps only announce URLs on the normal network (http, https and udp; no `.i2p` or
/// `.onion` host).
pub fn clear_trackers<'a>(urls: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    filter_trackers(urls, |host| {
        let h = host.to_ascii_lowercase();
        !is_i2p_host(&h) && !h.ends_with(".onion") && !h.ends_with(".onion.")
    })
}

/// The trackers a torrent may use on `net`.
pub fn usable_trackers<'a>(net: Network, urls: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    match net {
        Network::I2p => i2p_trackers(urls),
        Network::Clear => clear_trackers(urls),
    }
}

fn filter_trackers<'a>(
    urls: impl IntoIterator<Item = &'a str>,
    keep: impl Fn(&str) -> bool,
) -> Vec<String> {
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
        if keep(host) && !out.iter().any(|x| x == u.trim()) {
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

/// Port announced on I2P, where it means nothing (peers are destinations).
pub const I2P_FAKE_PORT: u16 = 6881;

#[derive(Debug, Clone)]
pub struct AnnounceRequest {
    pub info_hash: InfoHash,
    pub peer_id: [u8; 20],
    pub uploaded: u64,
    pub downloaded: u64,
    pub left: u64,
    pub event: Event,
    pub num_want: u32,
    /// Our listening port (normal network), or [`I2P_FAKE_PORT`].
    pub port: u16,
    /// Random per-session `key`, so a tracker can recognise us across IP changes without
    /// learning anything else.
    pub key: u32,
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

/// Builds the announce URL. On I2P: `ip=<b64 dest>.i2p` and a fake port; on the normal
/// network (`announce_ip` empty) no `ip=` at all: the tracker sees the connection's address.
pub fn announce_url(base: &str, req: &AnnounceRequest, announce_ip: &str) -> String {
    let sep = if base.contains('?') { '&' } else { '?' };
    let mut url = format!(
        "{base}{sep}info_hash={}&peer_id={}&port={}&uploaded={}&downloaded={}&left={}&compact=1&numwant={}",
        urlencode_bytes(&req.info_hash.0),
        urlencode_bytes(&req.peer_id),
        req.port,
        req.uploaded,
        req.downloaded,
        req.left,
        req.num_want,
    );
    if announce_ip.is_empty() {
        url.push_str(&format!("&key={:08X}", req.key));
    } else {
        url.push_str("&ip=");
        url.push_str(&urlencode_bytes(announce_ip.as_bytes()));
    }
    if let Some(e) = req.event.as_str() {
        url.push_str("&event=");
        url.push_str(e);
    }
    url
}

/// Parses an announce response. On I2P, compact peers are 32-byte destination hashes and the
/// dictionary form carries base64 destinations; IP peers are dropped. On the normal network,
/// compact peers are 6-byte IPv4 (`peers`) and 18-byte IPv6 (`peers6`) entries and
/// destinations are dropped.
pub fn parse_announce_response(
    body: &[u8],
    net: Network,
) -> Result<AnnounceResponse, TrackerError> {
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
    let peers = match net {
        Network::I2p => i2p_peers(&v),
        Network::Clear => ip_peers(&v),
    };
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

fn i2p_peers(v: &Value) -> Vec<PeerAddr> {
    let mut peers = Vec::new();
    match v.get("peers") {
        Some(Value::Bytes(b)) => {
            // A length that is not a multiple of 32 is an IPv4 compact list (6 bytes per
            // peer) from a misconfigured tracker: ignore it entirely.
            if b.len() % 32 == 0 {
                for &hash in b.as_chunks::<32>().0.iter().take(MAX_PEERS_PER_RESPONSE) {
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
    peers
}

/// Compact IPv4 peers (6 bytes each).
pub fn compact_v4(b: &[u8]) -> Vec<SocketAddr> {
    b.as_chunks::<6>()
        .0
        .iter()
        .map(|c| {
            SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(c[0], c[1], c[2], c[3])),
                u16::from_be_bytes([c[4], c[5]]),
            )
        })
        .filter(|a| a.port() != 0)
        .collect()
}

/// Compact IPv6 peers (18 bytes each).
pub fn compact_v6(b: &[u8]) -> Vec<SocketAddr> {
    b.as_chunks::<18>()
        .0
        .iter()
        .map(|c| {
            let ip: [u8; 16] = c[..16].try_into().expect("16 bytes");
            SocketAddr::new(
                IpAddr::V6(Ipv6Addr::from(ip)),
                u16::from_be_bytes([c[16], c[17]]),
            )
        })
        .filter(|a| a.port() != 0)
        .collect()
}

/// Encodes IPv4 peers in compact form (IPv6 ones are skipped).
pub fn encode_compact_v4(peers: &[SocketAddr]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in peers {
        if let IpAddr::V4(ip) = crate::transport::canonical_ip(p.ip()) {
            out.extend_from_slice(&ip.octets());
            out.extend_from_slice(&p.port().to_be_bytes());
        }
    }
    out
}

/// Encodes IPv6 peers in compact form (IPv4 ones are skipped).
pub fn encode_compact_v6(peers: &[SocketAddr]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in peers {
        if let IpAddr::V6(ip) = crate::transport::canonical_ip(p.ip()) {
            out.extend_from_slice(&ip.octets());
            out.extend_from_slice(&p.port().to_be_bytes());
        }
    }
    out
}

fn ip_peers(v: &Value) -> Vec<PeerAddr> {
    let mut addrs: Vec<SocketAddr> = Vec::new();
    match v.get("peers") {
        Some(Value::Bytes(b)) if b.len() % 6 == 0 => addrs.extend(compact_v4(b)),
        Some(Value::List(list)) => {
            for p in list.iter().take(MAX_PEERS_PER_RESPONSE) {
                let ip = p
                    .get("ip")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<IpAddr>().ok());
                let port = p
                    .get("port")
                    .and_then(Value::as_int)
                    .and_then(|n| u16::try_from(n).ok())
                    .filter(|&n| n != 0);
                if let (Some(ip), Some(port)) = (ip, port) {
                    addrs.push(SocketAddr::new(ip, port));
                }
            }
        }
        _ => {}
    }
    if let Some(b) = v.get("peers6").and_then(Value::as_bytes) {
        if b.len() % 18 == 0 {
            addrs.extend(compact_v6(b));
        }
    }
    addrs
        .into_iter()
        .take(MAX_PEERS_PER_RESPONSE)
        .map(PeerAddr::Ip)
        .collect()
}

/// Announces to an HTTP(S) tracker over the transport's network.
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
    let limits = HttpLimits {
        max_body: MAX_TRACKER_RESPONSE,
        timeout,
        ..HttpLimits::default()
    };
    let net = transport.network();
    let resp = match net {
        Network::I2p => {
            if !is_i2p_host(host) {
                return Err(TrackerError::NotI2p);
            }
            // I2P streams are end-to-end encrypted; https over I2P is not used by
            // trackers, so an https URL is contacted as plain HTTP inside the I2P stream.
            let full =
                announce_url(url, req, &transport.announce_ip()).replacen("https://", "http://", 1);
            let stream = transport.connect_host(host).await?;
            torrente_http::send(stream, &Request::get(full), limits).await?
        }
        Network::Clear => {
            if is_i2p_host(host) {
                return Err(TrackerError::NotClear);
            }
            let tls = parsed.scheme() == "https";
            let port = parsed.port().unwrap_or(if tls { 443 } else { 80 });
            let host = host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned();
            let full = announce_url(url, req, "");
            let send = async {
                let mut stream = transport.connect_tcp(&host, port).await?;
                if tls {
                    stream = crate::tls::connect(&host, stream).await?;
                }
                Ok::<_, TrackerError>(
                    torrente_http::send(stream, &Request::get(full), limits).await?,
                )
            };
            tokio::time::timeout(timeout, send)
                .await
                .map_err(|_| TrackerError::Failure("timeout".into()))??
        }
    };
    if !resp.is_success() {
        return Err(TrackerError::Failure(format!("HTTP {}", resp.status)));
    }
    parse_announce_response(&resp.body, net)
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
            port: I2P_FAKE_PORT,
            key: 0x1234,
        };
        let u = announce_url("http://t.i2p/a?passkey=x", &req, "AAA~-=.i2p");
        assert!(u.starts_with("http://t.i2p/a?passkey=x&info_hash=%AB%AB"));
        assert!(u.contains("&port=6881&"));
        assert!(u.contains("&compact=1&"));
        assert!(u.contains("&ip=AAA~-%3D.i2p"));
        assert!(!u.contains("&key="), "no key on I2P");
        assert!(u.ends_with("&event=started"));

        // Normal network: real port, key, never an ip= parameter.
        let req = AnnounceRequest { port: 41234, ..req };
        let u = announce_url("https://t.example/announce", &req, "");
        assert!(u.contains("&port=41234&"));
        assert!(u.contains("&key=00001234"));
        assert!(!u.contains("ip="));
    }

    #[test]
    fn filters_trackers_per_network() {
        let urls = [
            "udp://tracker.example.org:1337/announce",
            "https://tracker.example.net/announce",
            "http://tracker2.postman.i2p/announce.php",
            "http://abc.onion/announce",
            "wss://tracker.example.com",
        ];
        assert_eq!(
            usable_trackers(Network::Clear, urls),
            [
                "udp://tracker.example.org:1337/announce",
                "https://tracker.example.net/announce"
            ]
        );
        assert_eq!(
            usable_trackers(Network::I2p, urls),
            ["http://tracker2.postman.i2p/announce.php"]
        );
    }

    #[test]
    fn parses_ip_peers_on_the_normal_network() {
        let mut v4 = vec![1, 2, 3, 4, 0x1A, 0xE1];
        v4.extend_from_slice(&[5, 6, 7, 8, 0, 0]); // port 0: dropped
        let mut v6 = vec![0x20, 0x01, 0x0d, 0xb9];
        v6.extend_from_slice(&[0; 12]);
        v6.extend_from_slice(&[0x1A, 0xE2]);
        let body = Value::dict([
            ("interval", Value::Int(900)),
            ("peers", Value::Bytes(v4)),
            ("peers6", Value::Bytes(v6)),
        ])
        .encode();
        let r = parse_announce_response(&body, Network::Clear).unwrap();
        let got: Vec<String> = r.peers.iter().map(|p| p.dial_string()).collect();
        assert_eq!(got, ["1.2.3.4:6881", "[2001:db9::]:6882"]);

        // I2P hashes are meaningless here; IP peers are meaningless on I2P.
        let body = Value::dict([("peers", Value::Bytes(vec![7u8; 32]))]).encode();
        assert!(parse_announce_response(&body, Network::Clear)
            .unwrap()
            .peers
            .is_empty());
        let body = Value::dict([(
            "peers",
            Value::List(vec![Value::dict([
                ("ip", Value::bytes("9.9.9.9")),
                ("port", Value::Int(51413)),
            ])]),
        )])
        .encode();
        let r = parse_announce_response(&body, Network::Clear).unwrap();
        assert_eq!(r.peers[0].dial_string(), "9.9.9.9:51413");
        assert!(parse_announce_response(&body, Network::I2p)
            .unwrap()
            .peers
            .is_empty());
    }

    #[test]
    fn compact_roundtrip() {
        let peers: Vec<SocketAddr> =
            vec!["1.2.3.4:5".parse().unwrap(), "[2a00::1]:6".parse().unwrap()];
        assert_eq!(compact_v4(&encode_compact_v4(&peers)), [peers[0]]);
        assert_eq!(compact_v6(&encode_compact_v6(&peers)), [peers[1]]);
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
        let r = parse_announce_response(&body, Network::I2p).unwrap();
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
        let r = parse_announce_response(&body, Network::I2p).unwrap();
        assert_eq!(r.peers.len(), 1, "IP peers must be rejected");
        assert_eq!(r.peers[0].hash(), d.hash());
    }

    #[test]
    fn rejects_ipv4_compact_and_reports_failures() {
        let body = Value::dict([("peers", Value::Bytes(vec![10, 0, 0, 1, 0x1A, 0xE1]))]).encode();
        assert!(parse_announce_response(&body, Network::I2p)
            .unwrap()
            .peers
            .is_empty());
        let body = Value::dict([("failure reason", Value::bytes("unregistered"))]).encode();
        assert!(matches!(
            parse_announce_response(&body, Network::I2p),
            Err(TrackerError::Failure(m)) if m == "unregistered"
        ));
        assert!(parse_announce_response(b"garbage", Network::I2p).is_err());
    }
}
