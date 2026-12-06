//! Torrente core: configuration, paths, persistent state and orchestration.
#![forbid(unsafe_code)]

pub mod config;
pub mod fsutil;
pub mod paths;

pub use config::Config;
pub use paths::Paths;
