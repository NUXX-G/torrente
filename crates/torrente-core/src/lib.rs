//! Torrente core: configuration, paths, persistent state and orchestration.
#![forbid(unsafe_code)]

pub mod api;
pub mod config;
pub mod crypto;
pub mod feed;
pub mod fsutil;
pub mod ipc;
pub mod paths;
pub mod quarantine;
pub mod remote;
pub mod scanning;
pub mod scheduler;
pub mod search;
pub mod service;
pub mod state;
pub mod torrents;
pub mod update;
pub mod web;

pub use config::Config;
pub use paths::Paths;
