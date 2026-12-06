//! Peer wire protocol (BEP 3) and extension protocol framing (BEP 10).

use bytes::{Buf, BufMut, Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::metainfo::InfoHash;

pub const PROTOCOL: &[u8; 19] = b"BitTorrent protocol";
pub const BLOCK_SIZE: u32 = 16 * 1024;
/// Largest message we accept: a 16 KiB block or a bitfield for 8M pieces, plus slack.
pub const MAX_MESSAGE: usize = 1024 * 1024 + 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handshake {
    pub reserved: [u8; 8],
    pub info_hash: InfoHash,
    pub peer_id: [u8; 20],
}

impl Handshake {
    pub fn new(info_hash: InfoHash, peer_id: [u8; 20]) -> Self {
        let mut reserved = [0u8; 8];
        reserved[5] |= 0x10; // BEP 10 extension protocol
        Handshake {
            reserved,
            info_hash,
            peer_id,
        }
    }

    pub fn supports_extensions(&self) -> bool {
        self.reserved[5] & 0x10 != 0
    }

    pub fn encode(&self) -> [u8; 68] {
        let mut b = [0u8; 68];
        b[0] = 19;
        b[1..20].copy_from_slice(PROTOCOL);
        b[20..28].copy_from_slice(&self.reserved);
        b[28..48].copy_from_slice(&self.info_hash.0);
        b[48..68].copy_from_slice(&self.peer_id);
        b
    }

    pub fn decode(b: &[u8; 68]) -> Option<Handshake> {
        if b[0] != 19 || &b[1..20] != PROTOCOL {
            return None;
        }
        Some(Handshake {
            reserved: b[20..28].try_into().ok()?,
            info_hash: InfoHash(b[28..48].try_into().ok()?),
            peer_id: b[48..68].try_into().ok()?,
        })
    }
}

pub async fn write_handshake<W: AsyncWrite + Unpin>(
    w: &mut W,
    h: &Handshake,
) -> std::io::Result<()> {
    w.write_all(&h.encode()).await?;
    w.flush().await
}

pub async fn read_handshake<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Handshake> {
    let mut b = [0u8; 68];
    r.read_exact(&mut b).await?;
    Handshake::decode(&b)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad handshake"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    KeepAlive,
    Choke,
    Unchoke,
    Interested,
    NotInterested,
    Have(u32),
    Bitfield(Bytes),
    Request {
        index: u32,
        begin: u32,
        length: u32,
    },
    Piece {
        index: u32,
        begin: u32,
        data: Bytes,
    },
    Cancel {
        index: u32,
        begin: u32,
        length: u32,
    },
    /// DHT port (BEP 5). Ignored on I2P (DHT ports travel in the i2p_dht extension).
    Port(u16),
    Extended {
        id: u8,
        payload: Bytes,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum WireError {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("message too large ({0} bytes)")]
    TooLarge(usize),
    #[error("malformed message id {0}")]
    Malformed(u8),
    #[error("unknown message id {0}")]
    Unknown(u8),
}

impl Message {
    pub fn encode_into(&self, out: &mut BytesMut) {
        let fixed = |out: &mut BytesMut, id: u8, len: u32| {
            out.put_u32(len);
            out.put_u8(id);
        };
        match self {
            Message::KeepAlive => out.put_u32(0),
            Message::Choke => fixed(out, 0, 1),
            Message::Unchoke => fixed(out, 1, 1),
            Message::Interested => fixed(out, 2, 1),
            Message::NotInterested => fixed(out, 3, 1),
            Message::Have(i) => {
                fixed(out, 4, 5);
                out.put_u32(*i);
            }
            Message::Bitfield(b) => {
                fixed(out, 5, 1 + b.len() as u32);
                out.put_slice(b);
            }
            Message::Request {
                index,
                begin,
                length,
            } => {
                fixed(out, 6, 13);
                out.put_u32(*index);
                out.put_u32(*begin);
                out.put_u32(*length);
            }
            Message::Piece { index, begin, data } => {
                fixed(out, 7, 9 + data.len() as u32);
                out.put_u32(*index);
                out.put_u32(*begin);
                out.put_slice(data);
            }
            Message::Cancel {
                index,
                begin,
                length,
            } => {
                fixed(out, 8, 13);
                out.put_u32(*index);
                out.put_u32(*begin);
                out.put_u32(*length);
            }
            Message::Port(p) => {
                fixed(out, 9, 3);
                out.put_u16(*p);
            }
            Message::Extended { id, payload } => {
                fixed(out, 20, 2 + payload.len() as u32);
                out.put_u8(*id);
                out.put_slice(payload);
            }
        }
    }

    pub fn encode(&self) -> Bytes {
        let mut b = BytesMut::new();
        self.encode_into(&mut b);
        b.freeze()
    }

    /// Decodes a message body (without the 4-byte length prefix).
    pub fn decode(mut body: Bytes) -> Result<Message, WireError> {
        if body.is_empty() {
            return Ok(Message::KeepAlive);
        }
        let id = body.get_u8();
        let need = |body: &Bytes, n: usize| {
            if body.len() == n {
                Ok(())
            } else {
                Err(WireError::Malformed(id))
            }
        };
        Ok(match id {
            0 => {
                need(&body, 0)?;
                Message::Choke
            }
            1 => {
                need(&body, 0)?;
                Message::Unchoke
            }
            2 => {
                need(&body, 0)?;
                Message::Interested
            }
            3 => {
                need(&body, 0)?;
                Message::NotInterested
            }
            4 => {
                need(&body, 4)?;
                Message::Have(body.get_u32())
            }
            5 => Message::Bitfield(body),
            6 | 8 => {
                need(&body, 12)?;
                let (index, begin, length) = (body.get_u32(), body.get_u32(), body.get_u32());
                if id == 6 {
                    Message::Request {
                        index,
                        begin,
                        length,
                    }
                } else {
                    Message::Cancel {
                        index,
                        begin,
                        length,
                    }
                }
            }
            7 => {
                if body.len() < 8 {
                    return Err(WireError::Malformed(id));
                }
                let index = body.get_u32();
                let begin = body.get_u32();
                Message::Piece {
                    index,
                    begin,
                    data: body,
                }
            }
            9 => {
                need(&body, 2)?;
                Message::Port(body.get_u16())
            }
            20 => {
                if body.is_empty() {
                    return Err(WireError::Malformed(id));
                }
                let ext = body.get_u8();
                Message::Extended {
                    id: ext,
                    payload: body,
                }
            }
            other => return Err(WireError::Unknown(other)),
        })
    }
}

/// Reads one length-prefixed message, enforcing [`MAX_MESSAGE`].
pub async fn read_message<R: AsyncRead + Unpin>(r: &mut R) -> Result<Message, WireError> {
    let len = r.read_u32().await? as usize;
    if len > MAX_MESSAGE {
        return Err(WireError::TooLarge(len));
    }
    let mut buf = BytesMut::zeroed(len);
    r.read_exact(&mut buf).await?;
    Message::decode(buf.freeze())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_roundtrip() {
        let h = Handshake::new(InfoHash([1; 20]), [2; 20]);
        assert!(h.supports_extensions());
        assert_eq!(Handshake::decode(&h.encode()), Some(h));
        let mut bad = h.encode();
        bad[3] = b'x';
        assert_eq!(Handshake::decode(&bad), None);
    }

    #[tokio::test]
    async fn message_roundtrip() {
        let msgs = vec![
            Message::KeepAlive,
            Message::Choke,
            Message::Unchoke,
            Message::Interested,
            Message::NotInterested,
            Message::Have(42),
            Message::Bitfield(Bytes::from_static(&[0xff, 0x80])),
            Message::Request {
                index: 1,
                begin: 16384,
                length: 16384,
            },
            Message::Piece {
                index: 3,
                begin: 0,
                data: Bytes::from_static(b"data"),
            },
            Message::Cancel {
                index: 1,
                begin: 0,
                length: 5,
            },
            Message::Port(6881),
            Message::Extended {
                id: 0,
                payload: Bytes::from_static(b"d1:md11:ut_metadatai1eee"),
            },
        ];
        let mut buf = BytesMut::new();
        for m in &msgs {
            m.encode_into(&mut buf);
        }
        let mut r = &buf[..];
        for m in &msgs {
            assert_eq!(&read_message(&mut r).await.unwrap(), m);
        }
    }

    #[tokio::test]
    async fn rejects_oversized_and_malformed() {
        let mut big = BytesMut::new();
        big.put_u32(MAX_MESSAGE as u32 + 1);
        assert!(matches!(
            read_message(&mut &big[..]).await,
            Err(WireError::TooLarge(_))
        ));
        let bad = [0u8, 0, 0, 2, 4, 1]; // HAVE with 1 byte
        assert!(matches!(
            read_message(&mut &bad[..]).await,
            Err(WireError::Malformed(4))
        ));
        let unknown = [0u8, 0, 0, 1, 99];
        assert!(matches!(
            read_message(&mut &unknown[..]).await,
            Err(WireError::Unknown(99))
        ));
    }
}
