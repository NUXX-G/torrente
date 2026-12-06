//! Antimalware analysis of downloaded files.
//!
//! A file is hashed once (SHA-256, SHA-1, MD5), checked by type (always, no network) and then
//! passed to the enabled engines: local ones first (ClamAV), then online lookups **by hash
//! only** — a file is never uploaded anywhere, and there is no option to do so.
//!
//! Verdicts: CLEAN (analysed, nothing found), UNKNOWN (no data — *not* the same as clean),
//! SUSPICIOUS, MALICIOUS or ERROR.

#![forbid(unsafe_code)]

pub mod clamav;
pub mod engine;
pub mod filetype;
pub mod hash;
pub mod online;

pub use engine::{combine, EngineResult, ScanEngine};
pub use filetype::{inspect, Finding, TorrentKind};
pub use hash::{hash_file, Hashes};

use serde::{Deserialize, Serialize};

/// Outcome for one file (or one engine's opinion on it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", content = "detail", rename_all = "lowercase")]
pub enum Verdict {
    /// Analysed, no detections.
    Clean,
    /// Nobody knows this file. Not the same as clean.
    Unknown,
    /// Something looks wrong (dangerous type, misleading name, a minority of detections).
    Suspicious(String),
    /// Detected as malware.
    Malicious(String),
    /// The analysis failed (engine missing, network/Tor down, quota…).
    Error(String),
}

impl Verdict {
    /// Severity order used when combining: higher is worse.
    pub fn severity(&self) -> u8 {
        match self {
            Verdict::Clean => 0,
            Verdict::Unknown => 1,
            Verdict::Error(_) => 2,
            Verdict::Suspicious(_) => 3,
            Verdict::Malicious(_) => 4,
        }
    }

    /// Whether the file may leave quarantine without the user's explicit confirmation.
    pub fn releasable(&self, confirm_unknown: bool) -> bool {
        match self {
            Verdict::Clean => true,
            Verdict::Unknown => !confirm_unknown,
            _ => false,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Verdict::Clean => "clean",
            Verdict::Unknown => "unknown",
            Verdict::Suspicious(_) => "suspicious",
            Verdict::Malicious(_) => "malicious",
            Verdict::Error(_) => "error",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Verdict::Suspicious(d) | Verdict::Malicious(d) | Verdict::Error(d) => Some(d),
            _ => None,
        }
    }
}

/// Everything known about one analysed file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileReport {
    /// Path relative to the torrent's folder.
    pub path: std::path::PathBuf,
    pub size: u64,
    pub hashes: Hashes,
    pub findings: Vec<Finding>,
    pub engines: Vec<EngineResult>,
    pub verdict: Verdict,
    /// Analysed before the file was complete (a skipped file with some data): analysed
    /// again once it completes.
    #[serde(default)]
    pub partial: bool,
}
