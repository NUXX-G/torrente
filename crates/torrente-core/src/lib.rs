//! Torrente core: configuration, paths, persistent state and orchestration.
#![forbid(unsafe_code)]

pub mod api;
pub mod config;
pub mod crypto;
pub mod fsutil;
pub mod ipc;
pub mod paths;
pub mod quarantine;
pub mod scanning;
pub mod service;
pub mod state;
pub mod torrents;

pub use config::Config;
pub use paths::Paths;
