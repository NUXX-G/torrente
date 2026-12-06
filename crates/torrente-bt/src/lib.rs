//! BitTorrent engine for Torrente.
//!
//! The engine is transport-agnostic ([`transport::Transport`]): in production it runs over
//! SAM streams on I2P, in tests over an in-memory network. It never opens sockets, never
//! resolves DNS and ignores every tracker or peer that is not an I2P destination.
#![forbid(unsafe_code)]

pub mod bencode;
pub mod magnet;
pub mod metainfo;
pub mod pathsafe;
pub mod pieces;
pub mod storage;
pub mod tracker;
pub mod transport;
pub mod wire;

pub use magnet::{random_peer_id, Magnet};
pub use metainfo::{InfoHash, Metainfo};
pub use transport::{PeerAddr, SamTransport, Transport};
