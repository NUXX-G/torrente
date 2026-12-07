//! Datagram subsessions (SAM 3.3 PRIMARY) for the I2P DHT and UDP trackers.

use std::net::SocketAddr;

use tokio::net::UdpSocket;

use crate::encoding::{i2p_b64_decode, Destination};
use crate::error::{Error, Result};
use crate::proto::{check_dest, check_token};
use crate::session::Session;

/// Maximum datagram payload we accept or send (raw datagrams are capped at 32 KiB by SAM).
pub const MAX_DATAGRAM: usize = 32 * 1024;

/// Kind of datagram subsession.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatagramKind {
    /// Repliable, signed datagrams (I2CP protocol 17).
    Repliable,
    /// Raw, unsigned datagrams (I2CP protocol 18).
    Raw,
    /// Datagram2: repliable, authenticated, replay resistant (protocol 19).
    Datagram2,
    /// Datagram3: repliable, unauthenticated, sender as 32-byte hash (protocol 20).
    Datagram3,
}

impl DatagramKind {
    fn style(self) -> &'static str {
        match self {
            DatagramKind::Repliable => "DATAGRAM",
            DatagramKind::Raw => "RAW",
            DatagramKind::Datagram2 => "DATAGRAM2",
            DatagramKind::Datagram3 => "DATAGRAM3",
        }
    }
}

/// Who sent a datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sender {
    /// Full destination (repliable datagrams, Datagram2).
    Destination(Destination),
    /// Destination hash only (Datagram3).
    Hash([u8; 32]),
    /// Raw datagrams carry no sender.
    Unknown,
}

/// A datagram received from the SAM bridge.
#[derive(Debug, Clone)]
pub struct ReceivedDatagram {
    pub sender: Sender,
    pub from_port: u16,
    pub to_port: u16,
    pub payload: Vec<u8>,
}

/// A datagram subsession bound to a local UDP socket on the loopback interface.
#[derive(Debug)]
pub struct DatagramSocket {
    session: Session,
    id: String,
    kind: DatagramKind,
    socket: UdpSocket,
    sam_udp: SocketAddr,
    from_port: u16,
}

impl Session {
    /// Adds a datagram subsession to a PRIMARY session.
    ///
    /// `listen_port` is the I2CP port we receive on; outgoing datagrams use it as
    /// their source port too.
    pub async fn add_datagram(
        &self,
        kind: DatagramKind,
        listen_port: u16,
    ) -> Result<DatagramSocket> {
        if !self.is_primary() {
            return Err(Error::Protocol(
                "datagram subsessions need a PRIMARY session (SAM 3.3)".into(),
            ));
        }
        let cfg = self.config();
        // On the interface that reaches the router (loopback for a local one), never on all
        // interfaces; replies are only accepted from the router's address (see `recv`).
        let socket = UdpSocket::bind(SocketAddr::new(self.local_ip(), 0)).await?;
        let local = socket.local_addr()?;
        let id = format!(
            "{}-{}{}",
            self.id(),
            kind.style().to_ascii_lowercase(),
            listen_port
        );
        check_token(&id)?;
        let mut line = format!(
            "SESSION ADD STYLE={} ID={id} PORT={} HOST={} FROM_PORT={listen_port} LISTEN_PORT={listen_port}",
            kind.style(),
            local.port(),
            local.ip(),
        );
        if kind == DatagramKind::Raw {
            line.push_str(" PROTOCOL=18 LISTEN_PROTOCOL=18 HEADER=true");
        }
        self.control(line).await?.expect_ok("SESSION", "STATUS")?;
        Ok(DatagramSocket {
            session: self.clone(),
            id,
            kind,
            socket,
            sam_udp: cfg.udp_addr(),
            from_port: listen_port,
        })
    }
}

impl DatagramSocket {
    pub fn kind(&self) -> DatagramKind {
        self.kind
    }

    pub fn listen_port(&self) -> u16 {
        self.from_port
    }

    /// Sends a datagram to `dest` (base64 destination or `.b32.i2p`/`.i2p` name).
    pub async fn send_to(&self, dest: &str, to_port: u16, payload: &[u8]) -> Result<()> {
        if !self.session.is_alive() {
            return Err(Error::SessionClosed);
        }
        check_dest(dest)?;
        if payload.is_empty() || payload.len() > MAX_DATAGRAM {
            return Err(Error::Protocol("invalid datagram size".into()));
        }
        let mut pkt = format!(
            "3.3 {} {dest} FROM_PORT={} TO_PORT={to_port}\n",
            self.id, self.from_port
        )
        .into_bytes();
        pkt.extend_from_slice(payload);
        self.socket.send_to(&pkt, self.sam_udp).await?;
        Ok(())
    }

    /// Receives the next datagram forwarded by the SAM bridge.
    pub async fn recv(&self) -> Result<ReceivedDatagram> {
        let mut buf = vec![0u8; MAX_DATAGRAM + 2048];
        loop {
            let (n, from) = self.socket.recv_from(&mut buf).await?;
            // Only the local bridge may feed us datagrams. (The bridge's source port is not
            // specified by SAM, so only the address can be checked; payloads are untrusted
            // input anyway and are parsed with strict limits.)
            if from.ip() != self.sam_udp.ip() {
                continue;
            }
            if let Some(d) = parse_forwarded(self.kind, &buf[..n]) {
                return Ok(d);
            }
        }
    }

    /// Removes the subsession from the PRIMARY session.
    pub async fn close(self) {
        let _ = self
            .session
            .control(format!("SESSION REMOVE ID={}", self.id))
            .await;
    }
}

fn parse_port_kv(token: &str, from: &mut u16, to: &mut u16) -> bool {
    if let Some(v) = token.strip_prefix("FROM_PORT=") {
        *from = v.parse().unwrap_or(0);
        true
    } else if let Some(v) = token.strip_prefix("TO_PORT=") {
        *to = v.parse().unwrap_or(0);
        true
    } else {
        token.starts_with("PROTOCOL=") || token.starts_with("SIZE=")
    }
}

/// Parses a datagram forwarded to our UDP port. The header is one or more text lines
/// (sender and/or `KEY=value` port information), optionally followed by an empty line.
pub(crate) fn parse_forwarded(kind: DatagramKind, pkt: &[u8]) -> Option<ReceivedDatagram> {
    // Raw datagrams: the header (`HEADER=true`) is optional; i2pd ignores that option and
    // forwards the bare payload. A payload is taken as headed only if it starts like one.
    if kind == DatagramKind::Raw && !is_header_start(pkt) {
        if pkt.is_empty() {
            return None;
        }
        return Some(ReceivedDatagram {
            sender: Sender::Unknown,
            from_port: 0,
            to_port: 0,
            payload: pkt.to_vec(),
        });
    }
    let mut rest = pkt;
    let mut from_port = 0;
    let mut to_port = 0;
    let mut sender = Sender::Unknown;
    let mut first = true;
    let has_sender = kind != DatagramKind::Raw;
    loop {
        let nl = rest.iter().take(4096).position(|&b| b == b'\n')?;
        let line = std::str::from_utf8(&rest[..nl]).ok()?;
        let mut tokens = line.split_whitespace().peekable();
        let mut consumed_any = false;
        if first && has_sender {
            let s = tokens.next()?;
            sender = if kind == DatagramKind::Datagram3 {
                let h = i2p_b64_decode(s).ok()?;
                Sender::Hash(h.try_into().ok()?)
            } else {
                Sender::Destination(Destination::from_b64(s).ok()?)
            };
            consumed_any = true;
        }
        let mut all_kv = true;
        for t in tokens {
            if !parse_port_kv(t, &mut from_port, &mut to_port) {
                all_kv = false;
            }
            consumed_any = true;
        }
        if !all_kv {
            return None;
        }
        if !consumed_any && !first {
            // Blank separator line: payload follows.
            rest = &rest[nl + 1..];
            break;
        }
        rest = &rest[nl + 1..];
        first = false;
        // Continue only if the next line also looks like a header line.
        let next_is_header = rest.starts_with(b"FROM_PORT=")
            || rest.starts_with(b"TO_PORT=")
            || rest.starts_with(b"PROTOCOL=")
            || rest.starts_with(b"\n");
        if !next_is_header {
            break;
        }
    }
    if rest.is_empty() {
        return None;
    }
    Some(ReceivedDatagram {
        sender,
        from_port,
        to_port,
        payload: rest.to_vec(),
    })
}

fn is_header_start(b: &[u8]) -> bool {
    b.starts_with(b"FROM_PORT=") || b.starts_with(b"TO_PORT=") || b.starts_with(b"PROTOCOL=")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::i2p_b64_encode;

    fn dest_b64() -> String {
        let mut d = vec![1u8; 384];
        d.extend_from_slice(&[5, 0, 4, 0, 7, 0, 4]);
        i2p_b64_encode(&d)
    }

    #[test]
    fn repliable_single_line_header() {
        let pkt = format!("{} FROM_PORT=6881 TO_PORT=6882\nd1:ai1ee", dest_b64());
        let d = parse_forwarded(DatagramKind::Repliable, pkt.as_bytes()).unwrap();
        assert!(matches!(d.sender, Sender::Destination(_)));
        assert_eq!((d.from_port, d.to_port), (6881, 6882));
        assert_eq!(d.payload, b"d1:ai1ee");
    }

    #[test]
    fn repliable_multi_line_header_with_blank() {
        let pkt = format!("{}\nFROM_PORT=1\nTO_PORT=2\n\nd1:ai1ee", dest_b64());
        let d = parse_forwarded(DatagramKind::Repliable, pkt.as_bytes()).unwrap();
        assert_eq!((d.from_port, d.to_port), (1, 2));
        assert_eq!(d.payload, b"d1:ai1ee");
    }

    #[test]
    fn raw_with_header() {
        let pkt = b"FROM_PORT=6969 TO_PORT=7000 PROTOCOL=18\n\x00\x00\x00\x01rest";
        let d = parse_forwarded(DatagramKind::Raw, pkt).unwrap();
        assert_eq!(d.sender, Sender::Unknown);
        assert_eq!((d.from_port, d.to_port), (6969, 7000));
        assert_eq!(d.payload, b"\x00\x00\x00\x01rest");
    }

    #[test]
    fn raw_without_header() {
        // i2pd forwards raw datagrams without any header.
        let d = parse_forwarded(DatagramKind::Raw, b"d1:y1:re").unwrap();
        assert_eq!((d.from_port, d.to_port), (0, 0));
        assert_eq!(d.payload, b"d1:y1:re");
        let bin = b"\x00\x00\x00\x01\x12\x34\x56\x78rest";
        assert_eq!(
            parse_forwarded(DatagramKind::Raw, bin).unwrap().payload,
            bin
        );
    }

    #[test]
    fn repliable_without_ports() {
        // i2pd: "<destination>\n<payload>".
        let pkt = format!("{}\nd1:y1:qe", dest_b64());
        let d = parse_forwarded(DatagramKind::Repliable, pkt.as_bytes()).unwrap();
        assert_eq!((d.from_port, d.to_port), (0, 0));
        assert_eq!(d.payload, b"d1:y1:qe");
    }

    #[test]
    fn datagram3_hash_sender() {
        let h = [4u8; 32];
        let pkt = format!("{} FROM_PORT=1 TO_PORT=2\npayload", i2p_b64_encode(&h));
        let d = parse_forwarded(DatagramKind::Datagram3, pkt.as_bytes()).unwrap();
        assert_eq!(d.sender, Sender::Hash(h));
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(parse_forwarded(DatagramKind::Repliable, b"no newline at all").is_none());
        assert!(parse_forwarded(DatagramKind::Repliable, b"notbase64!! X\npay").is_none());
        assert!(parse_forwarded(DatagramKind::Raw, b"FROM_PORT=1\n").is_none());
    }
}
