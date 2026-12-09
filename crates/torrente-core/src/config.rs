//! Configuration (TOML). Every default is the "maximum privacy" choice.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil::write_private;
use crate::paths::Paths;

/// Errors loading or validating the configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {0}: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("invalid configuration in {0}: {1}")]
    Parse(PathBuf, String),
    #[error("cannot write the configuration: {0}")]
    Write(std::io::Error),
    #[error("{0}")]
    Invalid(String),
}

/// Default I2P trackers. See DECISIONS.md for how they were verified.
pub const DEFAULT_TRACKERS: &[&str] = &[
    "http://tracker2.postman.i2p/announce.php",
    "http://opentracker.dg2.i2p/a",
    "udp://opentracker.dg2.i2p:6969/",
];

/// Default normal-network trackers, used only for torrents moved there that bring none of
/// their own. Long-running public trackers that keep no logs beyond the swarm itself.
pub const DEFAULT_CLEARNET_TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "http://tracker.opentrackr.org:1337/announce",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub general: General,
    pub paths: PathsConfig,
    pub router: Router,
    pub privacy: Privacy,
    pub bittorrent: BitTorrent,
    pub clearnet: Clearnet,
    pub scan: Scan,
    pub rss: Rss,
    pub search: Search,
    pub scheduler: Scheduler,
    pub remote: Remote,
    pub update: Update,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Auto,
    Es,
    En,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    pub language: Language,
    pub theme: Theme,
    pub vim_keys: bool,
    /// Force plain ASCII drawing (for terminals without full Unicode).
    pub ascii: bool,
    pub mouse: bool,
    /// Set after the first-run wizard completes.
    pub first_run_done: bool,
}

impl Default for General {
    fn default() -> Self {
        General {
            language: Language::Auto,
            theme: Theme::Dark,
            vim_keys: false,
            ascii: false,
            mouse: true,
            first_run_done: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct PathsConfig {
    /// Final folder for clean files. Default: ~/Downloads/Torrente.
    pub download_dir: Option<PathBuf>,
    /// Quarantine folder where data is written while downloading and scanning.
    pub quarantine_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RouterKind {
    /// Bundled i2pd (falls back to an existing router if `use_existing`).
    #[default]
    Bundled,
    /// Always use an external router (i2pd or Java I2P with SAM).
    External,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Router {
    pub kind: RouterKind,
    /// Reuse a router already listening on the SAM port. Off by default: an existing
    /// router is only used after the user accepts it (first-run wizard / settings).
    pub use_existing: bool,
    pub binary: Option<PathBuf>,
    pub sam_port: u16,
    pub sam_udp_port: u16,
    /// Router bandwidth (KB/s), shared traffic included. Generous by default.
    pub bandwidth_kbps: u32,
    /// Share of the bandwidth given to the I2P network.
    pub share_percent: u8,
    pub upnp: bool,
}

impl Default for Router {
    fn default() -> Self {
        Router {
            kind: RouterKind::Bundled,
            use_existing: false,
            binary: None,
            // Dedicated ports for the bundled router, so it never collides with (or is
            // confused with) another router on the standard 7656/7655.
            sam_port: 17656,
            sam_udp_port: 17655,
            bandwidth_kbps: 2048,
            share_percent: 80,
            upnp: false,
        }
    }
}

/// Tunnel profiles.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TunnelProfile {
    /// 3 hops, 3 tunnels in/out.
    #[default]
    Max,
    /// 2 hops, 4 tunnels.
    Balanced,
    /// 1 hop, 5 tunnels. Less anonymity.
    Fast,
    /// User-defined (0–3 hops, 1–8 tunnels).
    Custom,
}

impl TunnelProfile {
    pub const ALL: [TunnelProfile; 4] = [
        TunnelProfile::Max,
        TunnelProfile::Balanced,
        TunnelProfile::Fast,
        TunnelProfile::Custom,
    ];

    pub fn next(self) -> TunnelProfile {
        let i = Self::ALL.iter().position(|p| *p == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct CustomTunnels {
    pub hops: u8,
    pub quantity: u8,
}

impl Default for CustomTunnels {
    fn default() -> Self {
        CustomTunnels {
            hops: 3,
            quantity: 3,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum IdentityMode {
    /// New I2P address on every start.
    #[default]
    Ephemeral,
    /// Same address every time (key stored encrypted).
    Persistent,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Privacy {
    pub tunnel_profile: TunnelProfile,
    pub custom_tunnels: CustomTunnels,
    pub identity: IdentityMode,
    /// Logs are off by default.
    pub logs: bool,
    /// Debug logs may include torrent names and full destinations. Explicit opt-in.
    pub debug_logs: bool,
    /// Keep completed/removed torrents in history after closing.
    pub keep_history: bool,
    /// Encrypt the local state with a password (Argon2id + XChaCha20-Poly1305).
    pub encrypt_state: bool,
}

impl Default for Privacy {
    fn default() -> Self {
        Privacy {
            tunnel_profile: TunnelProfile::Max,
            custom_tunnels: CustomTunnels::default(),
            identity: IdentityMode::Ephemeral,
            logs: false,
            debug_logs: false,
            keep_history: true,
            encrypt_state: false,
        }
    }
}

impl Privacy {
    /// (hops, quantity) for the selected profile.
    pub fn tunnel_shape(&self) -> (u8, u8) {
        match self.tunnel_profile {
            TunnelProfile::Max => (3, 3),
            TunnelProfile::Balanced => (2, 4),
            TunnelProfile::Fast => (1, 5),
            TunnelProfile::Custom => (
                self.custom_tunnels.hops.min(3),
                self.custom_tunnels.quantity.clamp(1, 8),
            ),
        }
    }

    /// True when the selected profile weakens anonymity (UI must warn).
    pub fn reduced_anonymity(&self) -> bool {
        self.tunnel_shape().0 < 2
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum LimitAction {
    #[default]
    Pause,
    Remove,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct BitTorrent {
    pub max_active_downloads: u32,
    pub max_active_uploads: u32,
    /// Connections per torrent. Tuned for I2P: tunnels are shared, so fewer than clearnet.
    pub max_peers_per_torrent: u32,
    pub max_peers_global: u32,
    /// KB/s, 0 = unlimited.
    pub download_limit_kbps: u32,
    pub upload_limit_kbps: u32,
    pub ratio_limit: Option<f64>,
    pub seed_time_limit_minutes: Option<u64>,
    pub on_limit: LimitAction,
    pub trackers: Vec<String>,
    pub add_default_trackers_to_magnets: bool,
    pub dht: bool,
    pub pex: bool,
    pub udp_trackers: bool,
    /// Hides what is transferred from whoever watches the line; peers still see the address.
    pub encryption: ClearnetEncryption,
    pub sequential_by_default: bool,
    /// Write cache per torrent, in MiB.
    pub write_cache_mib: u32,
    /// Preallocate files on disk.
    pub preallocate: bool,
}

impl Default for BitTorrent {
    fn default() -> Self {
        BitTorrent {
            max_active_downloads: 3,
            max_active_uploads: 5,
            max_peers_per_torrent: 30,
            max_peers_global: 120,
            download_limit_kbps: 0,
            upload_limit_kbps: 0,
            ratio_limit: None,
            seed_time_limit_minutes: None,
            on_limit: LimitAction::Pause,
            trackers: DEFAULT_TRACKERS.iter().map(|s| s.to_string()).collect(),
            add_default_trackers_to_magnets: true,
            dht: true,
            pex: true,
            udp_trackers: true,
            encryption: ClearnetEncryption::Prefer,
            sequential_by_default: false,
            write_cache_mib: 16,
            preallocate: true,
        }
    }
}

/// How normal-network connections leave the computer.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ClearnetRoute {
    /// Direct (optionally bound to `bind_address`, e.g. a VPN's address). Fastest; peers and
    /// trackers see the IP the connection comes from.
    #[default]
    Direct,
    /// Through the SOCKS5 proxy in `proxy` (e.g. a VPN provider's proxy). TCP only.
    Proxy,
    /// Through Tor. Slow and TCP only; peers see a Tor exit instead of your IP.
    Tor,
}

/// Encryption of normal-network connections (MSE, what common clients speak).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ClearnetEncryption {
    /// Encrypted whenever the peer can, plain otherwise.
    #[default]
    Prefer,
    /// Encrypted connections only (fewer peers).
    Require,
}

/// The normal network: used only for the torrents the user moves there (Torrente offers it
/// when a torrent finds nobody on I2P).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Clearnet {
    /// Offer the normal network after this many seconds without a single peer on I2P
    /// (0 = never offer it).
    pub offer_after_secs: u64,
    pub route: ClearnetRoute,
    /// Local address every normal-network connection uses (your VPN's address). Empty = any.
    /// While it is missing (VPN down), normal-network traffic stops.
    pub bind_address: Option<String>,
    /// SOCKS5 proxy for `route = "proxy"`: `host:port` or `socks5://user:pass@host:port`.
    pub proxy: Option<String>,
    /// Accept incoming connections (direct route only). Faster; the port is open only while
    /// Torrente runs and some torrent uses the normal network.
    pub incoming: bool,
    /// Port for incoming connections; 0 = a random one on every start.
    pub listen_port: u16,
    pub dht: bool,
    pub pex: bool,
    pub udp_trackers: bool,
    /// Hides what is transferred from whoever watches the line; peers still see the address.
    pub encryption: ClearnetEncryption,
    /// Trackers for torrents moved to the normal network that have none of their own.
    pub trackers: Vec<String>,
    /// Allow peers and trackers with private / local addresses (LAN).
    pub allow_local_peers: bool,
}

impl Default for Clearnet {
    fn default() -> Self {
        Clearnet {
            offer_after_secs: 60,
            route: ClearnetRoute::Direct,
            bind_address: None,
            proxy: None,
            incoming: true,
            listen_port: 0,
            dht: true,
            pex: true,
            udp_trackers: true,
            encryption: ClearnetEncryption::Prefer,
            trackers: DEFAULT_CLEARNET_TRACKERS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            allow_local_peers: false,
        }
    }
}

/// A parsed SOCKS5 proxy setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxySpec {
    pub addr: String,
    pub auth: Option<(String, String)>,
}

impl Clearnet {
    /// Parses `proxy` (`host:port` or `socks5://[user:pass@]host:port`).
    pub fn proxy_spec(&self) -> Result<Option<ProxySpec>, String> {
        let Some(p) = self
            .proxy
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        else {
            return Ok(None);
        };
        // Errors name the proxy without its user name and password.
        let shown = match p.rsplit_once('@') {
            Some((_, host)) => format!("<credentials>@{host}"),
            None => p.to_owned(),
        };
        let with_scheme = if p.contains("://") {
            p.to_owned()
        } else {
            format!("socks5://{p}")
        };
        let u = url::Url::parse(&with_scheme).map_err(|e| format!("proxy {shown}: {e}"))?;
        if !matches!(u.scheme(), "socks5" | "socks5h") {
            return Err(format!("proxy {shown}: only SOCKS5 proxies are supported"));
        }
        let host = u.host_str().ok_or(format!("proxy {shown}: no host"))?;
        let port = u.port().ok_or(format!("proxy {shown}: no port"))?;
        let auth = (!u.username().is_empty()).then(|| {
            let dec = |s: &str| {
                percent_encoding::percent_decode_str(s)
                    .decode_utf8_lossy()
                    .into_owned()
            };
            (dec(u.username()), dec(u.password().unwrap_or("")))
        });
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let addr = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        Ok(Some(ProxySpec { addr, auth }))
    }

    pub fn bind_ip(&self) -> Result<Option<std::net::IpAddr>, String> {
        match self
            .bind_address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None => Ok(None),
            Some(s) => s
                .parse()
                .map(Some)
                .map_err(|_| format!("clearnet.bind_address {s} is not an IP address")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct EngineConfig {
    pub enabled: bool,
    /// Requests per minute (respect each API's free tier).
    pub requests_per_minute: u32,
    /// Set once the user has seen what is sent and to whom.
    pub disclosure_accepted: bool,
}

impl EngineConfig {
    fn off(rpm: u32) -> Self {
        EngineConfig {
            enabled: false,
            requests_per_minute: rpm,
            disclosure_accepted: false,
        }
    }
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig::off(4)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Scan {
    /// Local ClamAV, used when installed.
    pub clamav: bool,
    /// clamd on loopback TCP (e.g. "127.0.0.1:3310"). Never auto-detected: another local
    /// user could listen there. Unix sockets and clamscan are found automatically.
    pub clamd_tcp: Option<String>,
    /// UNKNOWN verdicts need confirmation before leaving quarantine.
    pub confirm_unknown: bool,
    /// Online lookups go over Tor. Direct mode reveals your IP: explicit opt-in.
    pub direct_connection: bool,
    pub virustotal: EngineConfig,
    pub malwarebazaar: EngineConfig,
    pub hybrid_analysis: EngineConfig,
    pub metadefender: EngineConfig,
}

impl Default for Scan {
    fn default() -> Self {
        Scan {
            clamav: true,
            clamd_tcp: None,
            confirm_unknown: false,
            direct_connection: false,
            virustotal: EngineConfig::off(4),
            malwarebazaar: EngineConfig::off(10),
            hybrid_analysis: EngineConfig::off(5),
            metadefender: EngineConfig::off(10),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct RssRule {
    pub name: String,
    /// Plain text (case-insensitive) or a regex if `regex` is true.
    pub include: String,
    pub exclude: String,
    pub regex: bool,
    pub download_dir: Option<PathBuf>,
    pub sequential: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RssFeed {
    /// Must be an `.i2p` address: internet feeds would leak your IP.
    pub url: String,
    pub enabled: bool,
    pub interval_minutes: u32,
    pub rules: Vec<RssRule>,
}

impl Default for RssFeed {
    fn default() -> Self {
        RssFeed {
            url: String::new(),
            enabled: true,
            interval_minutes: 30,
            rules: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Rss {
    pub feeds: Vec<RssFeed>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SearchSourceConfig {
    pub name: String,
    pub kind: String,
    pub url: String,
    pub enabled: bool,
}

impl Default for SearchSourceConfig {
    fn default() -> Self {
        SearchSourceConfig {
            name: String::new(),
            kind: "postman".into(),
            url: String::new(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Search {
    pub sources: Vec<SearchSourceConfig>,
}

impl Default for Search {
    fn default() -> Self {
        Search {
            sources: vec![SearchSourceConfig {
                name: "Postman".into(),
                kind: "postman".into(),
                url: "http://tracker2.postman.i2p/?view=RSS".into(),
                enabled: true,
            }],
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ScheduleAction {
    /// Apply the given speed limits.
    #[default]
    Limit,
    /// Pause all torrents.
    Pause,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ScheduleRule {
    /// Days of week 1 (Monday) … 7 (Sunday). Empty = every day.
    pub days: Vec<u8>,
    /// "HH:MM", local time.
    pub start: String,
    pub end: String,
    pub action: ScheduleAction,
    pub download_kbps: u32,
    pub upload_kbps: u32,
}

impl Default for ScheduleRule {
    fn default() -> Self {
        ScheduleRule {
            days: Vec::new(),
            start: "01:00".into(),
            end: "08:00".into(),
            action: ScheduleAction::Limit,
            download_kbps: 0,
            upload_kbps: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Scheduler {
    pub enabled: bool,
    pub rules: Vec<ScheduleRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Remote {
    /// Web control served ONLY as an I2P service. Off by default.
    pub enabled: bool,
    /// Argon2id PHC string. Set with `torrente remote set-password`.
    pub password_hash: Option<String>,
    /// Keep the same .b32.i2p address for the remote service across restarts.
    pub persistent_address: bool,
    pub max_attempts: u32,
}

impl Default for Remote {
    fn default() -> Self {
        Remote {
            enabled: false,
            password_hash: None,
            persistent_address: true,
            max_attempts: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Update {
    /// Optional `.i2p` mirror for `torrente update`.
    pub i2p_mirror: Option<String>,
}

fn host_of(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
}

/// True if `url` points to an I2P host (http/https/udp).
pub fn is_i2p_url(url: &str) -> bool {
    host_of(url).is_some_and(|h| torrente_sam::is_i2p_host(&h))
}

impl Config {
    /// Loads the configuration, creating it with defaults if it does not exist.
    pub fn load_or_create(path: &Path) -> Result<Config, ConfigError> {
        if !path.exists() {
            let cfg = Config::default();
            cfg.save(path)?;
            return Ok(cfg);
        }
        Self::load(path)
    }

    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Read(path.into(), e))?;
        let cfg: Config =
            toml::from_str(&text).map_err(|e| ConfigError::Parse(path.into(), e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let text = toml::to_string_pretty(self).map_err(|e| ConfigError::Invalid(e.to_string()))?;
        let header = "# Torrente configuration. See the README for every option.\n\
                      # Defaults are the maximum-privacy choices.\n\n";
        write_private(path, format!("{header}{text}").as_bytes()).map_err(ConfigError::Write)
    }

    /// Checks the configuration: I2P lists hold only I2P addresses, normal-network lists
    /// only normal-network ones, and nothing that would leak more than the user chose.
    pub fn validate(&self) -> Result<(), ConfigError> {
        for t in &self.bittorrent.trackers {
            if !is_i2p_url(t) {
                return Err(ConfigError::Invalid(format!(
                    "tracker {t} is not an .i2p address (normal-network trackers go in [clearnet] trackers)"
                )));
            }
        }
        for t in &self.clearnet.trackers {
            let ok = url::Url::parse(t).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https" | "udp") && u.host_str().is_some()
            });
            if !ok || is_i2p_url(t) {
                return Err(ConfigError::Invalid(format!(
                    "clearnet tracker {t} must be an http, https or udp URL outside I2P"
                )));
            }
        }
        self.clearnet.proxy_spec().map_err(ConfigError::Invalid)?;
        self.clearnet.bind_ip().map_err(ConfigError::Invalid)?;
        if self.clearnet.route == ClearnetRoute::Proxy
            && self.clearnet.proxy_spec().ok().flatten().is_none()
        {
            return Err(ConfigError::Invalid(
                "clearnet.route = \"proxy\" needs clearnet.proxy (host:port)".into(),
            ));
        }
        for f in &self.rss.feeds {
            if !is_i2p_url(&f.url) {
                return Err(ConfigError::Invalid(format!(
                    "RSS feed {} is not an .i2p address: internet feeds would reveal your IP",
                    f.url
                )));
            }
            if f.interval_minutes < 10 {
                return Err(ConfigError::Invalid(format!(
                    "RSS feed {}: check at most every 10 minutes",
                    f.url
                )));
            }
            for r in &f.rules {
                crate::feed::Rule::new(r)
                    .map_err(|e| ConfigError::Invalid(format!("RSS rule {:?}: {e}", r.name)))?;
            }
        }
        for s in &self.search.sources {
            if !crate::search::KINDS.contains(&s.kind.as_str()) {
                return Err(ConfigError::Invalid(format!(
                    "search source {}: unknown kind {:?} (known: {})",
                    s.name,
                    s.kind,
                    crate::search::KINDS.join(", ")
                )));
            }
            if s.url.trim().is_empty() && crate::search::default_url(&s.kind).is_some() {
                continue;
            }
            if !is_i2p_url(&s.url) {
                return Err(ConfigError::Invalid(format!(
                    "search source {} is not an .i2p address",
                    s.url
                )));
            }
        }
        if let Some(a) = &self.scan.clamd_tcp {
            // Files are streamed to clamd: never to another machine.
            let ok = a
                .parse::<std::net::SocketAddr>()
                .is_ok_and(|a| a.ip().is_loopback());
            if !ok {
                return Err(ConfigError::Invalid(format!(
                    "scan.clamd_tcp {a} must be a loopback address such as 127.0.0.1:3310"
                )));
            }
        }
        if self.remote.enabled && self.remote.password_hash.is_none() {
            return Err(ConfigError::Invalid(
                "remote control needs a password: torrente remote set-password".into(),
            ));
        }
        if let Some(h) = &self.remote.password_hash {
            if !h.starts_with("$argon2id$") {
                return Err(ConfigError::Invalid(
                    "remote.password_hash must be an Argon2id hash (set it with torrente remote set-password)"
                        .into(),
                ));
            }
        }
        if let Some(m) = &self.update.i2p_mirror {
            if !is_i2p_url(m) {
                return Err(ConfigError::Invalid(
                    "update.i2p_mirror must be .i2p".into(),
                ));
            }
        }
        if self.privacy.custom_tunnels.hops > 3
            || !(1..=8).contains(&self.privacy.custom_tunnels.quantity)
        {
            return Err(ConfigError::Invalid(
                "custom tunnels: hops 0–3, quantity 1–8".into(),
            ));
        }
        for r in &self.scheduler.rules {
            if parse_hhmm(&r.start).is_none() || parse_hhmm(&r.end).is_none() {
                return Err(ConfigError::Invalid(format!(
                    "bad schedule time {}–{} (use HH:MM)",
                    r.start, r.end
                )));
            }
            if r.days.iter().any(|d| !(1..=7).contains(d)) {
                return Err(ConfigError::Invalid(
                    "schedule days go from 1 (Monday) to 7 (Sunday)".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn download_dir(&self) -> PathBuf {
        self.paths
            .download_dir
            .clone()
            .unwrap_or_else(Paths::default_download_dir)
    }

    pub fn quarantine_dir(&self, paths: &Paths) -> PathBuf {
        self.paths
            .quarantine_dir
            .clone()
            .unwrap_or_else(|| paths.default_quarantine())
    }
}

/// Parses "HH:MM" into minutes after midnight.
pub fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_maximum_privacy() {
        let c = Config::default();
        assert_eq!(c.privacy.tunnel_profile, TunnelProfile::Max);
        assert_eq!(c.privacy.tunnel_shape(), (3, 3));
        assert_eq!(c.privacy.identity, IdentityMode::Ephemeral);
        assert!(!c.privacy.logs);
        assert!(c.privacy.keep_history);
        assert!(c.scan.clamav);
        assert!(!c.scan.virustotal.enabled);
        assert!(!c.scan.malwarebazaar.enabled);
        assert!(!c.scan.hybrid_analysis.enabled);
        assert!(!c.scan.metadefender.enabled);
        assert!(!c.scan.direct_connection);
        assert!(!c.remote.enabled);
        assert!(c.bittorrent.add_default_trackers_to_magnets);
        assert!(!c.router.upnp);
        c.validate().unwrap();
    }

    #[test]
    fn profiles() {
        let mut p = Privacy {
            tunnel_profile: TunnelProfile::Balanced,
            ..Privacy::default()
        };
        assert_eq!(p.tunnel_shape(), (2, 4));
        p.tunnel_profile = TunnelProfile::Fast;
        assert_eq!(p.tunnel_shape(), (1, 5));
        assert!(p.reduced_anonymity());
        p.tunnel_profile = TunnelProfile::Custom;
        p.custom_tunnels = CustomTunnels {
            hops: 0,
            quantity: 8,
        };
        assert_eq!(p.tunnel_shape(), (0, 8));
        assert!(p.reduced_anonymity());
        assert_eq!(TunnelProfile::Custom.next(), TunnelProfile::Max);
    }

    #[test]
    fn rejects_internet_urls() {
        let mut c = Config::default();
        c.bittorrent
            .trackers
            .push("udp://tracker.openbittorrent.com:80/announce".into());
        assert!(c.validate().is_err());

        let mut c = Config::default();
        c.rss.feeds.push(RssFeed {
            url: "https://example.com/rss".into(),
            ..RssFeed::default()
        });
        assert!(c.validate().is_err());

        let mut c = Config::default();
        c.rss.feeds.push(RssFeed {
            url: "http://feeds.example.i2p/rss".into(),
            ..RssFeed::default()
        });
        assert!(c.validate().is_ok());
    }

    #[test]
    fn toml_roundtrip_and_partial_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.toml");
        let c = Config::load_or_create(&p).unwrap();
        assert_eq!(Config::load(&p).unwrap(), c);

        std::fs::write(&p, "[privacy]\nidentity = \"persistent\"\n").unwrap();
        let c = Config::load(&p).unwrap();
        assert_eq!(c.privacy.identity, IdentityMode::Persistent);
        assert_eq!(c.privacy.tunnel_profile, TunnelProfile::Max);

        std::fs::write(&p, "[privacy]\nunknown_key = 1\n").unwrap();
        assert!(
            Config::load(&p).is_err(),
            "typos must not be silently ignored"
        );
    }

    #[test]
    fn hhmm() {
        assert_eq!(parse_hhmm("01:00"), Some(60));
        assert_eq!(parse_hhmm("23:59"), Some(23 * 60 + 59));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("abc"), None);
    }
}
