//! Torrente core: configuration, paths, persistent state and orchestration.
#![forbid(unsafe_code)]

pub mod api;
pub mod config;
pub mod fsutil;
pub mod paths;
pub mod service;
pub mod state;
pub mod torrents;

pub use config::Config;
pub use paths::Paths;
