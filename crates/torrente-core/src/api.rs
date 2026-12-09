//! The control API shared by the TUI, the command-line subcommands and the local IPC
//! channel. Everything here is plain serialisable data.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use torrente_bt::{FilePriority, TorrentDetail, TorrentSnapshot, TorrentState};

/// Error returned by API calls (already user-readable).
#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
#[error("{0}")]
pub struct ApiError(pub String);

impl ApiError {
    pub fn new(e: impl std::fmt::Display) -> Self {
        ApiError(e.to_string())
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// A change of the privacy settings that need a new I2P session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyChange {
    pub profile: Option<crate::config::TunnelProfile>,
    pub identity: Option<crate::config::IdentityMode>,
    /// Throw away the persistent identity and create a new address.
    pub regenerate_identity: bool,
}

/// Makes text from the network safe to print: control characters (terminal escape
/// sequences, C1 controls) and bidirectional overrides (text spoofing) become U+FFFD.
pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            let bidi = matches!(
                c,
                '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
            );
            if c.is_control() || bidi {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

fn clean_path(p: &std::path::Path) -> PathBuf {
    PathBuf::from(clean(&p.to_string_lossy()))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    FetchingMetadata,
    Checking,
    Downloading,
    Seeding,
    Completed,
    Paused,
    Queued,
    Blocked,
    Error,
}

impl State {
    pub fn key(self) -> &'static str {
        match self {
            State::FetchingMetadata => "state.metadata",
            State::Checking => "state.checking",
            State::Downloading => "state.downloading",
            State::Seeding => "state.seeding",
            State::Completed => "state.completed",
            State::Paused => "state.paused",
            State::Queued => "state.queued",
            State::Blocked => "state.blocked",
            State::Error => "state.error",
        }
    }
}

/// One row of the torrent list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TorrentInfo {
    /// Info-hash, hex.
    pub id: String,
    pub name: String,
    pub state: State,
    /// Recheck progress or error text.
    pub state_detail: Option<String>,
    pub size: u64,
    pub total_size: u64,
    pub have: u64,
    pub progress: f64,
    pub downloaded: u64,
    pub uploaded: u64,
    pub down_rate: u64,
    pub up_rate: u64,
    pub peers: u32,
    pub seeds: u32,
    pub known_peers: u32,
    pub eta_secs: Option<u64>,
    pub ratio: f64,
    pub sequential: bool,
    pub save_dir: PathBuf,
    pub private: bool,
    pub added_at: u64,
    pub completed_at: Option<u64>,
    pub down_limit: u64,
    pub up_limit: u64,
    pub files: usize,
    /// Antimalware verdict (phase 8); `None` until scanned.
    pub verdict: Option<String>,
    /// Paused until the user picks which files to download.
    #[serde(default)]
    pub awaiting_files: bool,
    /// Seconds spent looking for peers without finding any on I2P (`None` once one is
    /// known, or while paused / blocked). Front-ends warn after a minute.
    #[serde(default)]
    pub no_peers_secs: Option<u64>,
    /// The network the torrent uses.
    #[serde(default)]
    pub network: Net,
}

impl From<&TorrentSnapshot> for TorrentInfo {
    fn from(s: &TorrentSnapshot) -> Self {
        let (state, state_detail) = match &s.state {
            TorrentState::FetchingMetadata => (State::FetchingMetadata, None),
            TorrentState::Checking(p) => (State::Checking, Some(format!("{:.0}%", p * 100.0))),
            TorrentState::Downloading => (State::Downloading, None),
            TorrentState::Seeding => (State::Seeding, None),
            TorrentState::Completed => (State::Completed, None),
            TorrentState::Paused => (State::Paused, None),
            TorrentState::Queued => (State::Queued, None),
            TorrentState::Blocked => (State::Blocked, None),
            TorrentState::Error(e) => (State::Error, Some(clean(e))),
        };
        TorrentInfo {
            id: s.id.to_hex(),
            name: clean(&s.name),
            state,
            state_detail,
            size: s.wanted_size,
            total_size: s.total_size,
            have: s.have_bytes,
            progress: s.progress,
            downloaded: s.downloaded,
            uploaded: s.uploaded,
            down_rate: s.down_rate,
            up_rate: s.up_rate,
            peers: s.peers,
            seeds: s.seeds,
            known_peers: s.known_peers,
            eta_secs: s.eta.map(|d| d.as_secs()),
            ratio: s.ratio,
            sequential: s.sequential,
            save_dir: s.save_dir.clone(),
            private: s.private,
            added_at: s.added_at,
            completed_at: s.completed_at,
            down_limit: s.down_limit,
            up_limit: s.up_limit,
            files: s.num_files,
            verdict: None,
            awaiting_files: s.awaiting_files,
            no_peers_secs: s.lonely.map(|d| d.as_secs()),
            network: s.network.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Skip,
    Normal,
    High,
}

impl From<FilePriority> for Priority {
    fn from(p: FilePriority) -> Self {
        match p {
            FilePriority::Skip => Priority::Skip,
            FilePriority::Normal => Priority::Normal,
            FilePriority::High => Priority::High,
        }
    }
}

impl From<Priority> for FilePriority {
    fn from(p: Priority) -> Self {
        match p {
            Priority::Skip => FilePriority::Skip,
            Priority::Normal => FilePriority::Normal,
            Priority::High => FilePriority::High,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileInfo {
    pub path: PathBuf,
    pub size: u64,
    pub done: u64,
    pub priority: Priority,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PeerInfo {
    /// Short b32 address.
    pub addr: String,
    pub source: String,
    pub outgoing: bool,
    pub progress: f64,
    pub down_rate: u64,
    pub up_rate: u64,
    pub downloaded: u64,
    pub uploaded: u64,
    pub rtt_ms: u64,
    pub queue: u32,
    pub flags: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackerInfo {
    pub url: String,
    pub status: String,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub peers: usize,
    pub next_announce_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Detail {
    pub info: TorrentInfo,
    pub files: Vec<FileInfo>,
    pub peers: Vec<PeerInfo>,
    pub trackers: Vec<TrackerInfo>,
    pub piece_length: u64,
    pub num_pieces: u32,
    /// Bitfield of verified pieces.
    pub have: Vec<u8>,
    pub availability: Vec<u16>,
    pub comment: Option<String>,
    pub magnet: String,
    pub hash_fails: u32,
    pub wasted: u64,
}

impl From<&TorrentDetail> for Detail {
    fn from(d: &TorrentDetail) -> Self {
        Detail {
            info: TorrentInfo::from(&d.snapshot),
            files: d
                .files
                .iter()
                .map(|f| FileInfo {
                    path: clean_path(&f.path),
                    size: f.size,
                    done: f.done,
                    priority: f.priority.into(),
                })
                .collect(),
            peers: d
                .peers
                .iter()
                .map(|p| PeerInfo {
                    addr: clean(&p.addr.chars().take(16).collect::<String>()),
                    source: p.source.label().to_owned(),
                    outgoing: p.outgoing,
                    progress: p.progress,
                    down_rate: p.down_rate,
                    up_rate: p.up_rate,
                    downloaded: p.downloaded,
                    uploaded: p.uploaded,
                    rtt_ms: p.rtt_ms,
                    queue: p.queue,
                    flags: p.flags.clone(),
                })
                .collect(),
            trackers: d
                .trackers
                .iter()
                .map(|t| TrackerInfo {
                    url: clean(&t.url),
                    status: clean(&t.status),
                    seeders: t.seeders,
                    leechers: t.leechers,
                    peers: t.last_peers,
                    next_announce_secs: t.next_announce.map(|d| d.as_secs()),
                })
                .collect(),
            piece_length: d.piece_length,
            num_pieces: d.num_pieces,
            have: d.have.clone(),
            availability: d.availability.clone(),
            comment: d.comment.as_deref().map(clean),
            magnet: clean(&d.magnet),
            hash_fails: d.hash_fails,
            wasted: d.wasted,
        }
    }
}

/// Health of the I2P side, as shown in the status bar.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RouterState {
    Starting,
    Integrating,
    Ready,
    Degraded,
    Down,
}

impl RouterState {
    pub fn key(self) -> &'static str {
        match self {
            RouterState::Starting => "router.starting",
            RouterState::Integrating => "router.integrating",
            RouterState::Ready => "router.ready",
            RouterState::Degraded => "router.degraded",
            RouterState::Down => "router.down",
        }
    }
}

impl From<torrente_i2pd::RouterStatus> for RouterState {
    fn from(s: torrente_i2pd::RouterStatus) -> Self {
        use torrente_i2pd::RouterStatus as R;
        match s {
            R::Starting => RouterState::Starting,
            R::Integrating => RouterState::Integrating,
            R::Ready => RouterState::Ready,
            R::Degraded => RouterState::Degraded,
            R::Down => RouterState::Down,
        }
    }
}

/// Global status (status bar, `torrente status`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Status {
    pub version: String,
    pub router: RouterState,
    /// "bundled" or "external".
    pub router_mode: String,
    /// Last error from the router/session layer, with help text.
    pub router_error: Option<String>,
    /// `true` while the kill switch holds all traffic.
    pub kill_switch_engaged: bool,
    /// Tunnel profile name: max, balanced, fast, custom.
    pub tunnel_profile: String,
    /// Hops (in, out).
    pub hops: (u8, u8),
    /// "ephemeral" or "persistent".
    pub identity: String,
    /// Our short b32 address while a session exists.
    pub address: Option<String>,
    pub down_rate: u64,
    pub up_rate: u64,
    pub down_limit: u64,
    pub up_limit: u64,
    pub torrents: usize,
    pub active: usize,
    /// Connected peers over all torrents.
    #[serde(default)]
    pub peers: u32,
    /// Mean round trip to peers, in ms (tunnel latency of both ends), when measured.
    #[serde(default)]
    pub latency_ms: Option<u64>,
    /// The local state is encrypted with a password.
    #[serde(default)]
    pub state_encrypted: bool,
    /// Torrents held in quarantine waiting for a decision (alert).
    #[serde(default)]
    pub quarantine_held: u32,
    /// Active antimalware engines (`clamav`, `virustotal`…). File-type checks always run.
    #[serde(default)]
    pub scan_engines: Vec<String>,
    /// Tor status when the antimalware lookups use it (phase 8).
    pub tor: Option<String>,
    pub session_uptime_secs: Option<u64>,
    /// The schedule rule in force, e.g. "paused" or "limit 100/20 KiB/s".
    #[serde(default)]
    pub schedule: Option<String>,
    /// `.b32.i2p` address of the remote control while it is served.
    #[serde(default)]
    pub remote: Option<String>,
    /// The normal network (used only by the torrents moved there).
    #[serde(default)]
    pub clearnet: ClearnetStatus,
}

pub use crate::config::{RssFeed, RssRule, ScheduleAction, ScheduleRule, Scheduler};
pub use crate::feed::FeedItem;
pub use crate::quarantine::Action as QuarantineAction;
pub use crate::remote::RemoteChange;
pub use crate::search::{SearchOutcome, SearchResult};

/// An RSS feed and what the last checks found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedStatus {
    pub feed: RssFeed,
    pub checked_secs_ago: Option<u64>,
    pub next_check_secs: Option<u64>,
    pub error: Option<String>,
    /// Items of the last check, newest first.
    pub items: Vec<FeedEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedEntry {
    pub item: FeedItem,
    /// Added by a download rule.
    pub downloaded: bool,
}

/// The scheduler configuration and the rule in force.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleStatus {
    pub config: Scheduler,
    pub active: Option<usize>,
}

/// A torrent in quarantine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuarantineItem {
    pub id: String,
    pub name: String,
    /// downloading, scanning, held or kept.
    pub status: String,
    /// Where it goes when released.
    pub destination: String,
    /// Why a torrent that looked fine is still held.
    pub note: Option<String>,
    pub files: Vec<ScannedFile>,
}

/// Analysis of one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScannedFile {
    pub path: String,
    pub size: u64,
    /// clean, unknown, suspicious, malicious or error.
    pub verdict: String,
    pub detail: Option<String>,
    pub sha256: String,
    /// File-type findings, described.
    pub findings: Vec<String>,
    /// (engine, verdict, detail).
    pub engines: Vec<(String, String, Option<String>)>,
}

impl ScannedFile {
    pub fn from_report(r: &torrente_scan::FileReport) -> ScannedFile {
        let opt = |d: Option<&str>| d.map(clean);
        ScannedFile {
            path: clean(&r.path.to_string_lossy()),
            size: r.size,
            verdict: r.verdict.label().into(),
            detail: opt(r.verdict.detail()),
            sha256: r.hashes.sha256.clone(),
            findings: r
                .findings
                .iter()
                .map(|f| clean(&torrente_scan::engine::describe(f)))
                .collect(),
            engines: r
                .engines
                .iter()
                .map(|e| {
                    (
                        clean(&e.engine),
                        e.verdict.label().into(),
                        opt(e.verdict.detail()),
                    )
                })
                .collect(),
        }
    }
}

/// How to add a torrent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddRequest {
    /// A magnet URI, or the raw bytes of a .torrent file.
    pub source: AddSource,
    pub save_dir: Option<PathBuf>,
    pub paused: bool,
    pub sequential: Option<bool>,
    /// Ask which files to download before starting (torrents with several files).
    #[serde(default)]
    pub choose_files: bool,
    /// Network to start on (I2P unless the user asks otherwise).
    #[serde(default)]
    pub network: Net,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AddSource {
    Magnet(String),
    /// Base64 when serialised.
    Torrent(#[serde(with = "b64")] Vec<u8>),
    /// A magnet, or the `.i2p` address of a .torrent (fetched over I2P by the service).
    Link(String),
}

mod b64 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&data_encoding::BASE64.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        data_encoding::BASE64
            .decode(s.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

/// Every operation available to a front-end.
#[async_trait]
pub trait Api: Send + Sync {
    async fn status(&self) -> ApiResult<Status>;
    async fn list(&self) -> ApiResult<Vec<TorrentInfo>>;
    async fn detail(&self, id: &str) -> ApiResult<Detail>;
    /// Returns the new torrent's id.
    async fn add(&self, req: AddRequest) -> ApiResult<String>;
    async fn pause(&self, id: &str) -> ApiResult<()>;
    async fn resume(&self, id: &str) -> ApiResult<()>;
    async fn remove(&self, id: &str, delete_data: bool) -> ApiResult<()>;
    async fn recheck(&self, id: &str) -> ApiResult<()>;
    async fn announce(&self, id: &str) -> ApiResult<()>;
    async fn set_file_priority(&self, id: &str, file: usize, p: Priority) -> ApiResult<()>;
    /// The files to download (one flag per file) for a torrent added with
    /// `choose_files`; starts it.
    async fn choose_files(&self, _id: &str, _wanted: Vec<bool>) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    async fn set_sequential(&self, id: &str, on: bool) -> ApiResult<()>;
    /// Moves a torrent to another network.
    async fn set_network(&self, _id: &str, _net: Net) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    /// The [clearnet] settings in force.
    async fn clearnet_config(&self) -> ApiResult<crate::config::Clearnet> {
        Err(ApiError::new("not supported"))
    }
    /// Replaces the [clearnet] settings (validated, saved; the normal network is rebuilt).
    async fn set_clearnet(&self, _cfg: crate::config::Clearnet) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    /// Bytes per second, 0 = unlimited.
    async fn set_global_limits(&self, down: u64, up: u64) -> ApiResult<()>;
    async fn set_torrent_limits(&self, id: &str, down: u64, up: u64) -> ApiResult<()>;
    async fn move_in_queue(&self, id: &str, up: bool) -> ApiResult<()>;
    /// Torrents in quarantine (downloading, being analysed, held or kept).
    async fn quarantine(&self) -> ApiResult<Vec<QuarantineItem>> {
        Ok(Vec::new())
    }
    /// Release (explicit confirmation), keep or delete a quarantined torrent.
    async fn quarantine_act(&self, _id: &str, _action: QuarantineAction) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    /// Changes the tunnel profile and/or identity mode, or regenerates the persistent
    /// identity. The I2P session is re-created (traffic pauses meanwhile: kill switch).
    async fn set_privacy(&self, _change: PrivacyChange) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    /// Searches the configured `.i2p` sources.
    async fn search(&self, _query: &str) -> ApiResult<SearchOutcome> {
        Err(ApiError::new("not supported"))
    }
    /// RSS feeds with their last results.
    async fn rss(&self) -> ApiResult<Vec<FeedStatus>> {
        Ok(Vec::new())
    }
    /// Adds a feed, or replaces the one with the same URL. `.i2p` only.
    async fn rss_set_feed(&self, _feed: RssFeed) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    async fn rss_remove_feed(&self, _url: &str) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    /// Checks one feed (or all of them) now.
    async fn rss_check(&self, _url: Option<String>) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    /// Enables/disables remote control, sets its password hash or address mode.
    async fn set_remote(&self, _change: RemoteChange) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    async fn schedule(&self) -> ApiResult<ScheduleStatus> {
        Err(ApiError::new("not supported"))
    }
    async fn set_schedule(&self, _config: Scheduler) -> ApiResult<()> {
        Err(ApiError::new("not supported"))
    }
    /// Stops the service (daemon) — announces "stopped" and saves the state.
    async fn shutdown(&self) -> ApiResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_terminal_escapes_and_bidi() {
        assert_eq!(clean("ok name.mkv"), "ok name.mkv");
        assert_eq!(clean("a\x1b]0;pwned\x07b"), "a\u{FFFD}]0;pwned\u{FFFD}b");
        assert_eq!(clean("x\u{202E}gpj.exe"), "x\u{FFFD}gpj.exe");
        assert_eq!(clean("c1\u{9b}31m"), "c1\u{FFFD}31m");
        assert_eq!(clean("ñandú 日本"), "ñandú 日本");
    }
}

/// A torrent's network, as the API shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Net {
    #[default]
    I2p,
    Clear,
}

impl Net {
    pub fn as_str(self) -> &'static str {
        match self {
            Net::I2p => "i2p",
            Net::Clear => "clear",
        }
    }
}

impl From<torrente_bt::Network> for Net {
    fn from(n: torrente_bt::Network) -> Net {
        match n {
            torrente_bt::Network::I2p => Net::I2p,
            torrente_bt::Network::Clear => Net::Clear,
        }
    }
}

impl From<Net> for torrente_bt::Network {
    fn from(n: Net) -> torrente_bt::Network {
        match n {
            Net::I2p => torrente_bt::Network::I2p,
            Net::Clear => torrente_bt::Network::Clear,
        }
    }
}

impl std::str::FromStr for Net {
    type Err = String;
    fn from_str(s: &str) -> Result<Net, String> {
        match s.to_ascii_lowercase().as_str() {
            "i2p" => Ok(Net::I2p),
            "clear" | "clearnet" | "normal" | "internet" => Ok(Net::Clear),
            _ => Err(format!("unknown network {s:?} (use i2p or clear)")),
        }
    }
}

/// State of the normal network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ClearnetStatus {
    /// direct, proxy or tor.
    pub route: String,
    /// Set up (some torrent uses it).
    pub active: bool,
    /// Its kill switch is released (route working).
    pub online: bool,
    /// Port open for incoming connections, while it is.
    pub listen_port: Option<u16>,
    pub bind_address: Option<String>,
    pub proxy: Option<String>,
    /// Seconds without peers on I2P before the normal network is offered (0 = never).
    pub offer_after_secs: u64,
    /// Torrents on the normal network.
    pub torrents: usize,
    pub error: Option<String>,
}
