//! SAM sessions, streams and utility commands.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use rand::distr::Alphanumeric;
use rand::Rng;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use crate::encoding::{Destination, PrivateKey};
use crate::error::{Error, Result};
use crate::proto::{check_dest, check_token, parse_reply, quote_value, read_line, Reply};

/// Where the SAM bridge listens. Always a local address: Torrente never talks to a
/// remote SAM bridge, which would expose traffic to the network in clear text.
#[derive(Debug, Clone)]
pub struct SamConfig {
    pub host: IpAddr,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub user: Option<String>,
    pub password: Option<String>,
    /// Timeout for simple commands (HELLO, NAMING LOOKUP...).
    pub command_timeout: Duration,
    /// Timeout for SESSION CREATE (tunnel building may take minutes).
    pub session_timeout: Duration,
    /// Timeout for STREAM CONNECT. The router itself gives up after about a minute.
    pub connect_timeout: Duration,
}

impl Default for SamConfig {
    fn default() -> Self {
        SamConfig {
            host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            tcp_port: 7656,
            udp_port: 7655,
            user: None,
            password: None,
            command_timeout: Duration::from_secs(30),
            session_timeout: Duration::from_secs(600),
            connect_timeout: Duration::from_secs(120),
        }
    }
}

impl SamConfig {
    pub fn tcp_addr(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.tcp_port)
    }
    pub fn udp_addr(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.udp_port)
    }
}

/// Tunnel length and quantity for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TunnelSettings {
    pub inbound_length: u8,
    pub outbound_length: u8,
    pub inbound_quantity: u8,
    pub outbound_quantity: u8,
}

impl Default for TunnelSettings {
    /// Maximum anonymity: 3 hops, 3 tunnels each way.
    fn default() -> Self {
        TunnelSettings {
            inbound_length: 3,
            outbound_length: 3,
            inbound_quantity: 3,
            outbound_quantity: 3,
        }
    }
}

/// Session style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStyle {
    /// A plain STREAM session.
    Stream,
    /// A SAM 3.3 PRIMARY session with a stream subsession; datagram subsessions can be added.
    Primary,
}

/// Options for `SESSION CREATE`.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub style: SessionStyle,
    /// Session nickname; random when `None` so that it does not identify the client.
    pub nickname: Option<String>,
    /// Persistent private key (base64), or `None` for a transient destination.
    pub private_key: Option<String>,
    /// Signature type for transient destinations. 7 = Ed25519.
    pub signature_type: u16,
    /// `i2cp.leaseSetEncType`. "4,0" (ECIES-X25519 + ElGamal) for tracker compatibility.
    pub lease_set_enc_type: String,
    pub tunnels: TunnelSettings,
    /// Extra I2CP/streaming options. Keys and values are validated.
    pub extra: Vec<(String, String)>,
}

impl Default for SessionOptions {
    fn default() -> Self {
        SessionOptions {
            style: SessionStyle::Stream,
            nickname: None,
            private_key: None,
            signature_type: 7,
            lease_set_enc_type: "4,0".into(),
            tunnels: TunnelSettings::default(),
            extra: Vec::new(),
        }
    }
}

impl SessionOptions {
    fn option_string(&self) -> Result<String> {
        let t = &self.tunnels;
        let mut opts = vec![
            ("inbound.length".to_owned(), t.inbound_length.to_string()),
            ("outbound.length".to_owned(), t.outbound_length.to_string()),
            (
                "inbound.quantity".to_owned(),
                t.inbound_quantity.to_string(),
            ),
            (
                "outbound.quantity".to_owned(),
                t.outbound_quantity.to_string(),
            ),
            // No random length variance: it could drop below the requested hop count.
            ("inbound.lengthVariance".to_owned(), "0".to_owned()),
            ("outbound.lengthVariance".to_owned(), "0".to_owned()),
            (
                "i2cp.leaseSetEncType".to_owned(),
                self.lease_set_enc_type.clone(),
            ),
        ];
        opts.extend(self.extra.iter().cloned());
        let mut s = String::new();
        for (k, v) in opts {
            check_token(&k)?;
            if v.contains(['\n', '\r', '\0']) {
                return Err(Error::Protocol(format!("invalid option value for {k}")));
            }
            s.push(' ');
            s.push_str(&k);
            s.push('=');
            s.push_str(&quote_value(&v));
        }
        Ok(s)
    }
}

/// Lifecycle of a session, observable through [`Session::state`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Ready,
    Closed,
}

/// Opens a control connection and performs the HELLO handshake.
async fn hello(cfg: &SamConfig) -> Result<(BufReader<TcpStream>, String)> {
    let stream = timeout(cfg.command_timeout, TcpStream::connect(cfg.tcp_addr()))
        .await
        .map_err(|_| Error::Timeout)??;
    stream.set_nodelay(true)?;
    let mut conn = BufReader::new(stream);
    let mut line = String::from("HELLO VERSION MIN=3.1 MAX=3.3");
    if let (Some(u), Some(p)) = (&cfg.user, &cfg.password) {
        line.push_str(&format!(
            " USER={} PASSWORD={}",
            quote_value(u),
            quote_value(p)
        ));
    }
    line.push('\n');
    let reply = timeout(cfg.command_timeout, async {
        conn.get_mut().write_all(line.as_bytes()).await?;
        read_reply(&mut conn).await
    })
    .await
    .map_err(|_| Error::Timeout)??;
    if reply.topic == "HELLO" && reply.get("RESULT") == Some("NOVERSION") {
        return Err(Error::NoVersion);
    }
    let reply = reply.expect_ok("HELLO", "REPLY")?;
    let version = reply.get("VERSION").unwrap_or("3.1").to_owned();
    Ok((conn, version))
}

/// `true` if the negotiated SAM version ("3.1", "3.3"…) is at least `major.minor`.
fn version_at_least(version: &str, major: u32, minor: u32) -> bool {
    let mut parts = version
        .trim()
        .split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0));
    let v = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    v >= (major, minor)
}

async fn read_reply(conn: &mut BufReader<TcpStream>) -> Result<Reply> {
    match read_line(conn).await? {
        Some(l) => parse_reply(&l),
        None => Err(Error::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "SAM bridge closed the connection",
        ))),
    }
}

async fn command(conn: &mut BufReader<TcpStream>, line: &str, t: Duration) -> Result<Reply> {
    timeout(t, async {
        conn.get_mut().write_all(line.as_bytes()).await?;
        conn.get_mut().write_all(b"\n").await?;
        read_reply(conn).await
    })
    .await
    .map_err(|_| Error::Timeout)?
}

/// Checks that a SAM bridge answers and returns its protocol version.
pub async fn probe(cfg: &SamConfig) -> Result<String> {
    let (_conn, v) = hello(cfg).await?;
    Ok(v)
}

/// Resolves an I2P name (`host.i2p`, `xxx.b32.i2p`) through the SAM bridge.
/// Never uses internet DNS.
pub async fn naming_lookup(cfg: &SamConfig, name: &str) -> Result<Destination> {
    check_dest(name)?;
    let (mut conn, _) = hello(cfg).await?;
    let reply = command(
        &mut conn,
        &format!("NAMING LOOKUP NAME={name}"),
        cfg.command_timeout,
    )
    .await?
    .expect_ok("NAMING", "REPLY")?;
    let value = reply
        .get("VALUE")
        .ok_or_else(|| Error::Protocol("NAMING REPLY without VALUE".into()))?;
    Destination::from_b64(value)
}

/// Generates a new destination (Ed25519 signatures) and returns its private key.
pub async fn dest_generate(cfg: &SamConfig) -> Result<PrivateKey> {
    let (mut conn, _) = hello(cfg).await?;
    let reply = command(
        &mut conn,
        "DEST GENERATE SIGNATURE_TYPE=7",
        cfg.command_timeout,
    )
    .await?;
    if reply.topic != "DEST" || reply.kind != "REPLY" {
        return Err(Error::Protocol("unexpected reply to DEST GENERATE".into()));
    }
    let priv_b64 = reply
        .get("PRIV")
        .ok_or_else(|| Error::Protocol("DEST REPLY without PRIV".into()))?;
    PrivateKey::from_b64(priv_b64)
}

fn random_id(prefix: &str) -> String {
    let suffix: String = rand::rng()
        .sample_iter(Alphanumeric)
        .take(12)
        .map(char::from)
        .collect();
    format!("{prefix}{suffix}")
}

struct ControlCmd {
    line: String,
    reply: oneshot::Sender<Result<Reply>>,
}

struct Inner {
    cfg: SamConfig,
    id: String,
    stream_id: String,
    key: PrivateKey,
    version: String,
    primary: bool,
    /// Our address on the control connection: the interface that reaches the router.
    local_ip: std::net::IpAddr,
    cmd_tx: mpsc::Sender<ControlCmd>,
    state: watch::Receiver<SessionState>,
}

/// A long-lived SAM session. Cloning is cheap and shares the same session.
///
/// The session lives as long as its control socket. When the socket closes (router
/// crash, SAM restart) the state switches to [`SessionState::Closed`] and every
/// further operation fails: this is the basis of Torrente's kill switch.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.inner.id)
            .field("destination", self.inner.key.destination())
            .finish()
    }
}

impl Session {
    /// Creates a session. This may take minutes while the router builds tunnels.
    pub async fn create(cfg: SamConfig, opts: SessionOptions) -> Result<Session> {
        let (mut conn, version) = hello(&cfg).await?;
        let id = match &opts.nickname {
            Some(n) => {
                check_token(n)?;
                n.clone()
            }
            None => random_id("t"),
        };
        let dest = match &opts.private_key {
            Some(k) => {
                PrivateKey::from_b64(k)?;
                k.clone()
            }
            None => "TRANSIENT".to_owned(),
        };
        let sig = if opts.private_key.is_none() {
            format!(" SIGNATURE_TYPE={}", opts.signature_type)
        } else {
            String::new()
        };
        let options = opts.option_string()?;
        // PRIMARY sessions and their datagram subsessions are SAM 3.3. An older bridge (e.g.
        // i2pd 2.x answering 3.1) refuses the subsessions and closes the control socket,
        // which would take the whole session down: use a plain STREAM session there.
        let primary = opts.style == SessionStyle::Primary && version_at_least(&version, 3, 3);

        let create = |style: &str| {
            format!("SESSION CREATE STYLE={style} ID={id} DESTINATION={dest}{sig}{options}")
        };
        let reply = if primary {
            let r = command(&mut conn, &create("PRIMARY"), cfg.session_timeout).await?;
            if r.get("RESULT") == Some("OK") {
                r
            } else {
                // i2pd and routers older than 0.9.47 call it MASTER.
                drop(conn);
                let (mut c2, _) = hello(&cfg).await?;
                let r2 = command(&mut c2, &create("MASTER"), cfg.session_timeout).await?;
                conn = c2;
                r2
            }
        } else {
            command(&mut conn, &create("STREAM"), cfg.session_timeout).await?
        };
        let reply = reply.expect_ok("SESSION", "STATUS")?;
        let key = PrivateKey::from_b64(
            reply
                .get("DESTINATION")
                .ok_or_else(|| Error::Protocol("SESSION STATUS without DESTINATION".into()))?,
        )?;

        let stream_id = if primary {
            let sub = random_id("s");
            command(
                &mut conn,
                &format!("SESSION ADD STYLE=STREAM ID={sub} FROM_PORT=0 TO_PORT=0 LISTEN_PORT=0"),
                cfg.command_timeout,
            )
            .await?
            .expect_ok("SESSION", "STATUS")?;
            sub
        } else {
            id.clone()
        };

        let local_ip = conn.get_ref().local_addr()?.ip();
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        let (state_tx, state_rx) = watch::channel(SessionState::Ready);
        tokio::spawn(control_task(conn, cmd_rx, state_tx));

        Ok(Session {
            inner: Arc::new(Inner {
                cfg,
                id,
                stream_id,
                key,
                version,
                primary,
                local_ip,
                cmd_tx,
                state: state_rx,
            }),
        })
    }

    pub fn config(&self) -> &SamConfig {
        &self.inner.cfg
    }

    /// Local address of the control connection (127.0.0.1 for a router on this computer).
    pub fn local_ip(&self) -> std::net::IpAddr {
        self.inner.local_ip
    }

    /// Our public destination.
    pub fn destination(&self) -> &Destination {
        self.inner.key.destination()
    }

    /// The private key of this session (needed to persist a non-ephemeral identity).
    pub fn private_key(&self) -> &PrivateKey {
        &self.inner.key
    }

    pub fn sam_version(&self) -> &str {
        &self.inner.version
    }

    pub fn is_primary(&self) -> bool {
        self.inner.primary
    }

    pub(crate) fn id(&self) -> &str {
        &self.inner.id
    }

    /// Watch channel reporting whether the session is still alive.
    pub fn state(&self) -> watch::Receiver<SessionState> {
        self.inner.state.clone()
    }

    pub fn is_alive(&self) -> bool {
        *self.inner.state.borrow() == SessionState::Ready
    }

    fn ensure_alive(&self) -> Result<()> {
        if self.is_alive() {
            Ok(())
        } else {
            Err(Error::SessionClosed)
        }
    }

    /// Sends a command on the control socket (e.g. `SESSION ADD`) and returns the reply.
    pub(crate) async fn control(&self, line: String) -> Result<Reply> {
        self.ensure_alive()?;
        let (tx, rx) = oneshot::channel();
        self.inner
            .cmd_tx
            .send(ControlCmd { line, reply: tx })
            .await
            .map_err(|_| Error::SessionClosed)?;
        timeout(self.inner.cfg.command_timeout, rx)
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::SessionClosed)?
    }

    /// Opens a stream to `dest`: a base64 destination, a `.b32.i2p` address or an
    /// `.i2p` host name (resolved by the router, never by internet DNS).
    pub async fn connect(&self, dest: &str) -> Result<SamStream> {
        self.ensure_alive()?;
        check_dest(dest)?;
        let (mut conn, _) = hello(&self.inner.cfg).await?;
        let line = format!(
            "STREAM CONNECT ID={} DESTINATION={dest} SILENT=false",
            self.inner.stream_id
        );
        command(&mut conn, &line, self.inner.cfg.connect_timeout)
            .await?
            .expect_ok("STREAM", "STATUS")?;
        Ok(SamStream { inner: conn })
    }

    /// Opens a stream to a known destination.
    pub async fn connect_dest(&self, dest: &Destination) -> Result<SamStream> {
        self.connect(&dest.to_b64()).await
    }

    /// Waits for one incoming stream. Several `accept` calls may run concurrently.
    pub async fn accept(&self) -> Result<AcceptedStream> {
        self.ensure_alive()?;
        let (mut conn, _) = hello(&self.inner.cfg).await?;
        let line = format!("STREAM ACCEPT ID={} SILENT=false", self.inner.stream_id);
        command(&mut conn, &line, self.inner.cfg.command_timeout)
            .await?
            .expect_ok("STREAM", "STATUS")?;
        // Blocks until a peer connects. The first line carries its destination.
        let first = read_line(&mut conn).await?.ok_or(Error::SessionClosed)?;
        let mut parts = first.split_whitespace();
        let dest_b64 = parts
            .next()
            .ok_or_else(|| Error::Protocol("empty accept line".into()))?;
        if dest_b64.starts_with("STREAM") {
            return Err(Error::Protocol(first));
        }
        let peer = Destination::from_b64(dest_b64)?;
        let mut from_port = 0;
        let mut to_port = 0;
        for p in parts {
            if let Some(v) = p.strip_prefix("FROM_PORT=") {
                from_port = v.parse().unwrap_or(0);
            } else if let Some(v) = p.strip_prefix("TO_PORT=") {
                to_port = v.parse().unwrap_or(0);
            }
        }
        Ok(AcceptedStream {
            stream: SamStream { inner: conn },
            peer,
            from_port,
            to_port,
        })
    }

    /// Resolves a name using this session's SAM bridge.
    pub async fn lookup(&self, name: &str) -> Result<Destination> {
        self.ensure_alive()?;
        naming_lookup(&self.inner.cfg, name).await
    }

    /// Closes the session (also closes every stream and subsession).
    pub async fn close(&self) {
        let (tx, _rx) = oneshot::channel();
        let _ = self
            .inner
            .cmd_tx
            .send(ControlCmd {
                line: "QUIT".into(),
                reply: tx,
            })
            .await;
    }
}

async fn control_task(
    mut conn: BufReader<TcpStream>,
    mut cmd_rx: mpsc::Receiver<ControlCmd>,
    state: watch::Sender<SessionState>,
) {
    let mut pending: VecDeque<oneshot::Sender<Result<Reply>>> = VecDeque::new();
    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break };
                let quit = cmd.line == "QUIT";
                let mut data = cmd.line.into_bytes();
                data.push(b'\n');
                if conn.get_mut().write_all(&data).await.is_err() || quit {
                    break;
                }
                pending.push_back(cmd.reply);
            }
            line = read_line(&mut conn) => {
                match line {
                    Ok(Some(l)) => {
                        if let Some(rest) = l.strip_prefix("PING") {
                            let pong = format!("PONG{rest}\n");
                            if conn.get_mut().write_all(pong.as_bytes()).await.is_err() {
                                break;
                            }
                            continue;
                        }
                        if l.starts_with("PONG") {
                            continue;
                        }
                        if let Some(tx) = pending.pop_front() {
                            let _ = tx.send(parse_reply(&l));
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
        }
    }
    let _ = state.send(SessionState::Closed);
    for tx in pending {
        let _ = tx.send(Err(Error::SessionClosed));
    }
    tracing::warn!("SAM control socket closed: session is down");
}

/// A bidirectional I2P stream (a TCP connection to the local SAM bridge).
pub struct SamStream {
    inner: BufReader<TcpStream>,
}

impl fmt::Debug for SamStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SamStream")
    }
}

impl AsyncRead for SamStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for SamStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(self.inner.get_mut()).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.inner.get_mut()).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.inner.get_mut()).poll_shutdown(cx)
    }
}

/// An incoming stream together with the peer's destination.
#[derive(Debug)]
pub struct AcceptedStream {
    pub stream: SamStream,
    pub peer: Destination,
    pub from_port: u16,
    pub to_port: u16,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::i2p_b64_encode;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt};
    use tokio::net::TcpListener;

    fn fake_priv() -> String {
        let mut d = vec![9u8; 384];
        d.push(5);
        d.extend_from_slice(&4u16.to_be_bytes());
        d.extend_from_slice(&7u16.to_be_bytes());
        d.extend_from_slice(&4u16.to_be_bytes());
        d.extend_from_slice(&[0u8; 256]);
        d.extend_from_slice(&[3u8; 32]);
        i2p_b64_encode(&d)
    }

    #[test]
    fn primary_needs_sam_3_3() {
        assert!(version_at_least("3.3", 3, 3));
        assert!(version_at_least("3.10", 3, 3));
        assert!(version_at_least("4.0", 3, 3));
        assert!(!version_at_least("3.1", 3, 3));
        assert!(!version_at_least("3.2", 3, 3));
        assert!(!version_at_least("garbage", 3, 3));
    }

    /// A tiny fake SAM bridge good enough to exercise the client state machine.
    async fn fake_bridge() -> (SamConfig, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let (r, mut w) = sock.into_split();
                    let mut r = tokio::io::BufReader::new(r);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let l = line.trim();
                        let reply = if l.starts_with("HELLO") {
                            "HELLO REPLY RESULT=OK VERSION=3.3\n".to_string()
                        } else if l.starts_with("SESSION CREATE") {
                            assert!(l.contains("inbound.length=3"));
                            assert!(l.contains("i2cp.leaseSetEncType=4,0"));
                            assert!(l.contains("SIGNATURE_TYPE=7"));
                            format!("SESSION STATUS RESULT=OK DESTINATION={}\n", fake_priv())
                        } else if l.starts_with("NAMING LOOKUP NAME=known.i2p") {
                            let pk = PrivateKey::from_b64(&fake_priv()).unwrap();
                            let d = pk.destination().to_b64();
                            format!("NAMING REPLY RESULT=OK NAME=known.i2p VALUE={d}\n")
                        } else if l.starts_with("NAMING LOOKUP") {
                            "NAMING REPLY RESULT=KEY_NOT_FOUND NAME=x\n".to_string()
                        } else if l.starts_with("STREAM CONNECT") {
                            w.write_all(b"STREAM STATUS RESULT=OK\n").await.unwrap();
                            // Echo server from now on.
                            let mut buf = [0u8; 5];
                            r.read_exact(&mut buf).await.unwrap();
                            w.write_all(&buf).await.unwrap();
                            return;
                        } else if l == "QUIT" {
                            return;
                        } else {
                            "UNKNOWN REPLY RESULT=I2P_ERROR\n".to_string()
                        };
                        w.write_all(reply.as_bytes()).await.unwrap();
                    }
                });
            }
        });
        let cfg = SamConfig {
            tcp_port: port,
            ..SamConfig::default()
        };
        (cfg, handle)
    }

    #[tokio::test]
    async fn session_lifecycle_against_fake_bridge() {
        let (cfg, _h) = fake_bridge().await;
        assert_eq!(probe(&cfg).await.unwrap(), "3.3");

        let s = Session::create(cfg.clone(), SessionOptions::default())
            .await
            .unwrap();
        assert!(s.is_alive());
        assert_eq!(s.destination().signature_type(), 7);

        let d = s.lookup("known.i2p").await.unwrap();
        assert_eq!(d.signature_type(), 7);
        let err = s.lookup("unknown.i2p").await.unwrap_err();
        assert_eq!(err.result_code(), Some("KEY_NOT_FOUND"));
        assert!(s.lookup("bad name").await.is_err());

        let mut st = s.connect("peer.b32.i2p").await.unwrap();
        st.write_all(b"hello").await.unwrap();
        let mut echo = [0u8; 5];
        st.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"hello");

        let mut state = s.state();
        s.close().await;
        state
            .wait_for(|st| *st == SessionState::Closed)
            .await
            .unwrap();
        assert!(!s.is_alive());
        assert!(matches!(
            s.connect("peer.b32.i2p").await,
            Err(Error::SessionClosed)
        ));
    }

    #[test]
    fn options_reject_injection() {
        let mut o = SessionOptions::default();
        o.extra.push(("evil\nSESSION".into(), "1".into()));
        assert!(o.option_string().is_err());
        let mut o = SessionOptions::default();
        o.extra.push(("ok".into(), "a\nb".into()));
        assert!(o.option_string().is_err());
    }
}
