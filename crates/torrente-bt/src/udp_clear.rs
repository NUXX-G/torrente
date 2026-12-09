//! UDP tracker announces on the normal network (BEP 15). Only used on the direct route: UDP
//! cannot go through a SOCKS5 proxy or Tor without leaving it.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::clear::{is_local_name, is_public_ip};
use crate::tracker::{
    compact_v4, compact_v6, AnnounceRequest, AnnounceResponse, TrackerError, MAX_PEERS_PER_RESPONSE,
};
use crate::transport::PeerAddr;
use crate::udp_tracker::{encode_announce, encode_connect, parse_connect, parse_header};

const ACTION_CONNECT: u32 = 0;
const ACTION_ANNOUNCE: u32 = 1;
const ACTION_ERROR: u32 = 3;

type Pending = Arc<Mutex<HashMap<u32, oneshot::Sender<Vec<u8>>>>>;

struct Conn {
    id: u64,
    expires: Instant,
}

/// BEP 15 client over one UDP socket per address family.
pub struct ClearUdpTracker {
    v4: Option<Arc<UdpSocket>>,
    v6: Option<Arc<UdpSocket>>,
    pending: Pending,
    conns: Mutex<HashMap<SocketAddr, Conn>>,
    allow_local: bool,
    online: watch::Receiver<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for ClearUdpTracker {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl ClearUdpTracker {
    /// Binds the sockets (to `bind` when given). `online` is the route's kill switch.
    pub async fn new(
        bind: Option<IpAddr>,
        allow_local: bool,
        online: watch::Receiver<bool>,
    ) -> io::Result<Arc<ClearUdpTracker>> {
        let (v4, v6) = match bind {
            Some(ip @ IpAddr::V4(_)) => (Some(UdpSocket::bind((ip, 0)).await?), None),
            Some(ip @ IpAddr::V6(_)) => (None, Some(UdpSocket::bind((ip, 0)).await?)),
            None => (
                UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok(),
                UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).await.ok(),
            ),
        };
        if v4.is_none() && v6.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "no UDP socket",
            ));
        }
        let pending: Pending = Arc::default();
        let v4 = v4.map(Arc::new);
        let v6 = v6.map(Arc::new);
        let mut tasks = Vec::new();
        for s in v4.iter().chain(v6.iter()) {
            tasks.push(spawn_reader(s.clone(), pending.clone()));
        }
        Ok(Arc::new(ClearUdpTracker {
            v4,
            v6,
            pending,
            conns: Mutex::default(),
            allow_local,
            online,
            tasks,
        }))
    }

    async fn resolve(&self, host: &str, port: u16) -> Result<SocketAddr, TrackerError> {
        // No lookup while the kill switch holds: even a DNS query would leave outside the
        // chosen route.
        if !*self.online.borrow() {
            return Err(TrackerError::Io(io::Error::new(
                io::ErrorKind::NotConnected,
                "normal network route down (kill switch)",
            )));
        }
        let literal = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .ok();
        if literal.is_none() && !self.allow_local && is_local_name(host) {
            return Err(TrackerError::Failure("local host names are refused".into()));
        }
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
            .await?
            .filter(|a| self.allow_local || is_public_ip(a.ip()))
            .collect();
        let pick = addrs
            .iter()
            .find(|a| a.is_ipv4() && self.v4.is_some())
            .or_else(|| addrs.iter().find(|a| a.is_ipv6() && self.v6.is_some()))
            .copied();
        pick.ok_or_else(|| TrackerError::Failure("no usable address for the tracker".into()))
    }

    async fn exchange(
        &self,
        to: SocketAddr,
        txid: u32,
        msg: &[u8],
    ) -> Result<Vec<u8>, TrackerError> {
        let sock = if to.is_ipv4() { &self.v4 } else { &self.v6 };
        let sock = sock.as_ref().ok_or(TrackerError::Unsupported)?;
        let mut wait = Duration::from_secs(5);
        for _ in 0..2 {
            if !*self.online.borrow() {
                return Err(TrackerError::Failure("route down (kill switch)".into()));
            }
            let (tx, rx) = oneshot::channel();
            self.pending.lock().expect("pending").insert(txid, tx);
            sock.send_to(msg, to).await?;
            match tokio::time::timeout(wait, rx).await {
                Ok(Ok(b)) => return Ok(b),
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
        if u.scheme() != "udp" {
            return Err(TrackerError::Unsupported);
        }
        let host = u.host_str().ok_or(TrackerError::Unsupported)?;
        if torrente_sam::is_i2p_host(host) {
            return Err(TrackerError::NotClear);
        }
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let port = u.port().ok_or(TrackerError::Unsupported)?;
        let to = self.resolve(host, port).await?;
        let cached = self
            .conns
            .lock()
            .expect("conns")
            .get(&to)
            .filter(|c| c.expires > Instant::now())
            .map(|c| c.id);
        let conn_id = match cached {
            Some(id) => id,
            None => {
                let txid: u32 = rand::random();
                let resp = self.exchange(to, txid, &encode_connect(txid)).await?;
                let (action, rtx, body) = parse_header(&resp).ok_or(TrackerError::Invalid)?;
                if rtx != txid || action != ACTION_CONNECT {
                    return Err(error_or_invalid(action, body));
                }
                let (id, _) = parse_connect(body).ok_or(TrackerError::Invalid)?;
                // BEP 15: a connection id is valid for one minute.
                self.conns.lock().expect("conns").insert(
                    to,
                    Conn {
                        id,
                        expires: Instant::now() + Duration::from_secs(55),
                    },
                );
                id
            }
        };
        let txid: u32 = rand::random();
        let resp = self
            .exchange(to, txid, &encode_announce(conn_id, txid, req, req.key))
            .await?;
        let (action, rtx, body) = parse_header(&resp).ok_or(TrackerError::Invalid)?;
        if rtx != txid || action != ACTION_ANNOUNCE {
            self.conns.lock().expect("conns").remove(&to);
            return Err(error_or_invalid(action, body));
        }
        parse_announce_ip(body, to.is_ipv6()).ok_or(TrackerError::Invalid)
    }
}

#[async_trait::async_trait]
impl crate::udp_tracker::UdpAnnounce for ClearUdpTracker {
    async fn announce(
        &self,
        url: &str,
        req: &AnnounceRequest,
    ) -> Result<AnnounceResponse, TrackerError> {
        ClearUdpTracker::announce(self, url, req).await
    }
}

fn error_or_invalid(action: u32, body: &[u8]) -> TrackerError {
    if action == ACTION_ERROR {
        let msg: String = String::from_utf8_lossy(body).chars().take(200).collect();
        TrackerError::Failure(msg)
    } else {
        TrackerError::Invalid
    }
}

/// Announce response body: interval, leechers, seeders, then compact peers (6 bytes each
/// from an IPv4 tracker, 18 from an IPv6 one).
pub fn parse_announce_ip(body: &[u8], v6: bool) -> Option<AnnounceResponse> {
    let be32 = |at: usize| Some(u32::from_be_bytes(body.get(at..at + 4)?.try_into().ok()?));
    let interval = be32(0)?;
    let leechers = be32(4)?;
    let seeders = be32(8)?;
    let rest = body.get(12..)?;
    let addrs = if v6 {
        compact_v6(rest)
    } else {
        compact_v4(rest)
    };
    Some(AnnounceResponse {
        interval: Duration::from_secs((interval as u64).clamp(60, 6 * 3600)),
        min_interval: None,
        seeders: Some(seeders),
        leechers: Some(leechers),
        peers: addrs
            .into_iter()
            .take(MAX_PEERS_PER_RESPONSE)
            .map(PeerAddr::Ip)
            .collect(),
        warning: None,
    })
}

fn spawn_reader(sock: Arc<UdpSocket>, pending: Pending) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        loop {
            let Ok((n, _)) = sock.recv_from(&mut buf).await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let Some((_, txid, _)) = parse_header(&buf[..n]) else {
                continue;
            };
            if let Some(tx) = pending.lock().expect("pending").remove(&txid) {
                let _ = tx.send(buf[..n].to_vec());
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metainfo::InfoHash;
    use crate::tracker::Event;

    /// A tiny BEP 15 tracker answering with two IPv4 peers.
    async fn fake_tracker() -> u16 {
        let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = s.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                let (n, from) = s.recv_from(&mut buf).await.unwrap();
                let b = &buf[..n];
                let action = u32::from_be_bytes(b[8..12].try_into().unwrap());
                let txid = &b[12..16];
                let mut out = Vec::new();
                if action == 0 {
                    out.extend_from_slice(&0u32.to_be_bytes());
                    out.extend_from_slice(txid);
                    out.extend_from_slice(&0xABCDu64.to_be_bytes());
                } else {
                    assert_eq!(u64::from_be_bytes(b[0..8].try_into().unwrap()), 0xABCD);
                    assert_eq!(u16::from_be_bytes(b[96..98].try_into().unwrap()), 40000);
                    out.extend_from_slice(&1u32.to_be_bytes());
                    out.extend_from_slice(txid);
                    out.extend_from_slice(&1800u32.to_be_bytes());
                    out.extend_from_slice(&3u32.to_be_bytes());
                    out.extend_from_slice(&4u32.to_be_bytes());
                    out.extend_from_slice(&[1, 2, 3, 4, 0x1A, 0xE1, 5, 6, 7, 8, 0x1A, 0xE2]);
                }
                s.send_to(&out, from).await.unwrap();
            }
        });
        port
    }

    #[tokio::test]
    async fn announces_over_udp() {
        let port = fake_tracker().await;
        let (_tx, online) = watch::channel(true);
        let t = ClearUdpTracker::new(None, true, online).await.unwrap();
        let req = AnnounceRequest {
            info_hash: InfoHash([1; 20]),
            peer_id: [2; 20],
            uploaded: 0,
            downloaded: 0,
            left: 10,
            event: Event::Started,
            num_want: 50,
            port: 40000,
            key: 7,
        };
        let url = format!("udp://127.0.0.1:{port}/announce");
        let r = t.announce(&url, &req).await.unwrap();
        assert_eq!(r.seeders, Some(4));
        let peers: Vec<String> = r.peers.iter().map(|p| p.dial_string()).collect();
        assert_eq!(peers, ["1.2.3.4:6881", "5.6.7.8:6882"]);
        // Second announce reuses the connection id.
        assert!(t.announce(&url, &req).await.is_ok());
    }

    #[tokio::test]
    async fn refuses_local_trackers_and_respects_the_kill_switch() {
        let port = fake_tracker().await;
        let (tx, online) = watch::channel(true);
        let t = ClearUdpTracker::new(None, false, online).await.unwrap();
        let req = AnnounceRequest {
            info_hash: InfoHash([1; 20]),
            peer_id: [2; 20],
            uploaded: 0,
            downloaded: 0,
            left: 10,
            event: Event::Started,
            num_want: 50,
            port: 40000,
            key: 7,
        };
        let url = format!("udp://127.0.0.1:{port}/announce");
        assert!(t.announce(&url, &req).await.is_err(), "loopback refused");
        let t = ClearUdpTracker::new(None, true, tx.subscribe())
            .await
            .unwrap();
        tx.send(false).unwrap();
        assert!(t.announce(&url, &req).await.is_err(), "kill switch");
    }
}
