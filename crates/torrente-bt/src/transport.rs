//! Abstract transport. The engine never touches sockets directly: it only talks to a
//! [`Transport`], implemented over SAM streams for I2P ([`SamTransport`]), over TCP for the
//! normal network ([`crate::clear::ClearTransport`]) and in memory for tests
//! ([`memory::MemoryNetwork`]).

use std::fmt;
use std::hash::{Hash, Hasher};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch, Mutex};
use torrente_sam::{b32_address, is_i2p_host, Destination, Session, SessionState};

/// A byte stream to a peer or a tracker.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

pub type BoxStream = Box<dyn Stream>;

/// The network a torrent uses. I2P comes first; the normal network is used only for the
/// torrents the user moves to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Network {
    #[default]
    I2p,
    Clear,
}

impl Network {
    pub fn as_str(self) -> &'static str {
        match self {
            Network::I2p => "i2p",
            Network::Clear => "clear",
        }
    }
}

/// Address of a peer: an I2P destination (full, or just its SHA-256 hash in compact form),
/// or an IP address and port on the normal network.
#[derive(Clone)]
pub enum PeerAddr {
    Dest(Arc<Destination>),
    Hash([u8; 32]),
    Ip(SocketAddr),
}

/// Identity of an IP peer: a hash of its canonical address and port, so IP peers and I2P
/// peers share the same 32-byte keys everywhere in the engine.
fn ip_key(a: &SocketAddr) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"torrente/ip-peer");
    match canonical_ip(a.ip()) {
        IpAddr::V4(ip) => h.update(ip.octets()),
        IpAddr::V6(ip) => h.update(ip.octets()),
    }
    h.update(a.port().to_be_bytes());
    h.finalize().into()
}

/// IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) are the same peer as `a.b.c.d`.
pub fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

impl PeerAddr {
    /// The peer's identity everywhere: the destination hash, or a hash of the IP address.
    pub fn hash(&self) -> [u8; 32] {
        match self {
            PeerAddr::Dest(d) => Destination::hash(d),
            PeerAddr::Hash(h) => *h,
            PeerAddr::Ip(a) => ip_key(a),
        }
    }

    pub fn network(&self) -> Network {
        match self {
            PeerAddr::Ip(_) => Network::Clear,
            _ => Network::I2p,
        }
    }

    /// The canonical socket address of an IP peer.
    pub fn ip(&self) -> Option<SocketAddr> {
        match self {
            PeerAddr::Ip(a) => Some(SocketAddr::new(canonical_ip(a.ip()), a.port())),
            _ => None,
        }
    }

    /// What to pass to `STREAM CONNECT`: full base64 when known, otherwise `.b32.i2p`.
    /// For an IP peer, `ip:port`.
    pub fn dial_string(&self) -> String {
        match self {
            PeerAddr::Dest(d) => d.to_b64(),
            PeerAddr::Hash(h) => b32_address(h),
            PeerAddr::Ip(a) => a.to_string(),
        }
    }

    /// The `.b32.i2p` address of an I2P peer (IP peers: `ip:port`).
    pub fn b32(&self) -> String {
        match self {
            PeerAddr::Ip(a) => a.to_string(),
            _ => b32_address(&self.hash()),
        }
    }

    /// Short form for the interface (first 8 chars of the b32 address, or the IP).
    pub fn short(&self) -> String {
        match self {
            PeerAddr::Ip(a) => canonical_ip(a.ip()).to_string(),
            _ => self.b32()[..8].to_owned(),
        }
    }

    /// Prefer the full destination when merging information about the same peer.
    pub fn richer(self, other: PeerAddr) -> PeerAddr {
        match (&self, &other) {
            (PeerAddr::Hash(_), PeerAddr::Dest(_)) => other,
            _ => self,
        }
    }
}

impl PartialEq for PeerAddr {
    fn eq(&self, other: &Self) -> bool {
        self.hash() == other.hash()
    }
}
impl Eq for PeerAddr {}
impl Hash for PeerAddr {
    fn hash<H: Hasher>(&self, state: &mut H) {
        PeerAddr::hash(self).hash(state);
    }
}

impl fmt::Debug for PeerAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Peer({}…)", self.short())
    }
}

/// A network the engine runs on.
#[async_trait]
pub trait Transport: Send + Sync + 'static {
    /// Opens a stream to a peer.
    async fn connect(&self, peer: &PeerAddr) -> io::Result<BoxStream>;
    /// Opens a stream to an `.i2p` host (trackers, RSS, search). Other hosts are refused.
    async fn connect_host(&self, host: &str) -> io::Result<BoxStream>;
    /// Waits for the next incoming peer stream.
    async fn accept(&self) -> io::Result<(BoxStream, PeerAddr)>;
    /// Our own address.
    fn local(&self) -> PeerAddr;
    /// Value for the tracker `ip=` parameter: base64 destination + ".i2p" (empty on the
    /// normal network, where trackers see the connection's address).
    fn announce_ip(&self) -> String;
    /// `true` while traffic may flow. When it turns `false` the kill switch stops
    /// everything until it is `true` again.
    fn online(&self) -> watch::Receiver<bool>;
    /// Which network this transport reaches.
    fn network(&self) -> Network {
        Network::I2p
    }
    /// TCP port where peers can reach us (normal network only; `None` when nothing
    /// listens, e.g. behind a proxy).
    fn listen_port(&self) -> Option<u16> {
        None
    }
    /// Closes it for good: listening sockets and background tasks stop now, even while
    /// other parts still hold a reference. Later calls fail.
    fn close(&self) {}
    /// Opens a TCP stream to `host:port` on the normal network (trackers). I2P transports
    /// refuse.
    async fn connect_tcp(&self, _host: &str, _port: u16) -> io::Result<BoxStream> {
        Err(refused("this transport only reaches I2P"))
    }
}

pub(crate) fn refused(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, what.to_owned())
}

/// Transport used while there is no I2P session: nothing can be sent or received, and
/// `online` is permanently `false`, so the kill switch holds every torrent.
pub struct OfflineTransport {
    online: watch::Receiver<bool>,
    _tx: watch::Sender<bool>,
}

impl OfflineTransport {
    pub fn new() -> Arc<OfflineTransport> {
        let (tx, online) = watch::channel(false);
        Arc::new(OfflineTransport { online, _tx: tx })
    }
}

#[async_trait]
impl Transport for OfflineTransport {
    async fn connect(&self, _: &PeerAddr) -> io::Result<BoxStream> {
        Err(refused("no I2P session (kill switch)"))
    }
    async fn connect_host(&self, _: &str) -> io::Result<BoxStream> {
        Err(refused("no I2P session (kill switch)"))
    }
    async fn accept(&self) -> io::Result<(BoxStream, PeerAddr)> {
        std::future::pending().await
    }
    fn local(&self) -> PeerAddr {
        PeerAddr::Hash([0; 32])
    }
    fn announce_ip(&self) -> String {
        String::new()
    }
    fn online(&self) -> watch::Receiver<bool> {
        self.online.clone()
    }
}

/// Transport over a SAM session.
pub struct SamTransport {
    session: Session,
    incoming: Mutex<mpsc::Receiver<(BoxStream, PeerAddr)>>,
    online: watch::Receiver<bool>,
}

impl SamTransport {
    /// Wraps a session and starts `parallel_accepts` concurrent STREAM ACCEPTs.
    pub fn new(session: Session, parallel_accepts: usize) -> Arc<SamTransport> {
        let (tx, rx) = mpsc::channel(64);
        let (online_tx, online) = watch::channel(session.is_alive());
        // Mirror the SAM session state into the kill-switch channel.
        let mut st = session.state();
        tokio::spawn(async move {
            loop {
                let alive = *st.borrow_and_update() == SessionState::Ready;
                let _ = online_tx.send(alive);
                if !alive || st.changed().await.is_err() {
                    let _ = online_tx.send(false);
                    break;
                }
            }
        });
        for _ in 0..parallel_accepts.max(1) {
            let s = session.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut backoff = 1u64;
                while s.is_alive() {
                    match s.accept().await {
                        Ok(acc) => {
                            backoff = 1;
                            let peer = PeerAddr::Dest(Arc::new(acc.peer));
                            if tx
                                .send((Box::new(acc.stream) as BoxStream, peer))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(e) => {
                            tracing::debug!("accept failed: {e}");
                            tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
                            backoff = (backoff * 2).min(30);
                        }
                    }
                }
            });
        }
        Arc::new(SamTransport {
            session,
            incoming: Mutex::new(rx),
            online,
        })
    }

    pub fn session(&self) -> &Session {
        &self.session
    }
}

fn sam_err(e: torrente_sam::Error) -> io::Error {
    match e {
        torrente_sam::Error::Io(e) => e,
        torrente_sam::Error::Timeout => io::Error::new(io::ErrorKind::TimedOut, "I2P timeout"),
        torrente_sam::Error::SessionClosed => io::Error::new(
            io::ErrorKind::NotConnected,
            "I2P session closed (kill switch)",
        ),
        other => io::Error::other(other.to_string()),
    }
}

#[async_trait]
impl Transport for SamTransport {
    async fn connect(&self, peer: &PeerAddr) -> io::Result<BoxStream> {
        let s = self
            .session
            .connect(&peer.dial_string())
            .await
            .map_err(sam_err)?;
        Ok(Box::new(s))
    }

    async fn connect_host(&self, host: &str) -> io::Result<BoxStream> {
        if !is_i2p_host(host) {
            return Err(refused("only .i2p hosts can be contacted"));
        }
        let s = self.session.connect(host).await.map_err(sam_err)?;
        Ok(Box::new(s))
    }

    async fn accept(&self) -> io::Result<(BoxStream, PeerAddr)> {
        self.incoming
            .lock()
            .await
            .recv()
            .await
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "session closed"))
    }

    fn local(&self) -> PeerAddr {
        PeerAddr::Dest(Arc::new(self.session.destination().clone()))
    }

    fn announce_ip(&self) -> String {
        format!("{}.i2p", self.session.destination().to_b64())
    }

    fn online(&self) -> watch::Receiver<bool> {
        self.online.clone()
    }
}

/// In-memory network for tests and benchmarks. Behaves like I2P: peers are identified
/// by destination hashes and only `.i2p` hosts can be reached.
pub mod memory {
    use super::*;
    use std::collections::HashMap;
    use tokio::io::DuplexStream;

    type Inbox = mpsc::Sender<(DuplexStream, PeerAddr)>;

    #[derive(Default)]
    struct Net {
        nodes: HashMap<[u8; 32], Inbox>,
        hosts: HashMap<String, [u8; 32]>,
    }

    /// A shared in-memory network.
    #[derive(Clone, Default)]
    pub struct MemoryNetwork {
        net: Arc<std::sync::Mutex<Net>>,
    }

    /// Builds a fake but well-formed destination from a seed.
    pub fn fake_destination(seed: u64) -> Destination {
        let mut d = vec![0u8; 387];
        for (i, b) in d.iter_mut().enumerate().take(384) {
            *b = (seed.wrapping_mul(31).wrapping_add(i as u64 * 7) % 251) as u8;
        }
        d[..8].copy_from_slice(&seed.to_be_bytes());
        Destination::from_bytes(&d).expect("valid fake destination")
    }

    impl MemoryNetwork {
        pub fn new() -> Self {
            Self::default()
        }

        /// Adds a node to the network.
        pub fn node(&self, seed: u64) -> Arc<MemoryTransport> {
            let dest = Arc::new(fake_destination(seed));
            let (tx, rx) = mpsc::channel(64);
            self.net
                .lock()
                .unwrap()
                .nodes
                .insert(Destination::hash(&dest), tx);
            let (online_tx, online) = watch::channel(true);
            Arc::new(MemoryTransport {
                net: self.clone(),
                dest,
                inbox: Mutex::new(rx),
                online_tx,
                online,
            })
        }

        /// Makes `host` (an `.i2p` name) resolve to `node`.
        pub fn register_host(&self, host: &str, node: &MemoryTransport) {
            self.net
                .lock()
                .unwrap()
                .hosts
                .insert(host.to_ascii_lowercase(), Destination::hash(&node.dest));
        }
    }

    pub struct MemoryTransport {
        net: MemoryNetwork,
        dest: Arc<Destination>,
        inbox: Mutex<mpsc::Receiver<(DuplexStream, PeerAddr)>>,
        online_tx: watch::Sender<bool>,
        online: watch::Receiver<bool>,
    }

    impl MemoryTransport {
        pub fn destination(&self) -> &Destination {
            &self.dest
        }

        /// Simulates the router going down / coming back (kill switch tests).
        pub fn set_online(&self, up: bool) {
            let _ = self.online_tx.send(up);
        }

        fn dial(&self, target: [u8; 32]) -> io::Result<BoxStream> {
            if !*self.online.borrow() {
                return Err(io::Error::new(io::ErrorKind::NotConnected, "offline"));
            }
            let inbox = self
                .net
                .net
                .lock()
                .unwrap()
                .nodes
                .get(&target)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown peer"))?;
            let (a, b) = tokio::io::duplex(256 * 1024);
            inbox
                .try_send((b, PeerAddr::Dest(self.dest.clone())))
                .map_err(|_| io::Error::new(io::ErrorKind::ConnectionRefused, "peer busy"))?;
            Ok(Box::new(a))
        }
    }

    #[async_trait]
    impl Transport for MemoryTransport {
        async fn connect(&self, peer: &PeerAddr) -> io::Result<BoxStream> {
            self.dial(peer.hash())
        }

        async fn connect_host(&self, host: &str) -> io::Result<BoxStream> {
            if !is_i2p_host(host) {
                return Err(refused("only .i2p hosts can be contacted"));
            }
            let target = self
                .net
                .net
                .lock()
                .unwrap()
                .hosts
                .get(&host.to_ascii_lowercase())
                .copied()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown host"))?;
            self.dial(target)
        }

        async fn accept(&self) -> io::Result<(BoxStream, PeerAddr)> {
            let (s, p) = self
                .inbox
                .lock()
                .await
                .recv()
                .await
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "closed"))?;
            Ok((Box::new(s), p))
        }

        fn local(&self) -> PeerAddr {
            PeerAddr::Dest(self.dest.clone())
        }

        fn announce_ip(&self) -> String {
            format!("{}.i2p", self.dest.to_b64())
        }

        fn online(&self) -> watch::Receiver<bool> {
            self.online.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::memory::*;
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn peer_addr_identity() {
        let d = Arc::new(fake_destination(1));
        let a = PeerAddr::Dest(d.clone());
        let b = PeerAddr::Hash(Destination::hash(&d));
        assert_eq!(a, b);
        assert!(b.dial_string().ends_with(".b32.i2p"));
        assert!(matches!(b.clone().richer(a.clone()), PeerAddr::Dest(_)));
    }

    #[tokio::test]
    async fn memory_network_connects_and_refuses_internet() {
        let net = MemoryNetwork::new();
        let a = net.node(1);
        let b = net.node(2);
        let mut s = a.connect(&b.local()).await.unwrap();
        let (mut r, from) = b.accept().await.unwrap();
        assert_eq!(from, a.local());
        s.write_all(b"hi").await.unwrap();
        let mut buf = [0u8; 2];
        r.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hi");

        assert_eq!(
            a.connect_host("tracker.openbittorrent.com")
                .await
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        a.set_online(false);
        assert!(a.connect(&b.local()).await.is_err());
    }
}
