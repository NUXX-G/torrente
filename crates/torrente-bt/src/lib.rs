//! BitTorrent engine for Torrente.
//!
//! The engine is transport-agnostic ([`transport::Transport`]): in production it runs over
//! SAM streams on I2P, in tests over an in-memory network. It never opens sockets, never
//! resolves DNS and ignores every tracker or peer that is not an I2P destination.
#![forbid(unsafe_code)]
pub mod bencode;
pub mod create;
pub mod dht;
pub mod engine;
pub mod ext;
pub mod magnet;
pub mod metainfo;
pub mod pathsafe;
pub mod peer;
pub mod pieces;
pub mod ratelimit;
pub mod resume;
pub mod storage;
pub mod torrent;
pub mod tracker;
pub mod transport;
pub mod udp_tracker;
pub mod wire;

pub use engine::{
    AddOptions, Engine, EngineError, EngineEvent, EngineSettings, LimitAction, Source,
};
pub use magnet::{random_peer_id, Magnet};
pub use metainfo::{InfoHash, Metainfo};
pub use torrent::{
    FileDetail, FilePriority, PeerDetail, PeerSource, ResumeData, TorrentDetail, TorrentSnapshot,
    TorrentState, TrackerDetail,
};
pub use transport::{OfflineTransport, PeerAddr, SamTransport, Transport};
