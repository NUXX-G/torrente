//! BitTorrent engine for Torrente.
//!
//! The engine is transport-agnostic ([`transport::Transport`]): it runs over SAM streams on
//! I2P, over TCP on the normal network ([`clear`]) and, in tests, over an in-memory network.
//! Every torrent uses exactly one network at a time; peers, trackers and identities of the
//! two networks are never mixed.
#![forbid(unsafe_code)]
pub mod bencode;
pub mod clear;
pub mod clear_dht;
pub mod create;
pub mod dht;
pub mod engine;
pub mod ext;
pub mod magnet;
pub mod metainfo;
pub mod mse;
pub mod pathsafe;
pub mod peer;
pub mod pieces;
pub mod ratelimit;
pub mod resume;
pub mod storage;
pub mod tls;
pub mod torrent;
pub mod tracker;
pub mod transport;
pub mod udp_clear;
pub mod udp_tracker;
pub mod wire;

pub use clear::{ClearOptions, ClearTransport, Route, TcpConnector};
pub use engine::{
    AddOptions, Engine, EngineError, EngineEvent, EngineSettings, LimitAction, Source,
};
pub use magnet::{random_peer_id, Magnet};
pub use metainfo::{InfoHash, Metainfo};
pub use torrent::{
    FileDetail, FilePriority, PeerDetail, PeerSource, ResumeData, TorrentDetail, TorrentSnapshot,
    TorrentState, TrackerDetail,
};
pub use transport::{Network, OfflineTransport, PeerAddr, SamTransport, Transport};
