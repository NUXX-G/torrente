//! SAM v3.3 client for the I2P network.
//!
//! Implements the subset of the SAM bridge protocol that Torrente needs: a single
//! long-lived session (STREAM or PRIMARY with subsessions), outgoing and incoming
//! streams, repliable and raw datagrams, naming lookups and destination generation.
//!
//! Reference: <https://i2p.net/en/docs/api/samv3>. Nothing in this crate ever talks to
//! anything but the local SAM bridge, and it never resolves internet DNS names.
#![forbid(unsafe_code)]

mod datagram;
mod encoding;
mod error;
mod proto;
mod session;

pub use datagram::{DatagramKind, DatagramSocket, ReceivedDatagram, Sender, MAX_DATAGRAM};
pub use encoding::{
    b32_address, b32_to_hash, i2p_b64_decode, i2p_b64_encode, is_i2p_host, Destination, PrivateKey,
};
pub use error::{Error, Result};
pub use proto::{parse_reply, quote_value, Reply};
pub use session::{
    dest_generate, naming_lookup, probe, AcceptedStream, SamConfig, SamStream, Session,
    SessionOptions, SessionState, SessionStyle, TunnelSettings,
};
