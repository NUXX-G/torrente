//! UDP tracker announces over I2P datagrams (Proposal 160, approved 2025-06).
//!
//! Connect requests are repliable Datagram2 (protocol 19), announces are repliable
//! Datagram3 (protocol 20) and every response is a raw datagram (protocol 18) sent to the
//! request's source port. Peers come back as 32-byte destination hashes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::Instant;
use torrente_sam::{is_i2p_host, DatagramKind, DatagramSocket, Session};

use crate::tracker::{AnnounceRequest, AnnounceResponse, TrackerError};
use crate::transport::PeerAddr;

const PROTOCOL_ID: u64 = 0x41727101980;
const ACTION_CONNECT: u32 = 0;
const ACTION_ANNOUNCE: u32 = 1;
const ACTION_ERROR: u32 = 3;
/// Default I2CP port of a UDP tracker when the URL has none.
pub const DEFAULT_PORT: u16 = 6969;

pub fn encode_connect(txid: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(16);
    b.extend_from_slice(&PROTOCOL_ID.to_be_bytes());
    b.extend_from_slice(&ACTION_CONNECT.to_be_bytes());
    b.extend_from_slice(&txid.to_be_bytes());
    b
}

pub fn encode_announce(conn_id: u64, txid: u32, req: &AnnounceRequest, key: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(98);
    b.extend_from_slice(&conn_id.to_be_bytes());
    b.extend_from_slice(&ACTION_ANNOUNCE.to_be_bytes());
    b.extend_from_slice(&txid.to_be_bytes());
    b.extend_from_slice(&req.info_hash.0);
    b.extend_from_slice(&req.peer_id);
    b.extend_from_slice(&req.downloaded.to_be_bytes());
    b.extend_from_slice(&req.left.to_be_bytes());
    b.extend_from_slice(&req.uploaded.to_be_bytes());
    b.extend_from_slice(&req.event.udp_code().to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes()); // IP: default
    b.extend_from_slice(&key.to_be_bytes());
    b.extend_from_slice(&(req.num_want as i32).to_be_bytes());
    b.extend_from_slice(&req.port.to_be_bytes());
    b
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Parsed response: (action, transaction id, body after the 8-byte header).
pub fn parse_header(b: &[u8]) -> Option<(u32, u32, &[u8])> {
    Some((be32(b, 0)?, be32(b, 4)?, b.get(8..)?))
}

/// Connect response body: connection id and lifetime.
pub fn parse_connect(body: &[u8]) -> Option<(u64, Duration)> {
    let id = u64::from_be_bytes(body.get(0..8)?.try_into().ok()?);
    let lifetime = body
        .get(8..10)
        .map(|l| u16::from_be_bytes([l[0], l[1]]) as u64)
        .unwrap_or(60)
        .max(60);
    Some((id, Duration::from_secs(lifetime)))
}

pub fn parse_announce(body: &[u8]) -> Option<AnnounceResponse> {
    let interval = be32(body, 0)?;
    let leechers = be32(body, 4)?;
    let seeders = be32(body, 8)?;
    let mut peers = Vec::new();
    for h in body
        .get(12..)?
        .as_chunks::<32>()
        .0
        .iter()
        .take(crate::tracker::MAX_PEERS_PER_RESPONSE)
    {
        let hash: [u8; 32] = *h;
        if hash == [0u8; 32] {
            break; // end marker
        }
        peers.push(PeerAddr::Hash(hash));
    }
    Some(AnnounceResponse {
        interval: Duration::from_secs((interval as u64).clamp(60, 6 * 3600)),
        min_interval: None,
        seeders: Some(seeders),
        leechers: Some(leechers),
        peers,
        warning: None,
    })
}

struct Conn {
    id: u64,
    expires: Instant,
}

/// UDP tracker client bound to a PRIMARY SAM session.
pub struct UdpTracker {
    session: Session,
    d2: DatagramSocket,
    d3: DatagramSocket,
    pending: Arc<Mutex<HashMap<u32, oneshot::Sender<Vec<u8>>>>>,
    conns: Mutex<HashMap<String, Conn>>,
    dests: Mutex<HashMap<String, String>>,
    key: u32,
}

impl UdpTracker {
    /// Creates the three subsessions (Datagram2, Datagram3 and raw) on `port`.
    pub async fn new(session: Session, port: u16) -> Result<Arc<UdpTracker>, torrente_sam::Error> {
        let d2 = session.add_datagram(DatagramKind::Datagram2, port).await?;
        let d3 = session.add_datagram(DatagramKind::Datagram3, port).await?;
        let raw = session.add_datagram(DatagramKind::Raw, port).await?;
        let pending: Arc<Mutex<HashMap<u32, oneshot::Sender<Vec<u8>>>>> = Arc::default();
        let p = pending.clone();
        tokio::spawn(async move {
            while let Ok(d) = raw.recv().await {
                if let Some((_, txid, _)) = parse_header(&d.payload) {
                    if let Some(tx) = p.lock().expect("pending").remove(&txid) {
                        let _ = tx.send(d.payload);
                    }
                }
            }
        });
        Ok(Arc::new(UdpTracker {
            session,
            d2,
            d3,
            pending,
            conns: Mutex::default(),
            dests: Mutex::default(),
            key: rand::random(),
        }))
    }

    async fn resolve(&self, host: &str) -> Result<String, TrackerError> {
        if let Some(d) = self.dests.lock().expect("dests").get(host) {
            return Ok(d.clone());
        }
        let d = self
            .session
            .lookup(host)
            .await
            .map_err(|e| TrackerError::Failure(e.to_string()))?
            .to_b64();
        self.dests
            .lock()
            .expect("dests")
            .insert(host.to_owned(), d.clone());
        Ok(d)
    }

    /// Sends a request and waits for the reply, retransmitting from 15 s and doubling.
    async fn exchange(
        &self,
        sock: &DatagramSocket,
        dest: &str,
        port: u16,
        txid: u32,
        payload: &[u8],
    ) -> Result<Vec<u8>, TrackerError> {
        let mut wait = Duration::from_secs(15);
        for _ in 0..3 {
            let (tx, rx) = oneshot::channel();
            self.pending.lock().expect("pending").insert(txid, tx);
            sock.send_to(dest, port, payload)
                .await
                .map_err(|e| TrackerError::Failure(e.to_string()))?;
            match tokio::time::timeout(wait, rx).await {
                Ok(Ok(resp)) => return Ok(resp),
                _ => {
                    self.pending.lock().expect("pending").remove(&txid);
                    wait *= 2;
                }
            }
        }
        Err(TrackerError::Failure("UDP tracker timeout".into()))
    }

    pub async fn announce(
        &self,
        url: &str,
        req: &AnnounceRequest,
    ) -> Result<AnnounceResponse, TrackerError> {
        let u = url::Url::parse(url).map_err(|_| TrackerError::Unsupported)?;
        let host = u.host_str().ok_or(TrackerError::Unsupported)?.to_owned();
        if !is_i2p_host(&host) {
            return Err(TrackerError::NotI2p);
        }
        let port = u.port().unwrap_or(DEFAULT_PORT);
        let dest = self.resolve(&host).await?;
        let cached = {
            let conns = self.conns.lock().expect("conns");
            conns
                .get(&host)
                .filter(|c| c.expires > Instant::now())
                .map(|c| c.id)
        };
        let conn_id = match cached {
            Some(id) => id,
            None => {
                let txid: u32 = rand::random();
                let resp = self
                    .exchange(&self.d2, &dest, port, txid, &encode_connect(txid))
                    .await?;
                let (action, rtx, body) = parse_header(&resp).ok_or(TrackerError::Invalid)?;
                if rtx != txid || action != ACTION_CONNECT {
                    return Err(error_or_invalid(action, body));
                }
                let (id, life) = parse_connect(body).ok_or(TrackerError::Invalid)?;
                self.conns.lock().expect("conns").insert(
                    host.clone(),
                    Conn {
                        id,
                        expires: Instant::now() + life,
                    },
                );
                id
            }
        };
        let txid: u32 = rand::random();
        let resp = self
            .exchange(
                &self.d3,
                &dest,
                port,
                txid,
                &encode_announce(conn_id, txid, req, self.key),
            )
            .await?;
        let (action, rtx, body) = parse_header(&resp).ok_or(TrackerError::Invalid)?;
        if rtx != txid || action != ACTION_ANNOUNCE {
            self.conns.lock().expect("conns").remove(&host);
            return Err(error_or_invalid(action, body));
        }
        parse_announce(body).ok_or(TrackerError::Invalid)
    }
}

fn error_or_invalid(action: u32, body: &[u8]) -> TrackerError {
    if action == ACTION_ERROR {
        TrackerError::Failure(String::from_utf8_lossy(body).chars().take(200).collect())
    } else {
        TrackerError::Invalid
    }
}

/// Something that announces to `udp://` trackers (I2P datagrams or real UDP).
#[async_trait::async_trait]
pub trait UdpAnnounce: Send + Sync + 'static {
    async fn announce(
        &self,
        url: &str,
        req: &AnnounceRequest,
    ) -> Result<AnnounceResponse, TrackerError>;
}

#[async_trait::async_trait]
impl UdpAnnounce for UdpTracker {
    async fn announce(
        &self,
        url: &str,
        req: &AnnounceRequest,
    ) -> Result<AnnounceResponse, TrackerError> {
        UdpTracker::announce(self, url, req).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metainfo::InfoHash;
    use crate::tracker::Event;

    #[test]
    fn connect_layout() {
        let b = encode_connect(0xDEADBEEF);
        assert_eq!(b.len(), 16);
        assert_eq!(&b[..8], &0x41727101980u64.to_be_bytes());
        assert_eq!(&b[12..], &0xDEADBEEFu32.to_be_bytes());
    }

    #[test]
    fn announce_layout() {
        let req = AnnounceRequest {
            info_hash: InfoHash([1; 20]),
            peer_id: [2; 20],
            uploaded: 3,
            downloaded: 4,
            left: 5,
            event: Event::Started,
            num_want: 50,
            port: crate::tracker::I2P_FAKE_PORT,
            key: 0,
        };
        let b = encode_announce(7, 9, &req, 11);
        assert_eq!(b.len(), 98);
        assert_eq!(u64::from_be_bytes(b[0..8].try_into().unwrap()), 7);
        assert_eq!(&b[16..36], &[1; 20]);
        assert_eq!(u64::from_be_bytes(b[56..64].try_into().unwrap()), 4);
        assert_eq!(
            u32::from_be_bytes(b[80..84].try_into().unwrap()),
            2,
            "started = 2"
        );
        assert_eq!(i32::from_be_bytes(b[92..96].try_into().unwrap()), 50);
    }

    #[test]
    fn parses_responses() {
        let mut c = vec![0, 0, 0, 0, 0, 0, 0, 5];
        c.extend_from_slice(&42u64.to_be_bytes());
        c.extend_from_slice(&3600u16.to_be_bytes());
        let (a, tx, body) = parse_header(&c).unwrap();
        assert_eq!((a, tx), (0, 5));
        assert_eq!(parse_connect(body), Some((42, Duration::from_secs(3600))));
        // Lifetime absent → 60 s.
        assert_eq!(
            parse_connect(&42u64.to_be_bytes()).unwrap().1,
            Duration::from_secs(60)
        );

        let mut a = Vec::new();
        a.extend_from_slice(&1800u32.to_be_bytes());
        a.extend_from_slice(&4u32.to_be_bytes());
        a.extend_from_slice(&6u32.to_be_bytes());
        a.extend_from_slice(&[9u8; 32]);
        a.extend_from_slice(&[0u8; 32]); // terminator
        a.extend_from_slice(&[8u8; 32]); // ignored after terminator
        let r = parse_announce(&a).unwrap();
        assert_eq!(r.peers.len(), 1);
        assert_eq!(r.seeders, Some(6));
        assert_eq!(r.leechers, Some(4));
        assert!(parse_announce(&[0, 1]).is_none());
    }
}
