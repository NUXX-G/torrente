//! Message Stream Encryption (MSE/PE), the obfuscation every common client speaks on the
//! normal network. A Diffie-Hellman exchange (768-bit group) gives both sides a shared
//! secret; the stream is then RC4-encrypted with keys bound to the torrent's info-hash.
//!
//! It is not authentication: it keeps the content of the transfer (and the info-hash in
//! the handshake) away from anyone watching the line and defeats protocol filtering. Peers
//! still see the address. Used only on the normal network (I2P is already encrypted end to
//! end).

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use num_bigint::BigUint;
use rand::Rng;
use sha1::{Digest, Sha1};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::metainfo::InfoHash;
use crate::transport::BoxStream;

/// The 768-bit prime of the protocol (generator 2).
const P_HEX: &[u8] = b"FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A63A36210000000000090563";
const KEY_LEN: usize = 96;
const MAX_PAD: usize = 512;
const VC: [u8; 8] = [0; 8];
const CRYPTO_PLAIN: u32 = 0x01;
const CRYPTO_RC4: u32 = 0x02;
/// Start of a plain BitTorrent handshake.
pub const PLAIN_HEADER: &[u8; 20] = b"\x13BitTorrent protocol";

/// Whether a peer that cannot encrypt is still accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Policy {
    /// Encrypt whenever the peer can; plain BitTorrent otherwise.
    #[default]
    Prefer,
    /// Encrypted connections only.
    Require,
}

fn prime() -> BigUint {
    BigUint::parse_bytes(P_HEX, 16).expect("valid prime")
}

/// RC4, as MSE uses it (the first 1024 bytes of keystream are thrown away).
#[derive(Clone)]
struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    fn new(key: &[u8]) -> Rc4 {
        let mut s = [0u8; 256];
        for (i, v) in s.iter_mut().enumerate() {
            *v = i as u8;
        }
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, j as usize);
        }
        let mut r = Rc4 { s, i: 0, j: 0 };
        r.apply(&mut [0u8; 1024]);
        r
    }

    fn apply(&mut self, buf: &mut [u8]) {
        for b in buf {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.s[self.i as usize]);
            self.s.swap(self.i as usize, self.j as usize);
            let k =
                self.s[(self.s[self.i as usize].wrapping_add(self.s[self.j as usize])) as usize];
            *b ^= k;
        }
    }
}

fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    let mut h = Sha1::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// 96 bytes, big-endian, left-padded.
fn to_key(n: &BigUint) -> [u8; KEY_LEN] {
    let b = n.to_bytes_be();
    let mut out = [0u8; KEY_LEN];
    out[KEY_LEN - b.len()..].copy_from_slice(&b);
    out
}

struct Dh {
    private: BigUint,
    public: [u8; KEY_LEN],
}

impl Dh {
    fn new() -> Dh {
        let x: [u8; 20] = rand::rng().random();
        let private = BigUint::from_bytes_be(&x);
        let public = to_key(&BigUint::from(2u32).modpow(&private, &prime()));
        Dh { private, public }
    }

    fn shared(&self, other: &[u8; KEY_LEN]) -> io::Result<[u8; KEY_LEN]> {
        let p = prime();
        let y = BigUint::from_bytes_be(other);
        // Degenerate keys (0, 1, p-1, ≥ p) would give a predictable secret.
        if y <= BigUint::from(1u32) || y >= &p - 1u32 {
            return Err(bad("degenerate key"));
        }
        Ok(to_key(&y.modpow(&self.private, &p)))
    }
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("MSE: {what}"))
}

fn padding() -> Vec<u8> {
    let mut r = rand::rng();
    let n = r.random_range(0..=MAX_PAD / 4);
    (0..n).map(|_| r.random()).collect()
}

/// Reads byte by byte until `pattern` appears within `max` bytes (after the other side's
/// random padding). Returns once the pattern has been consumed.
async fn sync(s: &mut BoxStream, pattern: &[u8], max: usize) -> io::Result<()> {
    let mut window: Vec<u8> = Vec::with_capacity(max);
    let mut b = [0u8; 1];
    while window.len() < max {
        s.read_exact(&mut b).await?;
        window.push(b[0]);
        if window.ends_with(pattern) {
            return Ok(());
        }
    }
    Err(bad("no synchronisation"))
}

/// Encrypts the dialing side: returns an encrypted stream (or, under [`Policy::Prefer`], a
/// plain one when the peer selects it).
pub async fn initiate(
    mut s: BoxStream,
    info_hash: &InfoHash,
    policy: Policy,
) -> io::Result<BoxStream> {
    let dh = Dh::new();
    let mut first = dh.public.to_vec();
    first.extend(padding());
    s.write_all(&first).await?;
    let mut yb = [0u8; KEY_LEN];
    s.read_exact(&mut yb).await?;
    let secret = dh.shared(&yb)?;
    let skey = &info_hash.0;
    let mut enc = Rc4::new(&sha1(&[b"keyA", &secret, skey]));
    let mut dec = Rc4::new(&sha1(&[b"keyB", &secret, skey]));

    let req1 = sha1(&[b"req1", &secret]);
    let req2 = sha1(&[b"req2", skey]);
    let req3 = sha1(&[b"req3", &secret]);
    let mut msg = req1.to_vec();
    msg.extend(req2.iter().zip(req3).map(|(a, b)| a ^ b));
    let provide = match policy {
        Policy::Prefer => CRYPTO_RC4 | CRYPTO_PLAIN,
        Policy::Require => CRYPTO_RC4,
    };
    let mut tail = Vec::new();
    tail.extend(VC);
    tail.extend(provide.to_be_bytes());
    tail.extend(0u16.to_be_bytes()); // no PadC
    tail.extend(0u16.to_be_bytes()); // no initial payload
    enc.apply(&mut tail);
    msg.extend(tail);
    s.write_all(&msg).await?;
    s.flush().await?;

    // The answer starts with VC encrypted under keyB: its keystream, since VC is zero.
    let mut vc = VC;
    dec.clone().apply(&mut vc);
    sync(&mut s, &vc, MAX_PAD + VC.len()).await?;
    dec.apply(&mut [0u8; 8]);
    let mut head = [0u8; 6];
    s.read_exact(&mut head).await?;
    dec.apply(&mut head);
    let select = u32::from_be_bytes(head[..4].try_into().expect("4 bytes"));
    let pad_len = u16::from_be_bytes([head[4], head[5]]) as usize;
    if pad_len > MAX_PAD {
        return Err(bad("padding too long"));
    }
    let mut pad = vec![0u8; pad_len];
    s.read_exact(&mut pad).await?;
    dec.apply(&mut pad);
    match select {
        CRYPTO_RC4 => Ok(Box::new(Encrypted::new(s, Some((enc, dec)), Vec::new()))),
        CRYPTO_PLAIN if policy == Policy::Prefer => {
            Ok(Box::new(Encrypted::new(s, None, Vec::new())))
        }
        _ => Err(bad("the peer chose no method we offered")),
    }
}

/// Answers an incoming connection on the normal network. `first` holds the bytes already
/// read (at least the first 20, to tell plain BitTorrent from MSE); `known` finds the
/// torrent whose `SHA1("req2" + info-hash)` the peer sent. Returns the stream, positioned
/// at the BitTorrent handshake, and the torrent agreed on (`None` for plain BitTorrent),
/// which that handshake must name.
pub async fn accept(
    mut s: BoxStream,
    first: [u8; 20],
    known: impl Fn(&[u8; 20]) -> Option<InfoHash>,
    policy: Policy,
) -> io::Result<(BoxStream, Option<InfoHash>)> {
    if &first == PLAIN_HEADER {
        if policy == Policy::Require {
            return Err(bad("plain connections are refused"));
        }
        return Ok((Box::new(Encrypted::new(s, None, first.to_vec())), None));
    }
    let mut ya = [0u8; KEY_LEN];
    ya[..20].copy_from_slice(&first);
    s.read_exact(&mut ya[20..]).await?;
    let dh = Dh::new();
    let secret = dh.shared(&ya)?;
    let mut reply = dh.public.to_vec();
    reply.extend(padding());
    s.write_all(&reply).await?;
    s.flush().await?;

    let req1 = sha1(&[b"req1", &secret]);
    sync(&mut s, &req1, MAX_PAD + req1.len()).await?;
    let mut x = [0u8; 20];
    s.read_exact(&mut x).await?;
    let req3 = sha1(&[b"req3", &secret]);
    let mut req2 = [0u8; 20];
    for i in 0..20 {
        req2[i] = x[i] ^ req3[i];
    }
    let info_hash = known(&req2).ok_or_else(|| bad("unknown torrent"))?;
    let skey = &info_hash.0;
    let mut dec = Rc4::new(&sha1(&[b"keyA", &secret, skey]));
    let mut enc = Rc4::new(&sha1(&[b"keyB", &secret, skey]));

    let mut head = [0u8; 14];
    s.read_exact(&mut head).await?;
    dec.apply(&mut head);
    if head[..8] != VC {
        return Err(bad("bad verification"));
    }
    let provide = u32::from_be_bytes(head[8..12].try_into().expect("4 bytes"));
    let pad_len = u16::from_be_bytes([head[12], head[13]]) as usize;
    if pad_len > MAX_PAD {
        return Err(bad("padding too long"));
    }
    let mut pad = vec![0u8; pad_len + 2];
    s.read_exact(&mut pad).await?;
    dec.apply(&mut pad);
    let ia_len = u16::from_be_bytes([pad[pad_len], pad[pad_len + 1]]) as usize;
    if ia_len > 68 * 2 {
        return Err(bad("initial payload too long"));
    }
    let mut ia = vec![0u8; ia_len];
    s.read_exact(&mut ia).await?;
    dec.apply(&mut ia);

    let select = if provide & CRYPTO_RC4 != 0 {
        CRYPTO_RC4
    } else if provide & CRYPTO_PLAIN != 0 && policy == Policy::Prefer {
        CRYPTO_PLAIN
    } else {
        return Err(bad("no acceptable method offered"));
    };
    let mut answer = Vec::new();
    answer.extend(VC);
    answer.extend(select.to_be_bytes());
    answer.extend(0u16.to_be_bytes()); // no PadD
    enc.apply(&mut answer);
    s.write_all(&answer).await?;
    s.flush().await?;
    let keys = (select == CRYPTO_RC4).then_some((enc, dec));
    Ok((Box::new(Encrypted::new(s, keys, ia)), Some(info_hash)))
}

/// SHA1("req2" + info-hash): what an incoming MSE handshake carries to name its torrent.
pub fn req2_hash(info_hash: &InfoHash) -> [u8; 20] {
    sha1(&[b"req2", &info_hash.0])
}

/// A stream after the MSE handshake: RC4 both ways (or plain), with bytes already received
/// (`prefix`, plain text) delivered first.
struct Encrypted {
    inner: BoxStream,
    keys: Option<(Rc4, Rc4)>,
    prefix: Vec<u8>,
    pending: Vec<u8>,
}

impl Encrypted {
    fn new(inner: BoxStream, keys: Option<(Rc4, Rc4)>, prefix: Vec<u8>) -> Encrypted {
        Encrypted {
            inner,
            keys,
            prefix,
            pending: Vec::new(),
        }
    }

    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while !self.pending.is_empty() {
            match Pin::new(&mut self.inner).poll_write(cx, &self.pending) {
                Poll::Ready(Ok(0)) => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                Poll::Ready(Ok(n)) => {
                    self.pending.drain(..n);
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for Encrypted {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.prefix.is_empty() {
            let n = self.prefix.len().min(buf.remaining());
            buf.put_slice(&self.prefix[..n]);
            self.prefix.drain(..n);
            return Poll::Ready(Ok(()));
        }
        let before = buf.filled().len();
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                if let Some((_, dec)) = this.keys.as_mut() {
                    dec.apply(&mut buf.filled_mut()[before..]);
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

impl AsyncWrite for Encrypted {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if this.keys.is_none() && this.pending.is_empty() {
            return Pin::new(&mut this.inner).poll_write(cx, buf);
        }
        // Earlier bytes first; the keystream advances only for bytes accepted here.
        match this.drain(cx) {
            Poll::Ready(Ok(())) => {}
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Pending => return Poll::Pending,
        }
        let mut data = buf.to_vec();
        if let Some((enc, _)) = this.keys.as_mut() {
            enc.apply(&mut data);
        }
        this.pending = data;
        if let Poll::Ready(Err(e)) = this.drain(cx) {
            return Poll::Ready(Err(e));
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.drain(cx) {
            Poll::Ready(Ok(())) => Pin::new(&mut self.inner).poll_flush(cx),
            other => other,
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.drain(cx) {
            Poll::Ready(Ok(())) => Pin::new(&mut self.inner).poll_shutdown(cx),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (BoxStream, BoxStream) {
        let (a, b) = tokio::io::duplex(64 * 1024);
        (Box::new(a), Box::new(b))
    }

    async fn first20(s: &mut BoxStream) -> [u8; 20] {
        let mut f = [0u8; 20];
        s.read_exact(&mut f).await.unwrap();
        f
    }

    #[test]
    fn rc4_known_vector() {
        // RFC 6229 key "Key" without the 1024-byte drop: check against plain RC4.
        let mut r = Rc4 {
            s: {
                let mut s = [0u8; 256];
                for (i, v) in s.iter_mut().enumerate() {
                    *v = i as u8;
                }
                let key = b"Key";
                let mut j = 0u8;
                for i in 0..256 {
                    j = j.wrapping_add(s[i]).wrapping_add(key[i % 3]);
                    s.swap(i, j as usize);
                }
                s
            },
            i: 0,
            j: 0,
        };
        let mut b = *b"Plaintext";
        r.apply(&mut b);
        assert_eq!(b, [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]);
    }

    async fn roundtrip(a_policy: Policy, b_policy: Policy) -> io::Result<()> {
        let hash = InfoHash([7; 20]);
        let other = InfoHash([8; 20]);
        let (a, mut b) = pair();
        let server = tokio::spawn(async move {
            let f = first20(&mut b).await;
            let known = |r: &[u8; 20]| [hash, other].into_iter().find(|h| &req2_hash(h) == r);
            let mut s = accept(b, f, known, b_policy).await?.0;
            let mut got = [0u8; 5];
            s.read_exact(&mut got).await?;
            assert_eq!(&got, b"hello");
            s.write_all(b"world").await?;
            s.flush().await?;
            Ok::<_, io::Error>(())
        });
        let mut s = initiate(a, &hash, a_policy).await?;
        s.write_all(b"hello").await?;
        s.flush().await?;
        let mut got = [0u8; 5];
        s.read_exact(&mut got).await?;
        assert_eq!(&got, b"world");
        server.await.unwrap()
    }

    #[tokio::test]
    async fn encrypted_both_ways() {
        roundtrip(Policy::Prefer, Policy::Prefer).await.unwrap();
        roundtrip(Policy::Require, Policy::Prefer).await.unwrap();
        roundtrip(Policy::Prefer, Policy::Require).await.unwrap();
    }

    #[tokio::test]
    async fn the_wire_carries_no_plain_text() {
        let hash = InfoHash([9; 20]);
        let (a, b) = pair();
        // A relay that records what crosses it.
        let (relay_a, relay_b) = pair();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let rec = seen.clone();
        tokio::spawn(async move {
            let (mut ar, mut aw) = tokio::io::split(relay_b);
            let (mut br, mut bw) = tokio::io::split(b);
            let rec2 = rec.clone();
            let up = async move {
                let mut buf = [0u8; 4096];
                loop {
                    let n = ar.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    rec.lock().unwrap().extend_from_slice(&buf[..n]);
                    if bw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            };
            let down = async move {
                let mut buf = [0u8; 4096];
                loop {
                    let n = br.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    rec2.lock().unwrap().extend_from_slice(&buf[..n]);
                    if aw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            };
            tokio::join!(up, down);
        });
        let server = tokio::spawn(async move {
            let mut b: BoxStream = Box::new(a);
            let f = first20(&mut b).await;
            let mut s = accept(
                b,
                f,
                |r| (r == &req2_hash(&hash)).then_some(hash),
                Policy::Prefer,
            )
            .await
            .unwrap()
            .0;
            let mut got = [0u8; 68];
            s.read_exact(&mut got).await.unwrap();
            got
        });
        let mut s = initiate(relay_a, &hash, Policy::Prefer).await.unwrap();
        let hs = crate::wire::Handshake {
            reserved: [0; 8],
            info_hash: hash,
            peer_id: [b'P'; 20],
        };
        s.write_all(&hs.encode()).await.unwrap();
        s.flush().await.unwrap();
        assert_eq!(server.await.unwrap(), hs.encode());
        let wire = seen.lock().unwrap().clone();
        assert!(!wire.windows(19).any(|w| w == &b"BitTorrent protocol"[..]));
        assert!(!wire.windows(20).any(|w| w == hash.0));
    }

    #[tokio::test]
    async fn plain_handshakes_follow_the_policy() {
        let (mut a, mut b) = pair();
        a.write_all(PLAIN_HEADER).await.unwrap();
        a.write_all(&[1, 2, 3]).await.unwrap();
        let f = first20(&mut b).await;
        let mut s = accept(b, f, |_| None, Policy::Prefer).await.unwrap().0;
        let mut got = [0u8; 23];
        s.read_exact(&mut got).await.unwrap();
        assert_eq!(&got[..20], PLAIN_HEADER);
        assert_eq!(&got[20..], &[1, 2, 3]);

        let (_, mut b) = {
            let (mut a, b) = pair();
            a.write_all(PLAIN_HEADER).await.unwrap();
            (a, b)
        };
        let f = first20(&mut b).await;
        assert!(accept(b, f, |_| None, Policy::Require).await.is_err());
    }

    #[tokio::test]
    async fn unknown_torrents_and_mute_peers_fail() {
        let (a, mut b) = pair();
        let server = tokio::spawn(async move {
            let f = first20(&mut b).await;
            accept(b, f, |_| None, Policy::Prefer).await.map(|_| ())
        });
        let r = initiate(a, &InfoHash([1; 20]), Policy::Prefer).await;
        assert!(server.await.unwrap().is_err());
        assert!(r.is_err());
    }
}
