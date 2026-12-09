//! The normal network (TCP). Used only for the torrents the user moves off I2P.
//!
//! Three routes: direct (optionally bound to one local address, such as a VPN interface),
//! through a SOCKS5 proxy, or through another connector (Tor). The transport has its own kill
//! switch: a bound address that disappears or a proxy that stops answering holds every
//! normal-network torrent until it is back. Peers and trackers in private, loopback or
//! link-local ranges are refused unless explicitly allowed, so a torrent or a tracker cannot
//! make Torrente talk to services on the local network.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{mpsc, watch, Mutex};
use tokio::task::JoinHandle;

use crate::transport::{canonical_ip, refused, BoxStream, Network, PeerAddr, Transport};

/// Opens TCP streams on the normal network through something else (Tor).
#[async_trait]
pub trait TcpConnector: Send + Sync + 'static {
    async fn connect(&self, host: &str, port: u16) -> io::Result<BoxStream>;
    /// `true` while the route works (kill switch).
    fn online(&self) -> watch::Receiver<bool>;
}

/// How normal-network connections leave the computer.
#[derive(Clone)]
pub enum Route {
    /// Direct connections. With `bind`, every socket uses that local address (a VPN
    /// interface) and the kill switch holds traffic while the address is gone.
    Direct { bind: Option<IpAddr> },
    /// Through a SOCKS5 proxy (`host:port`). TCP only: no incoming connections, no UDP
    /// trackers and no DHT, which would bypass the proxy.
    Socks5 {
        proxy: String,
        auth: Option<(String, String)>,
    },
    /// Through another connector (Tor). TCP only, like SOCKS5.
    Connector(Arc<dyn TcpConnector>),
}

impl Route {
    /// Whether UDP (trackers, DHT) and incoming connections are possible on this route.
    pub fn is_direct(&self) -> bool {
        matches!(self, Route::Direct { .. })
    }
}

/// Options of the normal-network transport.
#[derive(Clone)]
pub struct ClearOptions {
    pub route: Route,
    /// Port for incoming connections (direct route only): `Some(0)` picks a random port on
    /// every start, `None` does not listen at all.
    pub listen_port: Option<u16>,
    /// Allow peers and trackers in private / local ranges.
    pub allow_local: bool,
    pub connect_timeout: Duration,
}

impl Default for ClearOptions {
    fn default() -> Self {
        ClearOptions {
            route: Route::Direct { bind: None },
            listen_port: Some(0),
            allow_local: false,
            connect_timeout: Duration::from_secs(10),
        }
    }
}

/// Names that point into a local network rather than the internet: `localhost`, single
/// labels (`router`) and the reserved local suffixes.
pub fn is_local_name(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() || !h.contains('.') {
        return true;
    }
    const LOCAL: [&str; 8] = [
        "localhost",
        "local",
        "lan",
        "internal",
        "intranet",
        "home",
        "corp",
        "home.arpa",
    ];
    LOCAL
        .iter()
        .any(|s| h == *s || h.ends_with(&format!(".{s}")))
}

/// Whether `ip` is a public unicast address (what peers and trackers must have).
pub fn is_public_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(a) => {
            let o = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || a.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xC0) == 64) // carrier-grade NAT
                || (o[0] == 198 && (o[1] & 0xFE) == 18) // benchmarking
                || o[0] >= 240)
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            !(a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (s[0] & 0xFE00) == 0xFC00 // unique local
                || (s[0] & 0xFFC0) == 0xFE80 // link local
                || (s[0] == 0x2001 && s[1] == 0x0DB8)) // documentation
        }
    }
}

/// Transport for the normal network.
pub struct ClearTransport {
    route: Route,
    allow_local: bool,
    connect_timeout: Duration,
    listen_port: Option<u16>,
    incoming: Mutex<mpsc::Receiver<(BoxStream, PeerAddr)>>,
    online: watch::Receiver<bool>,
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
    closed: std::sync::atomic::AtomicBool,
}
impl Drop for ClearTransport {
    fn drop(&mut self) {
        // Closes the listening socket and stops the watchers: nothing stays open.
        self.shutdown();
    }
}

impl ClearTransport {
    fn shutdown(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        for t in self.tasks.lock().expect("tasks").drain(..) {
            t.abort();
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl ClearTransport {
    /// Starts the transport: the kill-switch watcher and, on the direct route, the listener.
    pub async fn new(opts: ClearOptions) -> io::Result<Arc<ClearTransport>> {
        let initial = match &opts.route {
            Route::Direct { bind: None } => true,
            Route::Direct { bind: Some(ip) } => {
                std::net::UdpSocket::bind(SocketAddr::new(*ip, 0)).is_ok()
            }
            _ => false,
        };
        let (online_tx, online) = watch::channel(initial);
        let online_tx = Arc::new(online_tx);
        let mut tasks = Vec::new();
        tasks.push(spawn_watcher(&opts.route, online_tx.clone()));
        let (tx, rx) = mpsc::channel(64);
        let mut listen_port = None;
        if let (Route::Direct { bind }, Some(port)) = (&opts.route, opts.listen_port) {
            let listeners = bind_listeners(*bind, port).await?;
            listen_port = listeners
                .first()
                .and_then(|l| l.local_addr().ok())
                .map(|a| a.port());
            for l in listeners {
                tasks.push(spawn_accept(l, tx.clone(), online.clone()));
            }
        }
        Ok(Arc::new(ClearTransport {
            route: opts.route,
            allow_local: opts.allow_local,
            connect_timeout: opts.connect_timeout,
            listen_port,
            incoming: Mutex::new(rx),
            online,
            tasks: std::sync::Mutex::new(tasks),
            closed: Default::default(),
        }))
    }

    pub fn route(&self) -> &Route {
        &self.route
    }

    fn check_ip(&self, ip: IpAddr) -> io::Result<()> {
        if self.allow_local || is_public_ip(ip) {
            Ok(())
        } else {
            Err(refused("local or reserved address refused"))
        }
    }

    async fn dial(&self, host: &str, port: u16) -> io::Result<BoxStream> {
        if port == 0 {
            return Err(refused("port 0"));
        }
        if self.is_closed() || !*self.online.borrow() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "normal network route down (kill switch)",
            ));
        }
        let literal = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .ok();
        if let Some(ip) = literal {
            self.check_ip(ip)?;
        }
        if literal.is_none() && !self.allow_local && is_local_name(host) {
            // Through a proxy or Tor the name is resolved elsewhere: local-looking names
            // could still reach the proxy's own network.
            return Err(refused(
                "local host names are refused on the normal network",
            ));
        }
        let fut = async {
            match &self.route {
                Route::Direct { bind } => {
                    let addrs: Vec<SocketAddr> = match literal {
                        Some(ip) => vec![SocketAddr::new(ip, port)],
                        None => tokio::net::lookup_host((host, port)).await?.collect(),
                    };
                    let mut last = io::Error::new(io::ErrorKind::NotFound, "no usable address");
                    for a in addrs {
                        if let Err(e) = self.check_ip(a.ip()) {
                            last = e;
                            continue;
                        }
                        match connect_direct(a, *bind).await {
                            Ok(s) => return Ok(Box::new(s) as BoxStream),
                            Err(e) => last = e,
                        }
                    }
                    Err(last)
                }
                Route::Socks5 { proxy, auth } => {
                    let s = socks5_connect(proxy, auth.as_ref(), host, port).await?;
                    Ok(Box::new(s) as BoxStream)
                }
                Route::Connector(c) => c.connect(host, port).await,
            }
        };
        tokio::time::timeout(self.connect_timeout, fut)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timeout"))?
    }
}

#[async_trait]
impl Transport for ClearTransport {
    async fn connect(&self, peer: &PeerAddr) -> io::Result<BoxStream> {
        let Some(a) = peer.ip() else {
            return Err(refused("I2P peers are not reachable on the normal network"));
        };
        self.dial(&a.ip().to_string(), a.port()).await
    }

    async fn connect_host(&self, _host: &str) -> io::Result<BoxStream> {
        Err(refused("I2P hosts are not reachable on the normal network"))
    }

    async fn connect_tcp(&self, host: &str, port: u16) -> io::Result<BoxStream> {
        if torrente_sam::is_i2p_host(host) {
            return Err(refused("I2P hosts are not reachable on the normal network"));
        }
        self.dial(host, port).await
    }

    async fn accept(&self) -> io::Result<(BoxStream, PeerAddr)> {
        self.incoming
            .lock()
            .await
            .recv()
            .await
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "closed"))
    }

    fn local(&self) -> PeerAddr {
        PeerAddr::Ip(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            self.listen_port.unwrap_or(0),
        ))
    }

    fn announce_ip(&self) -> String {
        String::new()
    }

    fn online(&self) -> watch::Receiver<bool> {
        self.online.clone()
    }

    fn close(&self) {
        self.shutdown();
    }

    fn network(&self) -> Network {
        Network::Clear
    }

    fn listen_port(&self) -> Option<u16> {
        self.listen_port
    }
}

async fn connect_direct(addr: SocketAddr, bind: Option<IpAddr>) -> io::Result<TcpStream> {
    let s = match bind {
        Some(b) => {
            if b.is_ipv4() != addr.is_ipv4() {
                return Err(refused("address family differs from the bound address"));
            }
            let sock = if b.is_ipv4() {
                TcpSocket::new_v4()?
            } else {
                TcpSocket::new_v6()?
            };
            sock.bind(SocketAddr::new(b, 0))?;
            sock.connect(addr).await?
        }
        None => TcpStream::connect(addr).await?,
    };
    let _ = s.set_nodelay(true);
    Ok(s)
}

/// Binds the listening sockets. Port 0 → a random port between 20000 and 60000 (the same on
/// IPv4 and, when available, IPv6).
async fn bind_listeners(bind: Option<IpAddr>, port: u16) -> io::Result<Vec<TcpListener>> {
    use rand::Rng;
    let tries = if port == 0 { 16 } else { 1 };
    let mut last = io::Error::new(io::ErrorKind::AddrInUse, "no free port");
    for _ in 0..tries {
        let p = if port == 0 {
            rand::rng().random_range(20000..=60000)
        } else {
            port
        };
        let first = match bind {
            Some(ip) => SocketAddr::new(ip, p),
            None => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), p),
        };
        match TcpListener::bind(first).await {
            Ok(l) => {
                let mut out = vec![l];
                if bind.is_none() {
                    // IPv6 too when the system has it (ignored otherwise).
                    if let Ok(l6) =
                        TcpListener::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), p))
                            .await
                    {
                        out.push(l6);
                    }
                }
                return Ok(out);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn spawn_accept(
    l: TcpListener,
    tx: mpsc::Sender<(BoxStream, PeerAddr)>,
    online: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match l.accept().await {
                Ok((s, addr)) => {
                    if !*online.borrow() {
                        continue; // kill switch: refuse everything
                    }
                    let _ = s.set_nodelay(true);
                    if tx.try_send((Box::new(s), PeerAddr::Ip(addr))).is_err() && tx.is_closed() {
                        break;
                    }
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    })
}

/// Keeps the kill-switch channel in step with the route.
fn spawn_watcher(route: &Route, tx: Arc<watch::Sender<bool>>) -> JoinHandle<()> {
    let route = route.clone();
    tokio::spawn(async move {
        match route {
            Route::Direct { bind: None } => {
                let _ = tx.send(true);
                std::future::pending::<()>().await;
            }
            Route::Direct { bind: Some(ip) } => loop {
                // Binding succeeds only while the address belongs to this computer.
                let up = std::net::UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok();
                tx.send_if_modified(|v| std::mem::replace(v, up) != up);
                tokio::time::sleep(Duration::from_secs(2)).await;
            },
            Route::Socks5 { proxy, .. } => loop {
                let up = matches!(
                    tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&proxy)).await,
                    Ok(Ok(_))
                );
                tx.send_if_modified(|v| std::mem::replace(v, up) != up);
                tokio::time::sleep(Duration::from_secs(if up { 15 } else { 3 })).await;
            },
            Route::Connector(c) => {
                let mut rx = c.online();
                loop {
                    let up = *rx.borrow_and_update();
                    tx.send_if_modified(|v| std::mem::replace(v, up) != up);
                    if rx.changed().await.is_err() {
                        let _ = tx.send(false);
                        break;
                    }
                }
            }
        }
    })
}

/// SOCKS5 CONNECT (RFC 1928 / 1929). Host names are resolved by the proxy.
pub async fn socks5_connect(
    proxy: &str,
    auth: Option<&(String, String)>,
    host: &str,
    port: u16,
) -> io::Result<TcpStream> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, format!("SOCKS5: {m}"));
    let mut s = TcpStream::connect(proxy).await?;
    let _ = s.set_nodelay(true);
    let methods: &[u8] = if auth.is_some() { &[0, 2] } else { &[0] };
    let mut hello = vec![5, methods.len() as u8];
    hello.extend_from_slice(methods);
    s.write_all(&hello).await?;
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await?;
    if r[0] != 5 {
        return Err(bad("not a SOCKS5 proxy"));
    }
    match (r[1], auth) {
        (0, _) => {}
        (2, Some((user, pass))) => {
            if user.len() > 255 || pass.len() > 255 {
                return Err(bad("user name or password too long"));
            }
            let mut m = vec![1, user.len() as u8];
            m.extend_from_slice(user.as_bytes());
            m.push(pass.len() as u8);
            m.extend_from_slice(pass.as_bytes());
            s.write_all(&m).await?;
            let mut a = [0u8; 2];
            s.read_exact(&mut a).await?;
            if a[1] != 0 {
                return Err(bad("authentication failed"));
            }
        }
        _ => return Err(bad("no acceptable authentication method")),
    }
    let mut req = vec![5, 1, 0];
    let host_ip = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .ok();
    match host_ip {
        Some(IpAddr::V4(ip)) => {
            req.push(1);
            req.extend_from_slice(&ip.octets());
        }
        Some(IpAddr::V6(ip)) => {
            req.push(4);
            req.extend_from_slice(&ip.octets());
        }
        None => {
            if host.is_empty() || host.len() > 255 {
                return Err(bad("invalid host name"));
            }
            req.push(3);
            req.push(host.len() as u8);
            req.extend_from_slice(host.as_bytes());
        }
    }
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).await?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Err(bad("malformed reply"));
    }
    if head[1] != 0 {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("SOCKS5: connection refused by the proxy (code {})", head[1]),
        ));
    }
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).await?;
            l[0] as usize
        }
        _ => return Err(bad("malformed reply")),
    };
    let mut rest = vec![0u8; skip + 2];
    s.read_exact(&mut rest).await?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_addresses() {
        for ip in ["8.8.8.8", "1.2.3.4", "2a00:1450:4003::1"] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "172.16.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "0.1.2.3",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:192.168.1.1",
            "2001:db8::1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn refuses_local_peers_and_i2p_hosts() {
        let t = ClearTransport::new(ClearOptions {
            listen_port: None,
            ..ClearOptions::default()
        })
        .await
        .unwrap();
        let local = PeerAddr::Ip("127.0.0.1:6881".parse().unwrap());
        assert_eq!(
            t.connect(&local).await.err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(t.connect_tcp("tracker.i2p", 80).await.is_err());
        assert!(t.connect_tcp("192.168.0.1", 80).await.is_err());
        assert!(t.connect_host("example.com").await.is_err());
        for name in [
            "localhost",
            "router",
            "nas.lan",
            "printer.local",
            "x.home.arpa",
        ] {
            assert_eq!(
                t.connect_tcp(name, 80).await.err().unwrap().kind(),
                io::ErrorKind::PermissionDenied,
                "{name}"
            );
        }
        // Through a proxy the name is resolved there: refused all the same.
        let p = ClearTransport::new(ClearOptions {
            route: Route::Socks5 {
                proxy: "127.0.0.1:1".into(),
                auth: None,
            },
            ..ClearOptions::default()
        })
        .await
        .unwrap();
        assert!(p.connect_tcp("intranet.corp", 80).await.is_err());
        assert!(!is_local_name("tracker.opentrackr.org"));
        assert!(is_local_name("LOCALHOST."));
    }

    #[tokio::test]
    async fn direct_listen_and_connect() {
        let a = ClearTransport::new(ClearOptions {
            allow_local: true,
            ..ClearOptions::default()
        })
        .await
        .unwrap();
        let port = a.listen_port().unwrap();
        assert!((20000..=60000).contains(&port));
        let b = ClearTransport::new(ClearOptions {
            allow_local: true,
            listen_port: None,
            ..ClearOptions::default()
        })
        .await
        .unwrap();
        let peer = PeerAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port));
        let mut s = b.connect(&peer).await.unwrap();
        let (mut r, from) = a.accept().await.unwrap();
        assert_eq!(from.network(), Network::Clear);
        s.write_all(b"hi").await.unwrap();
        let mut buf = [0u8; 2];
        r.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hi");
        drop(a);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(b.connect(&peer).await.is_err(), "listener closed on drop");
    }

    #[tokio::test]
    async fn close_shuts_the_port_while_still_referenced() {
        let a = ClearTransport::new(ClearOptions {
            allow_local: true,
            ..ClearOptions::default()
        })
        .await
        .unwrap();
        let port = a.listen_port().unwrap();
        let held: Arc<dyn Transport> = a.clone();
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok());
        held.close();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err());
        let peer = PeerAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 9));
        assert!(a.connect(&peer).await.is_err(), "no dialing after close");
        assert!(a.accept().await.is_err());
    }

    /// Minimal SOCKS5 server (no auth / user+password) that relays to the target.
    async fn fake_socks(auth: Option<(&'static str, &'static str)>) -> (String, JoinHandle<()>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let h = tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = l.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut h = [0u8; 2];
                    c.read_exact(&mut h).await.unwrap();
                    let mut m = vec![0u8; h[1] as usize];
                    c.read_exact(&mut m).await.unwrap();
                    if let Some((u, p)) = auth {
                        c.write_all(&[5, 2]).await.unwrap();
                        let mut v = [0u8; 2];
                        c.read_exact(&mut v).await.unwrap();
                        let mut user = vec![0u8; v[1] as usize];
                        c.read_exact(&mut user).await.unwrap();
                        let mut pl = [0u8; 1];
                        c.read_exact(&mut pl).await.unwrap();
                        let mut pass = vec![0u8; pl[0] as usize];
                        c.read_exact(&mut pass).await.unwrap();
                        let ok = user == u.as_bytes() && pass == p.as_bytes();
                        c.write_all(&[1, if ok { 0 } else { 1 }]).await.unwrap();
                        if !ok {
                            return;
                        }
                    } else {
                        c.write_all(&[5, 0]).await.unwrap();
                    }
                    let mut r = [0u8; 4];
                    c.read_exact(&mut r).await.unwrap();
                    let host = match r[3] {
                        1 => {
                            let mut a = [0u8; 4];
                            c.read_exact(&mut a).await.unwrap();
                            Ipv4Addr::from(a).to_string()
                        }
                        3 => {
                            let mut l = [0u8; 1];
                            c.read_exact(&mut l).await.unwrap();
                            let mut n = vec![0u8; l[0] as usize];
                            c.read_exact(&mut n).await.unwrap();
                            String::from_utf8(n).unwrap()
                        }
                        _ => unreachable!(),
                    };
                    let mut p = [0u8; 2];
                    c.read_exact(&mut p).await.unwrap();
                    let port = u16::from_be_bytes(p);
                    let host = if host == "tracker.example" {
                        "127.0.0.1".to_string()
                    } else {
                        host
                    };
                    let mut up = TcpStream::connect((host.as_str(), port)).await.unwrap();
                    c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
                });
            }
        });
        (addr, h)
    }

    #[tokio::test]
    async fn socks5_route_with_and_without_password() {
        let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tport = target.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = target.accept().await.unwrap();
                s.write_all(b"ok").await.unwrap();
            }
        });
        for auth in [None, Some(("u", "p"))] {
            let (proxy, _h) = fake_socks(auth).await;
            let t = ClearTransport::new(ClearOptions {
                route: Route::Socks5 {
                    proxy,
                    auth: auth.map(|(u, p)| (u.to_string(), p.to_string())),
                },
                listen_port: Some(0),
                allow_local: true,
                connect_timeout: Duration::from_secs(5),
            })
            .await
            .unwrap();
            assert_eq!(t.listen_port(), None, "nothing listens behind a proxy");
            let mut on = t.online();
            tokio::time::timeout(Duration::from_secs(5), on.wait_for(|v| *v))
                .await
                .unwrap()
                .unwrap();
            // The host name travels to the proxy (remote DNS).
            let mut s = t.connect_tcp("tracker.example", tport).await.unwrap();
            let mut b = [0u8; 2];
            s.read_exact(&mut b).await.unwrap();
            assert_eq!(&b, b"ok");
        }
    }

    #[tokio::test]
    async fn kill_switch_when_proxy_is_gone() {
        // Port 1 on loopback: nothing listens there (a freshly freed port could be
        // reused by a parallel test).
        let proxy = "127.0.0.1:1".to_string();
        let t = ClearTransport::new(ClearOptions {
            route: Route::Socks5 { proxy, auth: None },
            allow_local: true,
            ..ClearOptions::default()
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!*t.online().borrow());
        assert_eq!(
            t.connect_tcp("8.8.8.8", 80).await.err().unwrap().kind(),
            io::ErrorKind::NotConnected
        );
    }

    #[tokio::test]
    async fn kill_switch_for_a_missing_bound_address() {
        // TEST-NET-1 never belongs to this computer.
        let t = ClearTransport::new(ClearOptions {
            route: Route::Direct {
                bind: Some("192.0.2.77".parse().unwrap()),
            },
            listen_port: None,
            allow_local: true,
            ..ClearOptions::default()
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!*t.online().borrow());
    }
}
