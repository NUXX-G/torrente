//! The Torrente service: router, I2P session supervisor, BitTorrent engine and state.
//!
//! The engine starts on an [`OfflineTransport`], so the kill switch holds every torrent until a
//! SAM session exists. The supervisor creates one long-lived session, hands its transport to
//! the engine, and when the session dies swaps the offline transport back in (all traffic
//! stops at once) and reconnects with back-off.

use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::watch;
use torrente_bt::dht::{Dht, SamDhtNet};
use torrente_bt::udp_tracker::UdpTracker;
use torrente_bt::{
    AddOptions, Engine, InfoHash, Magnet, Metainfo, OfflineTransport, PeerAddr, SamTransport,
    Source, TorrentState,
};
use torrente_i2pd::{sam_available, sam_help, RouterConfig, RouterManager, RouterMode};
use torrente_sam::{SamConfig, Session, SessionOptions, SessionStyle, TunnelSettings};

use crate::api::{
    AddRequest, AddSource, Api, ApiError, ApiResult, Detail, Priority, PrivacyChange, RouterState,
    Status, TorrentInfo,
};
use crate::config::{Config, IdentityMode, RouterKind, TunnelProfile};
use crate::paths::Paths;
use crate::quarantine::Quarantine;
use crate::state::{Plain, Sealer, State};
use crate::torrents;
use crate::web::{HostConnector, SamWeb};

mod automation;
mod clearnet;
mod remote;

/// Remote-control state shared with `service/remote.rs`.
struct RemoteRuntime {
    handler: Mutex<Option<Arc<dyn crate::remote::RemoteHandler>>>,
    address: Mutex<Option<String>>,
    restart: watch::Sender<u64>,
}

const IDENTITY_KEY: &str = "identity.private_key";
const DHT_NODES_KEY: &str = "dht.nodes";
/// Nodes kept between runs to bootstrap the DHT.
const MAX_SAVED_NODES: usize = 200;

/// Start-up options that are not part of the configuration file.
#[derive(Debug, Clone, Default)]
pub struct ServiceOptions {
    /// Use this SAM bridge directly (no router management). For tests and `--sam`.
    pub sam_override: Option<SamConfig>,
    /// Sealer for the state store (encryption, phase 7). Plain when `None`.
    pub sealer: Option<Arc<dyn SealerDebug>>,
    /// Connector for RSS and search (tests). A separate SAM session when `None`.
    pub web: Option<WebOverride>,
}

/// A replacement for the RSS/search connector (tests).
#[derive(Clone)]
pub struct WebOverride(pub Arc<dyn HostConnector>);

impl std::fmt::Debug for WebOverride {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebOverride")
    }
}

/// `Sealer` that can live in a `Debug` struct.
pub trait SealerDebug: Sealer + std::fmt::Debug {}
impl<T: Sealer + std::fmt::Debug> SealerDebug for T {}

#[derive(Debug, Clone, Default)]
struct SessionInfo {
    address: Option<String>,
    since: Option<Instant>,
    error: Option<String>,
}

pub struct Service {
    paths: Paths,
    cfg: RwLock<Config>,
    engine: Engine,
    state: Arc<State>,
    quarantine: Arc<Quarantine>,
    /// Tor for online hash lookups (started on first use).
    tor: torrente_tor::Tor,
    router: Mutex<Option<RouterManager>>,
    router_state: watch::Sender<RouterState>,
    session: Mutex<SessionInfo>,
    current: Mutex<Option<Session>>,
    shutdown_tx: watch::Sender<bool>,
    /// Bumped to make the supervisor drop the session and create a new one.
    restart_tx: watch::Sender<u64>,
    sam_override: Option<SamConfig>,
    /// RSS and search: their own transient I2P destination.
    web: Arc<SamWeb>,
    web_override: Option<Arc<dyn HostConnector>>,
    rss: automation::RssRuntime,
    sched: automation::SchedRuntime,
    /// SAM endpoint of the live main session (`None` = kill switch).
    live_sam: Mutex<Option<SamConfig>>,
    remote: RemoteRuntime,
    /// The normal network (created only while some torrent uses it).
    clear: clearnet::ClearRuntime,
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service").finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("state: {0}")]
    State(#[from] crate::state::StateError),
    #[error("{0}")]
    Other(String),
}

/// Tunnel lengths and counts for the configured profile.
pub fn tunnel_settings(cfg: &Config) -> TunnelSettings {
    let (hops, quantity) = cfg.privacy.tunnel_shape();
    TunnelSettings {
        inbound_length: hops,
        outbound_length: hops,
        inbound_quantity: quantity,
        outbound_quantity: quantity,
    }
}

pub fn profile_name(p: TunnelProfile) -> &'static str {
    match p {
        TunnelProfile::Max => "max",
        TunnelProfile::Balanced => "balanced",
        TunnelProfile::Fast => "fast",
        TunnelProfile::Custom => "custom",
    }
}

fn parse_id(id: &str) -> ApiResult<InfoHash> {
    InfoHash::from_hex(id).ok_or_else(|| ApiError("invalid torrent id".into()))
}

impl Service {
    /// Opens the state, starts the engine (kill switch engaged), restores torrents and starts
    /// the router/session supervisor.
    pub async fn start(
        paths: Paths,
        cfg: Config,
        opts: ServiceOptions,
    ) -> Result<Arc<Service>, ServiceError> {
        let sealer: Arc<dyn Sealer> = match opts.sealer {
            Some(s) => s,
            None => Arc::new(Plain),
        };
        let db_path = paths.state_db();
        let state = Arc::new(
            tokio::task::spawn_blocking(move || State::open(&db_path, sealer))
                .await
                .map_err(|e| ServiceError::Other(e.to_string()))??,
        );
        let engine = Engine::new(OfflineTransport::new(), torrents::engine_settings(&cfg));
        let (down, up) = torrents::global_limits(&cfg);
        engine.set_global_limits(down, up);
        let (restored, errors) = torrents::restore(&engine, &state);
        if !errors.is_empty() {
            tracing::warn!(
                restored,
                failed = errors.len(),
                "some torrents could not be restored"
            );
        }
        torrents::spawn_autosave(engine.clone(), state.clone(), Duration::from_secs(60));
        let quarantine = Quarantine::new(
            engine.clone(),
            state.clone(),
            cfg.quarantine_dir(&paths),
            cfg.scan.confirm_unknown,
            cfg.privacy.keep_history,
        );
        // Engines first: torrents that completed while we were stopped are analysed as soon
        // as the quarantine task starts.
        let tor = torrente_tor::Tor::new(paths.tor_dir());
        quarantine.set_engines(crate::scanning::engines(&cfg, &tor).await);
        if !cfg.privacy.keep_history {
            quarantine.set_cache(false);
        }
        quarantine.spawn();
        let (shutdown_tx, _) = watch::channel(false);
        let svc = Arc::new(Service {
            paths,
            cfg: RwLock::new(cfg),
            engine,
            state,
            quarantine,
            tor,
            router: Mutex::new(None),
            router_state: watch::channel(RouterState::Starting).0,
            session: Mutex::new(SessionInfo::default()),
            current: Mutex::new(None),
            shutdown_tx,
            restart_tx: watch::channel(0).0,
            sam_override: opts.sam_override,
            web: Arc::new(SamWeb::new()),
            web_override: opts.web.map(|w| w.0),
            rss: automation::RssRuntime::default(),
            sched: automation::SchedRuntime::default(),
            live_sam: Mutex::new(None),
            remote: RemoteRuntime {
                handler: Mutex::new(None),
                address: Mutex::new(None),
                restart: watch::channel(0).0,
            },
            clear: clearnet::ClearRuntime::default(),
        });
        *svc.sched.user_limits.lock().expect("sched") = (down, up);
        tokio::spawn(svc.clone().supervise());
        svc.spawn_automation();
        tokio::spawn(svc.clone().remote_loop());
        tokio::spawn(svc.clone().clearnet_loop());
        Ok(svc)
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn config(&self) -> Config {
        self.cfg.read().expect("cfg").clone()
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// Router/session state changes (for the TUI to redraw promptly).
    pub fn router_state(&self) -> watch::Receiver<RouterState> {
        self.router_state.subscribe()
    }

    fn set_router_state(&self, s: RouterState) {
        self.router_state.send_if_modified(|cur| {
            let changed = *cur != s;
            *cur = s;
            changed
        });
    }

    fn set_error(&self, e: Option<String>) {
        self.session.lock().expect("session").error = e;
    }

    fn stopping(&self) -> bool {
        *self.shutdown_tx.borrow()
    }

    /// Connector for RSS and search.
    fn web(&self) -> Arc<dyn HostConnector> {
        match &self.web_override {
            Some(w) => w.clone(),
            None => self.web.clone(),
        }
    }

    /// Applies `change` to a copy of the configuration, validates and saves it, then makes
    /// it current.
    async fn update_config(&self, change: impl FnOnce(&mut Config)) -> ApiResult<Config> {
        let mut new_cfg = self.config();
        change(&mut new_cfg);
        new_cfg.validate().map_err(ApiError::new)?;
        let path = self.paths.config_file();
        let to_save = new_cfg.clone();
        tokio::task::spawn_blocking(move || to_save.save(&path))
            .await
            .map_err(ApiError::new)?
            .map_err(ApiError::new)?;
        *self.cfg.write().expect("config") = new_cfg.clone();
        Ok(new_cfg)
    }

    /// Adds a torrent; a link is resolved first (a `.torrent` is fetched over I2P).
    async fn add_request(&self, mut req: AddRequest) -> ApiResult<String> {
        if let AddSource::Link(link) = &req.source {
            let link = link.trim().to_owned();
            if !crate::feed::allowed_link(&link) {
                return Err(ApiError::new(
                    "only magnet links and .i2p addresses can be added",
                ));
            }
            req.source = if link
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
            {
                AddSource::Magnet(link)
            } else {
                let web = self.web();
                let page = crate::web::get(web.as_ref(), &link, crate::feed::MAX_TORRENT_BYTES)
                    .await
                    .map_err(ApiError::new)?;
                AddSource::Torrent(page.body)
            };
        }
        self.add_inner(req)
    }

    /// SAM endpoint to use, starting the bundled router when needed.
    async fn ensure_router(&self) -> Result<SamConfig, String> {
        if let Some(sam) = &self.sam_override {
            return Ok(sam.clone());
        }
        let existing = self.router.lock().expect("router").clone();
        if let Some(r) = existing {
            if !r.exited().await {
                return Ok(r.sam_config());
            }
            // The bundled i2pd died: the kill switch already holds all traffic; start it again.
            tracing::warn!("the bundled I2P router stopped; starting it again");
            *self.router.lock().expect("router") = None;
        }
        let cfg = self.config();
        let mut rc = RouterConfig::new(self.paths.router_dir());
        rc.binary = cfg.router.binary.clone();
        rc.sam_port = cfg.router.sam_port;
        rc.sam_udp_port = cfg.router.sam_udp_port;
        rc.bandwidth_kbps = cfg.router.bandwidth_kbps;
        rc.share_percent = cfg.router.share_percent;
        rc.upnp = cfg.router.upnp;
        let manager = match cfg.router.kind {
            RouterKind::External => Ok(RouterManager::external(rc)),
            RouterKind::Bundled => RouterManager::start(rc, cfg.router.use_existing).await,
        };
        match manager {
            Ok(m) => {
                let sam = m.sam_config();
                *self.router.lock().expect("router") = Some(m);
                Ok(sam)
            }
            Err(e) => Err(format!("{e}\n\n{}", sam_help(cfg.router.sam_port))),
        }
    }

    fn session_options(&self) -> ApiResult<SessionOptions> {
        let cfg = self.config();
        let private_key = match cfg.privacy.identity {
            IdentityMode::Ephemeral => None,
            IdentityMode::Persistent => self
                .state
                .get(IDENTITY_KEY)
                .map_err(ApiError::new)?
                .and_then(|k| String::from_utf8(k).ok()),
        };
        let bt = &cfg.bittorrent;
        Ok(SessionOptions {
            // Datagram subsessions (DHT, UDP trackers) need a PRIMARY session.
            style: if bt.dht || bt.udp_trackers {
                SessionStyle::Primary
            } else {
                SessionStyle::Stream
            },
            private_key,
            tunnels: tunnel_settings(&cfg),
            ..SessionOptions::default()
        })
    }

    /// Keeps one SAM session alive for as long as the service runs.
    async fn supervise(self: Arc<Self>) {
        let mut shutdown = self.shutdown_tx.subscribe();
        let mut backoff = Duration::from_secs(2);
        while !self.stopping() {
            let sam = match self.ensure_router().await {
                Ok(s) => s,
                Err(e) => {
                    self.set_error(Some(e));
                    self.set_router_state(RouterState::Down);
                    self.wait(&mut shutdown, Duration::from_secs(30)).await;
                    continue;
                }
            };
            // Wait for the bridge to answer.
            if !sam_available(&sam).await {
                let starting = self
                    .router
                    .lock()
                    .expect("router")
                    .as_ref()
                    .is_some_and(|r| *r.mode() == RouterMode::Bundled)
                    && self.session.lock().expect("session").since.is_none();
                // The error first: whoever sees `Down` must also see why.
                if !starting {
                    self.set_error(Some(sam_help(sam.tcp_port)));
                }
                self.set_router_state(if starting {
                    RouterState::Starting
                } else {
                    RouterState::Down
                });
                self.wait(&mut shutdown, backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
            self.set_router_state(RouterState::Integrating);
            let opts = match self.session_options() {
                Ok(o) => o,
                Err(e) => {
                    self.set_error(Some(e.0));
                    self.wait(&mut shutdown, backoff).await;
                    continue;
                }
            };
            let primary = opts.style == SessionStyle::Primary;
            let created = tokio::select! {
                r = Session::create(sam.clone(), opts.clone()) => r,
                _ = shutdown.changed() => break,
            };
            // A bridge without PRIMARY sessions still gets streams (no DHT / UDP trackers).
            let created = match created {
                Err(_) if primary => {
                    let opts = SessionOptions {
                        style: SessionStyle::Stream,
                        ..opts
                    };
                    tokio::select! {
                        r = Session::create(sam.clone(), opts) => r,
                        _ = shutdown.changed() => break,
                    }
                }
                r => r,
            };
            let session = match created {
                Ok(s) => s,
                Err(e) => {
                    self.set_error(Some(format!("I2P session: {e}")));
                    self.wait(&mut shutdown, backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                    continue;
                }
            };
            backoff = Duration::from_secs(2);
            if self.config().privacy.identity == IdentityMode::Persistent {
                let key = session.private_key().as_b64().as_bytes().to_vec();
                let _ = self.state.put(IDENTITY_KEY, &key);
            }
            {
                let mut info = self.session.lock().expect("session");
                info.address = Some(session.destination().b32());
                info.since = Some(Instant::now());
                info.error = None;
            }
            *self.current.lock().expect("current") = Some(session.clone());
            self.engine
                .set_transport(SamTransport::new(session.clone(), 4));
            self.web
                .enable(sam.clone(), tunnel_settings(&self.config()));
            *self.live_sam.lock().expect("sam") = Some(sam.clone());
            if session.is_primary() {
                self.start_datagrams(&session).await;
            }
            self.set_router_state(RouterState::Ready);
            if let Some(r) = self.router.lock().expect("router").as_ref() {
                r.set_status(torrente_i2pd::RouterStatus::Ready);
            }
            // Hold until the session dies (kill switch), settings need a new one, or we stop.
            let mut st = session.state();
            let mut restart = self.restart_tx.subscribe();
            restart.mark_unchanged();
            let restarting = tokio::select! {
                _ = st.wait_for(|s| *s != torrente_sam::SessionState::Ready) => false,
                _ = restart.changed() => true,
                _ = shutdown.changed() => false,
            };
            // Kill switch: no transport until a new session exists.
            self.engine.set_transport(OfflineTransport::new());
            *self.live_sam.lock().expect("sam") = None;
            self.web.disable().await;
            self.save_dht_nodes();
            self.engine.set_dht(None);
            self.engine.set_udp_tracker(None);
            *self.current.lock().expect("current") = None;
            session.close().await;
            {
                let mut info = self.session.lock().expect("session");
                info.address = None;
                info.since = None;
            }
            if restarting {
                self.set_router_state(RouterState::Integrating);
                self.set_error(None);
                backoff = Duration::from_secs(2);
            } else if !self.stopping() {
                self.set_error(Some("the I2P session was lost; reconnecting".into()));
                self.set_router_state(RouterState::Down);
            }
        }
    }

    /// UDP tracker client and DHT node on datagram subsessions of `session`.
    async fn start_datagrams(&self, session: &Session) {
        let bt = self.config().bittorrent;
        // Random ports per session: nothing ties two sessions together.
        let base: u16 = rand::random_range(10_000..30_000) * 2;
        if bt.udp_trackers {
            match UdpTracker::new(session.clone(), base).await {
                Ok(u) => self.engine.set_udp_tracker(Some(u)),
                Err(e) => tracing::warn!("UDP trackers unavailable: {e}"),
            }
        }
        if bt.dht {
            let port = base + 2; // query port; responses on port + 1
            match SamDhtNet::new(session, port).await {
                Ok(net) => {
                    let dht = Dht::new(net, port);
                    for (hash, port) in self.load_dht_nodes() {
                        dht.add_node(&PeerAddr::Hash(hash), port);
                    }
                    self.engine.set_dht(Some(dht));
                }
                Err(e) => tracing::warn!("DHT unavailable: {e}"),
            }
        }
    }

    fn load_dht_nodes(&self) -> Vec<([u8; 32], u16)> {
        if !self.keep_dht_nodes() {
            return Vec::new();
        }
        let Ok(Some(b)) = self.state.get(DHT_NODES_KEY) else {
            return Vec::new();
        };
        b.as_chunks::<34>()
            .0
            .iter()
            .take(MAX_SAVED_NODES)
            .map(|c| {
                (
                    c[..32].try_into().expect("32"),
                    u16::from_be_bytes([c[32], c[33]]),
                )
            })
            .collect()
    }

    /// Whether DHT nodes may outlive the session. They partly reveal the swarms we were in,
    /// and re-contacting the same nodes would link an ephemeral identity across sessions.
    fn keep_dht_nodes(&self) -> bool {
        let cfg = self.config();
        cfg.privacy.keep_history && cfg.privacy.identity == IdentityMode::Persistent
    }

    fn save_dht_nodes(&self) {
        if !self.keep_dht_nodes() {
            let _ = self.state.delete(DHT_NODES_KEY);
            return;
        }
        let Some(dht) = self.engine.dht() else { return };
        let mut b = Vec::new();
        for (hash, port) in dht.nodes().into_iter().take(MAX_SAVED_NODES) {
            b.extend_from_slice(&hash);
            b.extend_from_slice(&port.to_be_bytes());
        }
        if !b.is_empty() {
            let _ = self.state.put(DHT_NODES_KEY, &b);
        }
    }

    async fn wait(&self, shutdown: &mut watch::Receiver<bool>, d: Duration) {
        let _ = tokio::time::timeout(d, shutdown.changed()).await;
    }

    fn add_inner(&self, req: AddRequest) -> ApiResult<String> {
        let cfg = self.config();
        let source = match req.source {
            AddSource::Magnet(m) => Source::Magnet(Magnet::parse(&m).map_err(ApiError::new)?),
            AddSource::Torrent(bytes) => Source::Metainfo(Arc::new(
                Metainfo::from_bytes(&bytes).map_err(ApiError::new)?,
            )),
            AddSource::Link(_) => return Err(ApiError::new("unresolved link")),
        };
        let save_dir = req
            .save_dir
            .or(cfg.paths.download_dir.clone())
            .unwrap_or_else(Paths::default_download_dir);
        // Download into quarantine; the data moves to `save_dir` once analysed.
        let id = match &source {
            Source::Magnet(m) => m.info_hash,
            Source::Metainfo(m) => m.info_hash,
        };
        if self.engine.ids().contains(&id) {
            return Err(ApiError::new(torrente_bt::EngineError::Duplicate));
        }
        self.quarantine.register(id, save_dir);
        let mut opts = AddOptions::new(self.quarantine.dir_for(&id));
        opts.paused = req.paused;
        opts.choose_files = req.choose_files;
        opts.network = req.network.into();
        opts.sequential = req
            .sequential
            .unwrap_or(cfg.bittorrent.sequential_by_default);
        match self.engine.add(source, opts) {
            Ok(id) => Ok(id.to_hex()),
            Err(e) => {
                self.quarantine.discard(&id);
                Err(ApiError::new(e))
            }
        }
    }
}

#[async_trait]
impl Api for Service {
    async fn status(&self) -> ApiResult<Status> {
        let cfg = self.config();
        let list = self.engine.list();
        let info = self.session.lock().expect("session").clone();
        let (down_limit, up_limit) = self.engine.global_limits();
        let router_mode = match (
            &self.sam_override,
            self.router.lock().expect("router").as_ref(),
        ) {
            (Some(_), _) => "external",
            (None, Some(r)) if *r.mode() == RouterMode::Bundled => "bundled",
            (None, Some(_)) => "external",
            (None, None) => match cfg.router.kind {
                RouterKind::Bundled => "bundled",
                RouterKind::External => "external",
            },
        };
        Ok(Status {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            router: *self.router_state.borrow(),
            router_mode: router_mode.into(),
            router_error: info.error,
            kill_switch_engaged: !*self.engine.online().borrow(),
            tunnel_profile: profile_name(cfg.privacy.tunnel_profile).into(),
            hops: {
                let (h, q) = cfg.privacy.tunnel_shape();
                (h, q)
            },
            identity: match cfg.privacy.identity {
                IdentityMode::Ephemeral => "ephemeral".into(),
                IdentityMode::Persistent => "persistent".into(),
            },
            address: info.address,
            down_rate: list.iter().map(|s| s.down_rate).sum(),
            up_rate: list.iter().map(|s| s.up_rate).sum(),
            down_limit,
            up_limit,
            torrents: list.len(),
            active: list
                .iter()
                .filter(|s| matches!(s.state, TorrentState::Downloading | TorrentState::Seeding))
                .count(),
            peers: list.iter().map(|s| s.peers).sum(),
            state_encrypted: self.paths.state_key().exists(),
            quarantine_held: self
                .quarantine
                .list()
                .iter()
                .filter(|(_, _, r)| r.status == crate::quarantine::Status::Held)
                .count() as u32,
            scan_engines: self
                .quarantine
                .engine_ids()
                .into_iter()
                .map(String::from)
                .collect(),
            latency_ms: {
                // Weighted by the number of peers of each torrent.
                let (sum, n) = list
                    .iter()
                    .filter(|s| s.avg_rtt_ms > 0)
                    .fold((0u64, 0u64), |(a, n), s| {
                        (a + s.avg_rtt_ms as u64 * s.peers as u64, n + s.peers as u64)
                    });
                (n > 0).then(|| sum / n)
            },
            tor: (!crate::scanning::online_services(&cfg).is_empty()
                && !cfg.scan.direct_connection)
                .then(|| self.tor.status().to_string()),
            session_uptime_secs: info.since.map(|t| t.elapsed().as_secs()),
            schedule: self.schedule_label(),
            remote: self.remote_address(),
            clearnet: self.clearnet_status(),
        })
    }

    async fn list(&self) -> ApiResult<Vec<TorrentInfo>> {
        Ok(self
            .engine
            .list()
            .iter()
            .map(|s| {
                let mut t = TorrentInfo::from(s);
                t.verdict = self.quarantine.summary(&s.id);
                t
            })
            .collect())
    }

    async fn detail(&self, id: &str) -> ApiResult<Detail> {
        let d = self
            .engine
            .detail(parse_id(id)?)
            .await
            .map_err(ApiError::new)?;
        Ok(Detail::from(&d))
    }

    async fn add(&self, req: AddRequest) -> ApiResult<String> {
        self.add_request(req).await
    }

    async fn pause(&self, id: &str) -> ApiResult<()> {
        self.engine
            .pause(parse_id(id)?)
            .await
            .map_err(ApiError::new)
    }

    async fn resume(&self, id: &str) -> ApiResult<()> {
        self.engine
            .resume(parse_id(id)?)
            .await
            .map_err(ApiError::new)
    }

    async fn remove(&self, id: &str, delete_data: bool) -> ApiResult<()> {
        let ih = parse_id(id)?;
        self.engine
            .remove(ih, delete_data)
            .await
            .map_err(ApiError::new)?;
        let st = self.state.clone();
        let _ = tokio::task::spawn_blocking(move || st.remove_torrent(&ih.0)).await;
        Ok(())
    }

    async fn quarantine(&self) -> ApiResult<Vec<crate::api::QuarantineItem>> {
        use crate::quarantine::Status as Q;
        Ok(self
            .quarantine
            .list()
            .into_iter()
            .map(|(id, name, r)| crate::api::QuarantineItem {
                id: id.to_hex(),
                name: crate::api::clean(&name),
                status: match r.status {
                    Q::Downloading => "downloading",
                    Q::Scanning => "scanning",
                    Q::Held => "held",
                    Q::Kept => "kept",
                    Q::Released => "released",
                }
                .into(),
                destination: crate::api::clean(&r.final_dir.to_string_lossy()),
                note: r.note.as_deref().map(crate::api::clean),
                files: r
                    .reports
                    .iter()
                    .map(crate::api::ScannedFile::from_report)
                    .collect(),
            })
            .collect())
    }

    async fn quarantine_act(
        &self,
        id: &str,
        action: crate::api::QuarantineAction,
    ) -> ApiResult<()> {
        self.quarantine
            .act(parse_id(id)?, action)
            .await
            .map_err(ApiError::new)
    }

    async fn recheck(&self, id: &str) -> ApiResult<()> {
        self.engine
            .recheck(parse_id(id)?)
            .await
            .map_err(ApiError::new)
    }

    async fn announce(&self, id: &str) -> ApiResult<()> {
        self.engine
            .announce_now(parse_id(id)?)
            .await
            .map_err(ApiError::new)
    }

    async fn set_network(&self, id: &str, net: crate::api::Net) -> ApiResult<()> {
        let id = parse_id(id)?;
        self.engine
            .set_network(id, net.into())
            .await
            .map_err(ApiError::new)?;
        // Saved at once: after a restart the torrent stays where the user put it.
        if let Ok(r) = self.engine.resume_data(id).await {
            let st = self.state.clone();
            let bytes = r.to_bytes();
            let _ = tokio::task::spawn_blocking(move || st.put_torrent(&id.0, &bytes)).await;
        }
        Ok(())
    }

    async fn clearnet_config(&self) -> ApiResult<crate::config::Clearnet> {
        Ok(self.config().clearnet)
    }

    async fn set_clearnet(&self, cfg: crate::config::Clearnet) -> ApiResult<()> {
        self.update_config(|c| c.clearnet = cfg).await?;
        let mut s = self.engine.settings();
        s.clear_default_trackers = self.config().clearnet.trackers;
        s.clear_pex = self.config().clearnet.pex;
        s.clear_encryption = torrents::clear_policy(self.config().clearnet.encryption);
        self.engine.set_settings(s);
        self.clear.restart.send_modify(|g| *g += 1);
        Ok(())
    }

    async fn choose_files(&self, id: &str, wanted: Vec<bool>) -> ApiResult<()> {
        if !wanted.iter().any(|w| *w) {
            return Err(ApiError::new("choose at least one file"));
        }
        let prio = wanted
            .into_iter()
            .map(|w| {
                if w {
                    torrente_bt::FilePriority::Normal
                } else {
                    torrente_bt::FilePriority::Skip
                }
            })
            .collect();
        self.engine
            .choose_files(parse_id(id)?, prio)
            .await
            .map_err(ApiError::new)
    }

    async fn set_file_priority(&self, id: &str, file: usize, p: Priority) -> ApiResult<()> {
        self.engine
            .set_file_priority(parse_id(id)?, file, p.into())
            .await
            .map_err(ApiError::new)
    }

    async fn set_sequential(&self, id: &str, on: bool) -> ApiResult<()> {
        self.engine
            .set_sequential(parse_id(id)?, on)
            .await
            .map_err(ApiError::new)
    }

    async fn set_global_limits(&self, down: u64, up: u64) -> ApiResult<()> {
        *self.sched.user_limits.lock().expect("sched") = (down, up);
        self.engine.set_global_limits(down, up);
        Ok(())
    }

    async fn set_torrent_limits(&self, id: &str, down: u64, up: u64) -> ApiResult<()> {
        self.engine
            .set_torrent_limits(parse_id(id)?, down, up)
            .await
            .map_err(ApiError::new)
    }

    async fn move_in_queue(&self, id: &str, up: bool) -> ApiResult<()> {
        self.engine.move_in_queue(parse_id(id)?, up);
        Ok(())
    }

    async fn set_privacy(&self, change: PrivacyChange) -> ApiResult<()> {
        let new_cfg = {
            let mut cfg = self.cfg.write().expect("config");
            if let Some(p) = change.profile {
                cfg.privacy.tunnel_profile = p;
            }
            if let Some(i) = change.identity {
                cfg.privacy.identity = i;
            }
            cfg.clone()
        };
        new_cfg.validate().map_err(ApiError::new)?;
        let path = self.paths.config_file();
        let to_save = new_cfg.clone();
        tokio::task::spawn_blocking(move || to_save.save(&path))
            .await
            .map_err(ApiError::new)?
            .map_err(ApiError::new)?;
        // An ephemeral identity keeps no key; a regenerated one starts from scratch.
        if change.regenerate_identity || new_cfg.privacy.identity == IdentityMode::Ephemeral {
            self.state.delete(IDENTITY_KEY).map_err(ApiError::new)?;
        }
        self.restart_tx.send_modify(|g| *g += 1);
        Ok(())
    }

    async fn search(&self, query: &str) -> ApiResult<crate::api::SearchOutcome> {
        let q = query.trim();
        if q.is_empty() || q.chars().count() > 200 {
            return Err(ApiError::new("type 1 to 200 characters to search"));
        }
        if *self.router_state.borrow() != RouterState::Ready && self.web_override.is_none() {
            return Err(ApiError::new(
                "I2P is not connected yet (kill switch): try again in a moment",
            ));
        }
        let sources = crate::search::sources(&self.config().search);
        if sources.is_empty() {
            return Err(ApiError::new("no search source is enabled"));
        }
        Ok(crate::search::search_all(self.web(), sources, q).await)
    }

    async fn rss(&self) -> ApiResult<Vec<crate::api::FeedStatus>> {
        Ok(self.rss_status())
    }

    async fn rss_set_feed(&self, feed: crate::api::RssFeed) -> ApiResult<()> {
        let url = feed.url.trim().to_owned();
        crate::web::i2p_url(&url).map_err(ApiError::new)?;
        let feed = crate::api::RssFeed {
            url: url.clone(),
            ..feed
        };
        self.update_config(|c| match c.rss.feeds.iter_mut().find(|f| f.url == url) {
            Some(f) => *f = feed,
            None => c.rss.feeds.push(feed),
        })
        .await?;
        self.rss_check_now(Some(&url))
    }

    async fn rss_remove_feed(&self, url: &str) -> ApiResult<()> {
        if !self.config().rss.feeds.iter().any(|f| f.url == url) {
            return Err(ApiError::new("no such feed"));
        }
        self.update_config(|c| c.rss.feeds.retain(|f| f.url != url))
            .await?;
        self.rss_forget(url);
        Ok(())
    }

    async fn rss_check(&self, url: Option<String>) -> ApiResult<()> {
        self.rss_check_now(url.as_deref())
    }

    async fn schedule(&self) -> ApiResult<crate::api::ScheduleStatus> {
        Ok(crate::api::ScheduleStatus {
            config: self.config().scheduler,
            active: self.desired_schedule().1,
        })
    }

    async fn set_remote(&self, change: crate::remote::RemoteChange) -> ApiResult<()> {
        self.change_remote(change).await
    }

    async fn set_schedule(&self, config: crate::api::Scheduler) -> ApiResult<()> {
        self.update_config(|c| c.scheduler = config).await?;
        self.apply_schedule().await;
        Ok(())
    }

    async fn shutdown(&self) -> ApiResult<()> {
        if self.stopping() {
            return Ok(());
        }
        let _ = torrents::save_all(&self.engine, &self.state).await;
        self.save_dht_nodes();
        if !self.config().privacy.keep_history {
            // "Do not keep history": completed torrents are forgotten on exit.
            for s in self.engine.list() {
                if s.completed_at.is_some() {
                    let st = self.state.clone();
                    let id = s.id.0;
                    let _ = tokio::task::spawn_blocking(move || st.remove_torrent(&id)).await;
                }
            }
        }
        self.shutdown_tx.send_replace(true);
        self.web.disable().await;
        self.engine.shutdown().await;
        self.stop_clearnet();
        if let Some(s) = self.current.lock().expect("current").take() {
            tokio::spawn(async move { s.close().await });
        }
        let router = self.router.lock().expect("router").take();
        if let Some(r) = router {
            r.stop().await;
        }
        Ok(())
    }
}

/// Waits until the service is told to stop (via [`Api::shutdown`]).
pub async fn stopped(svc: &Service) {
    let mut rx = svc.shutdown_tx.subscribe();
    let _ = rx.wait_for(|s| *s).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cfg() -> Config {
        Config::default()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn starts_blocked_without_sam_and_accepts_torrents() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        // Nothing listens on this port: the kill switch must hold.
        let sam = SamConfig {
            tcp_port: 1,
            ..SamConfig::default()
        };
        let svc = Service::start(
            paths,
            test_cfg(),
            ServiceOptions {
                sam_override: Some(sam),
                ..ServiceOptions::default()
            },
        )
        .await
        .unwrap();
        // (A refused connection to localhost takes ~2 s on Windows.)
        let mut rs = svc.router_state();
        tokio::time::timeout(
            Duration::from_secs(10),
            rs.wait_for(|s| *s == RouterState::Down),
        )
        .await
        .unwrap()
        .unwrap();
        let st = svc.status().await.unwrap();
        assert!(st.kill_switch_engaged);
        assert_eq!(st.router, RouterState::Down);
        assert!(st.router_error.unwrap().contains("SAM"));
        assert_eq!(st.tunnel_profile, "max");
        assert_eq!(st.hops, (3, 3));

        let src = d.path().join("share");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("x.bin"), vec![1u8; 10_000]).unwrap();
        let t = torrente_bt::create::create_torrent(&src, &Default::default()).unwrap();
        let id = svc
            .add(AddRequest {
                source: AddSource::Torrent(t),
                save_dir: Some(d.path().into()),
                paused: false,
                sequential: None,
                choose_files: false,
                network: Default::default(),
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let list = svc.list().await.unwrap();
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].state, crate::api::State::Blocked);
        let detail = svc.detail(&id).await.unwrap();
        assert_eq!(detail.files.len(), 1);
        assert!(svc.detail("zz").await.is_err());
        svc.shutdown().await.unwrap();
        stopped(&svc).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn normal_network_opens_only_while_used() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        let sam = SamConfig {
            tcp_port: 1,
            ..SamConfig::default()
        };
        let mut cfg = test_cfg();
        // No UDP/DHT in tests: nothing leaves this machine.
        cfg.clearnet.dht = false;
        cfg.clearnet.udp_trackers = false;
        cfg.clearnet.trackers.clear();
        let svc = Service::start(
            paths.clone(),
            cfg.clone(),
            ServiceOptions {
                sam_override: Some(sam.clone()),
                ..ServiceOptions::default()
            },
        )
        .await
        .unwrap();
        let src = d.path().join("share");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("y.bin"), vec![2u8; 10_000]).unwrap();
        let t = torrente_bt::create::create_torrent(&src, &Default::default()).unwrap();
        let id = svc
            .add(AddRequest {
                source: AddSource::Torrent(t),
                save_dir: Some(d.path().into()),
                paused: false,
                sequential: None,
                choose_files: false,
                network: Default::default(),
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        let st = svc.status().await.unwrap();
        assert!(
            !st.clearnet.active,
            "nothing open while every torrent is on I2P"
        );
        assert_eq!(svc.list().await.unwrap()[0].network, crate::api::Net::I2p);

        svc.set_network(&id, crate::api::Net::Clear).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !svc.status().await.unwrap().clearnet.active {
            assert!(Instant::now() < deadline, "normal network never opened");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let st = svc.status().await.unwrap().clearnet;
        assert!(st.online);
        assert_eq!(st.route, "direct");
        assert_eq!(st.torrents, 1);
        let port = st.listen_port.unwrap();
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
        assert_eq!(svc.list().await.unwrap()[0].network, crate::api::Net::Clear);

        // Paused: after a short while the port closes.
        svc.pause(&id).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while svc.status().await.unwrap().clearnet.active {
            assert!(Instant::now() < deadline, "normal network never closed");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
        // The choice is saved: after a restart the torrent stays on the normal network.
        let saved = svc.state.torrents().unwrap();
        let r = torrente_bt::ResumeData::from_bytes(&saved[0]).unwrap();
        assert_eq!(r.network, torrente_bt::Network::Clear);
        svc.shutdown().await.unwrap();
        stopped(&svc).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_session_releases_kill_switch() {
        let Some(addr) = std::env::var("TORRENTE_LIVE_SAM")
            .ok()
            .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
        else {
            return;
        };
        let d = tempfile::tempdir().unwrap();
        let mut cfg = test_cfg();
        cfg.privacy.tunnel_profile = TunnelProfile::Fast;
        let svc = Service::start(
            Paths::under(d.path()),
            cfg,
            ServiceOptions {
                sam_override: Some(SamConfig {
                    host: addr.ip(),
                    tcp_port: addr.port(),
                    ..SamConfig::default()
                }),
                ..ServiceOptions::default()
            },
        )
        .await
        .unwrap();
        let mut rs = svc.router_state();
        tokio::time::timeout(
            Duration::from_secs(180),
            rs.wait_for(|s| *s == RouterState::Ready),
        )
        .await
        .expect("session ready")
        .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let st = svc.status().await.unwrap();
        assert!(!st.kill_switch_engaged);
        let first = st.address.unwrap();
        assert!(first.ends_with(".b32.i2p"));

        // Switching profile re-creates the session; an ephemeral identity gets a new address.
        svc.set_privacy(PrivacyChange {
            profile: Some(TunnelProfile::Balanced),
            ..PrivacyChange::default()
        })
        .await
        .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        let second = loop {
            let st = svc.status().await.unwrap();
            if let Some(a) = st.address.filter(|a| *a != first) {
                assert_eq!(st.tunnel_profile, "balanced");
                break a;
            }
            assert!(tokio::time::Instant::now() < deadline, "no new session");
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        assert_ne!(first, second);
        // The choice was saved.
        let saved = Config::load(&Paths::under(d.path()).config_file()).unwrap();
        assert_eq!(saved.privacy.tunnel_profile, TunnelProfile::Balanced);

        // Persistent identity: the same address survives a session restart; regenerating
        // gives a new one.
        svc.set_privacy(PrivacyChange {
            identity: Some(IdentityMode::Persistent),
            ..PrivacyChange::default()
        })
        .await
        .unwrap();
        let wait_new = |old: String| {
            let svc = svc.clone();
            async move {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
                loop {
                    if let Some(a) = svc.status().await.unwrap().address.filter(|a| *a != old) {
                        return a;
                    }
                    assert!(tokio::time::Instant::now() < deadline, "no new session");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        };
        let persistent = wait_new(second).await;
        svc.set_privacy(PrivacyChange::default()).await.unwrap(); // restart only
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut rs = svc.router_state();
        tokio::time::timeout(
            Duration::from_secs(180),
            rs.wait_for(|s| *s == RouterState::Ready),
        )
        .await
        .unwrap()
        .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            svc.status().await.unwrap().address,
            Some(persistent.clone())
        );
        svc.set_privacy(PrivacyChange {
            regenerate_identity: true,
            ..PrivacyChange::default()
        })
        .await
        .unwrap();
        let regenerated = wait_new(persistent).await;
        assert!(regenerated.ends_with(".b32.i2p"));
        svc.shutdown().await.unwrap();
    }
}
