//! The engine: owns all torrents, the incoming-connection loop, global limits and the
//! download/upload queue.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::sync::{broadcast, oneshot, watch};

use crate::clear_dht::PeerSearch;
use crate::dht::Dht;
use crate::magnet::{random_peer_id, Magnet};
use crate::metainfo::{InfoHash, Metainfo};
use crate::pieces::Bitfield;
use crate::ratelimit::RateLimiter;
use crate::torrent::{
    self, unix_now, FilePriority, Init, PeerSource, ResumeData, TorrentCmd, TorrentDetail,
    TorrentHandle, TorrentSnapshot, TorrentState,
};

use crate::transport::{Network, PeerAddr, Transport};
use crate::udp_tracker::{UdpAnnounce, UdpTracker};
use crate::wire;

const MAX_PENDING_HANDSHAKES: usize = 64;
/// Pending incoming handshakes allowed from a single destination.
const MAX_PENDING_PER_PEER: u8 = 2;
/// An incoming stream must send its handshake quickly (the stream itself is already open).
const INCOMING_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// What to do when a ratio or seeding-time limit is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitAction {
    Pause,
    Remove,
}

/// Engine-wide settings.
#[derive(Debug, Clone)]
pub struct EngineSettings {
    pub cache_bytes: usize,
    pub preallocate: bool,
    pub max_peers_per_torrent: usize,
    pub max_peers_global: usize,
    pub max_active_downloads: usize,
    pub max_active_uploads: usize,
    pub pex: bool,
    /// How often PEX messages are sent (60 s; shorter only in tests).
    pub pex_interval: Duration,
    /// Our I2P DHT query port, when the DHT runs.
    pub dht_port: Option<u16>,
    pub ratio_limit: Option<f64>,
    pub seed_time_limit: Option<Duration>,
    pub limit_action: LimitAction,
    /// I2P trackers added to magnets that have none.
    pub default_trackers: Vec<String>,
    pub add_default_trackers: bool,
    /// Normal-network trackers added to torrents moved there that have none.
    pub clear_default_trackers: Vec<String>,
    /// Peer exchange on the normal network (ut_pex).
    pub clear_pex: bool,
    /// Encryption of normal-network connections (MSE).
    pub clear_encryption: crate::mse::Policy,
    /// Peer connection timeout on the normal network (I2P tunnels need much longer).
    pub clear_connect_timeout: Duration,
}

impl Default for EngineSettings {
    fn default() -> Self {
        EngineSettings {
            cache_bytes: 16 * 1024 * 1024,
            preallocate: true,
            max_peers_per_torrent: 30,
            max_peers_global: 120,
            max_active_downloads: 3,
            max_active_uploads: 5,
            pex: true,
            pex_interval: crate::torrent::PEX_INTERVAL,
            dht_port: None,
            ratio_limit: None,
            seed_time_limit: None,
            limit_action: LimitAction::Pause,
            default_trackers: Vec::new(),
            add_default_trackers: true,
            clear_default_trackers: Vec::new(),
            clear_pex: true,
            clear_encryption: crate::mse::Policy::Prefer,
            clear_connect_timeout: Duration::from_secs(15),
        }
    }
}

/// Notifications for the rest of the application.
#[derive(Debug, Clone)]
pub enum EngineEvent {
    TorrentAdded {
        id: InfoHash,
        name: String,
    },
    MetadataReceived {
        id: InfoHash,
        name: String,
        torrent: Vec<u8>,
    },
    FileCompleted {
        id: InfoHash,
        index: usize,
        path: PathBuf,
    },
    TorrentCompleted {
        id: InfoHash,
        name: String,
    },
    TorrentRemoved {
        id: InfoHash,
    },
    /// The data now lives under `dir` (after [`Engine::move_storage`]).
    StorageMoved {
        id: InfoHash,
        dir: PathBuf,
    },
    LimitReached {
        id: InfoHash,
        action: LimitAction,
    },
    DhtNode {
        addr: PeerAddr,
        port: u16,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("this torrent is already in the list")]
    Duplicate,
    #[error("unknown torrent")]
    NotFound,
    #[error("the engine is shutting down")]
    Closed,
}

/// Source of a new torrent.
#[derive(Debug, Clone)]
pub enum Source {
    Metainfo(Arc<Metainfo>),
    Magnet(Magnet),
}

#[derive(Debug, Clone)]
pub struct AddOptions {
    pub save_dir: PathBuf,
    pub paused: bool,
    pub sequential: bool,
    pub file_priorities: Option<Vec<FilePriority>>,
    pub resume: Option<ResumeData>,
    pub extra_peers: Vec<PeerAddr>,
    /// Pause as soon as the file list is known and wait for `choose_files` (torrents with a
    /// single file start at once).
    pub choose_files: bool,
    /// Network to start on (a resumed torrent keeps the one it had).
    pub network: Network,
}

impl AddOptions {
    pub fn new(save_dir: PathBuf) -> Self {
        AddOptions {
            save_dir,
            paused: false,
            sequential: false,
            file_priorities: None,
            resume: None,
            extra_peers: Vec::new(),
            choose_files: false,
            network: Network::I2p,
        }
    }
}

pub(crate) struct EngineShared {
    /// Peer IDs: one per network, both random on every start, so nothing links the two
    /// networks (or two sessions) together.
    pub peer_id: [u8; 20],
    pub clear_peer_id: [u8; 20],
    /// Random per-session tracker `key` for the normal network.
    pub clear_key: u32,
    pub online: watch::Receiver<bool>,
    online_tx: watch::Sender<bool>,
    transport: RwLock<Arc<dyn Transport>>,
    /// Bumped on every transport change so the accept loop drops the old one.
    transport_gen: watch::Sender<u64>,
    udp: RwLock<Option<Arc<UdpTracker>>>,
    dht: RwLock<Option<Dht>>,
    /// The normal network: absent until some torrent needs it.
    pub clear_online: watch::Receiver<bool>,
    clear_online_tx: watch::Sender<bool>,
    clear: RwLock<Option<Arc<dyn Transport>>>,
    clear_gen: watch::Sender<u64>,
    clear_udp: RwLock<Option<Arc<dyn UdpAnnounce>>>,
    clear_dht: RwLock<Option<Arc<dyn PeerSearch>>>,
    settings: RwLock<EngineSettings>,
    pub limit_down: Arc<RateLimiter>,
    pub limit_up: Arc<RateLimiter>,
    pub global_peers: AtomicUsize,
    pub events: broadcast::Sender<EngineEvent>,
}

impl EngineShared {
    pub fn transport(&self) -> Arc<dyn Transport> {
        self.transport.read().expect("transport lock").clone()
    }
    /// The transport of `net` (`None`: the normal network is not set up).
    pub fn transport_for(&self, net: Network) -> Option<Arc<dyn Transport>> {
        match net {
            Network::I2p => Some(self.transport()),
            Network::Clear => self.clear.read().expect("clear lock").clone(),
        }
    }
    pub fn online_for(&self, net: Network) -> watch::Receiver<bool> {
        match net {
            Network::I2p => self.online.clone(),
            Network::Clear => self.clear_online.clone(),
        }
    }
    pub fn peer_id_for(&self, net: Network) -> [u8; 20] {
        match net {
            Network::I2p => self.peer_id,
            Network::Clear => self.clear_peer_id,
        }
    }
    pub fn settings(&self) -> EngineSettings {
        self.settings.read().expect("settings lock").clone()
    }
    pub fn udp_tracker(&self) -> Option<Arc<UdpTracker>> {
        self.udp.read().expect("udp lock").clone()
    }
    pub fn udp_for(&self, net: Network) -> Option<Arc<dyn UdpAnnounce>> {
        match net {
            Network::I2p => self.udp_tracker().map(|u| u as Arc<dyn UdpAnnounce>),
            Network::Clear => self.clear_udp.read().expect("udp lock").clone(),
        }
    }
    pub fn dht(&self) -> Option<Dht> {
        self.dht.read().expect("dht lock").clone()
    }
    pub fn clear_dht(&self) -> Option<Arc<dyn PeerSearch>> {
        self.clear_dht.read().expect("dht lock").clone()
    }
}

/// The BitTorrent engine. Cheap to clone.
#[derive(Clone)]
pub struct Engine {
    shared: Arc<EngineShared>,
    torrents: Arc<RwLock<HashMap<InfoHash, TorrentHandle>>>,
    order: Arc<RwLock<Vec<InfoHash>>>,
}

impl Engine {
    /// Creates the engine on top of a transport and starts its background tasks.
    pub fn new(transport: Arc<dyn Transport>, settings: EngineSettings) -> Engine {
        let (online_tx, online) = watch::channel(*transport.online().borrow());
        let (clear_online_tx, clear_online) = watch::channel(false);
        let (events, _) = broadcast::channel(1024);
        let shared = Arc::new(EngineShared {
            // A new random peer ID on every start: nothing links sessions together.
            peer_id: random_peer_id(),
            clear_peer_id: random_peer_id(),
            clear_key: rand::random(),
            online,
            online_tx,
            transport: RwLock::new(transport.clone()),
            transport_gen: watch::channel(0).0,
            udp: RwLock::new(None),
            dht: RwLock::new(None),
            clear_online,
            clear_online_tx,
            clear: RwLock::new(None),
            clear_gen: watch::channel(0).0,
            clear_udp: RwLock::new(None),
            clear_dht: RwLock::new(None),
            settings: RwLock::new(settings),
            limit_down: Arc::new(RateLimiter::new(0)),
            limit_up: Arc::new(RateLimiter::new(0)),
            global_peers: AtomicUsize::new(0),
            events,
        });
        let engine = Engine {
            shared,
            torrents: Arc::default(),
            order: Arc::default(),
        };
        engine.watch_transport(transport);
        engine.spawn_accept_loop(Network::I2p);
        engine.spawn_accept_loop(Network::Clear);
        engine.spawn_queue_manager();
        engine
    }

    /// Plugs in (or removes) the normal-network transport. Without one, torrents on the
    /// normal network stay held by its kill switch.
    pub fn set_clear_transport(&self, transport: Option<Arc<dyn Transport>>) {
        let old = std::mem::replace(
            &mut *self.shared.clear.write().expect("clear lock"),
            transport.clone(),
        );
        if let Some(old) = old {
            // Closed now, even if a connection task still holds it: its port and its
            // background tasks must not outlive the decision to stop.
            if !transport.as_ref().is_some_and(|t| Arc::ptr_eq(t, &old)) {
                old.close();
            }
        }
        self.shared.clear_gen.send_modify(|g| *g += 1);
        match transport {
            Some(t) => {
                let shared = self.shared.clone();
                let mut rx = t.online();
                let mut gen = self.shared.clear_gen.subscribe();
                gen.borrow_and_update();
                // Only a weak reference: this watcher must not keep the transport alive.
                let weak = Arc::downgrade(&t);
                drop(t);
                tokio::spawn(async move {
                    loop {
                        let current = match (weak.upgrade(), shared.transport_for(Network::Clear)) {
                            (Some(a), Some(b)) => Arc::ptr_eq(&a, &b),
                            _ => false,
                        };
                        if !current {
                            break;
                        }
                        let up = *rx.borrow_and_update();
                        shared
                            .clear_online_tx
                            .send_if_modified(|v| std::mem::replace(v, up) != up);
                        tokio::select! {
                            r = rx.changed() => if r.is_err() { break },
                            r = gen.changed() => if r.is_err() { break },
                        }
                    }
                });
            }
            None => {
                self.shared
                    .clear_online_tx
                    .send_if_modified(|v| std::mem::replace(v, false));
                self.set_clear_udp_tracker(None);
                self.set_clear_dht(None);
            }
        }
    }

    pub fn clear_transport(&self) -> Option<Arc<dyn Transport>> {
        self.shared.transport_for(Network::Clear)
    }

    pub fn set_clear_udp_tracker(&self, udp: Option<Arc<dyn UdpAnnounce>>) {
        *self.shared.clear_udp.write().expect("udp lock") = udp;
    }

    pub fn set_clear_dht(&self, dht: Option<Arc<dyn PeerSearch>>) {
        *self.shared.clear_dht.write().expect("dht lock") = dht;
    }

    /// `true` while the normal-network route works.
    pub fn clear_online(&self) -> watch::Receiver<bool> {
        self.shared.clear_online.clone()
    }

    /// Moves a torrent to another network: every connection is closed, the old trackers are
    /// told it stopped, and it starts over on `net` with that network's trackers and peers.
    pub async fn set_network(&self, id: InfoHash, net: Network) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::SetNetwork(net)).await
    }

    /// Replaces the transport (after the I2P session is re-created). Until this is called
    /// with a live transport, the kill switch keeps everything stopped.
    pub fn set_transport(&self, transport: Arc<dyn Transport>) {
        *self.shared.transport.write().expect("transport lock") = transport.clone();
        self.shared.transport_gen.send_modify(|g| *g += 1);
        self.watch_transport(transport);
    }

    pub fn set_udp_tracker(&self, udp: Option<Arc<UdpTracker>>) {
        *self.shared.udp.write().expect("udp lock") = udp;
    }

    /// Plugs in (or removes) the DHT node. New peer connections advertise its port.
    pub fn set_dht(&self, dht: Option<Dht>) {
        self.shared
            .settings
            .write()
            .expect("settings lock")
            .dht_port = dht.as_ref().map(Dht::port);
        *self.shared.dht.write().expect("dht lock") = dht;
    }

    pub fn dht(&self) -> Option<Dht> {
        self.shared.dht()
    }

    fn watch_transport(&self, transport: Arc<dyn Transport>) {
        let shared = self.shared.clone();
        let mut rx = transport.online();
        tokio::spawn(async move {
            loop {
                let still_current = Arc::ptr_eq(&shared.transport(), &transport);
                if !still_current {
                    break;
                }
                let up = *rx.borrow_and_update();
                shared.online_tx.send_if_modified(|v| {
                    let changed = *v != up;
                    *v = up;
                    changed
                });
                if rx.changed().await.is_err() {
                    if Arc::ptr_eq(&shared.transport(), &transport) {
                        let _ = shared.online_tx.send(false);
                    }
                    break;
                }
            }
        });
    }

    /// `true` while the I2P session is up (kill switch released).
    pub fn online(&self) -> watch::Receiver<bool> {
        self.shared.online.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.shared.events.subscribe()
    }

    pub fn settings(&self) -> EngineSettings {
        self.shared.settings()
    }

    pub fn set_settings(&self, s: EngineSettings) {
        *self.shared.settings.write().expect("settings lock") = s;
    }

    /// Global limits in bytes per second (0 = unlimited).
    pub fn set_global_limits(&self, down: u64, up: u64) {
        self.shared.limit_down.set_rate(down);
        self.shared.limit_up.set_rate(up);
    }

    pub fn global_limits(&self) -> (u64, u64) {
        (self.shared.limit_down.rate(), self.shared.limit_up.rate())
    }

    pub fn local_address(&self) -> String {
        self.shared.transport().local().b32()
    }

    fn spawn_accept_loop(&self, net: Network) {
        let shared = self.shared.clone();
        let torrents = self.torrents.clone();
        // Bounded number of handshakes in progress: a flood of incoming streams cannot
        // create unbounded tasks.
        let pending = Arc::new(tokio::sync::Semaphore::new(MAX_PENDING_HANDSHAKES));
        let per_peer: Arc<std::sync::Mutex<HashMap<[u8; 32], u8>>> = Arc::default();
        let mut gen = match net {
            Network::I2p => self.shared.transport_gen.subscribe(),
            Network::Clear => self.shared.clear_gen.subscribe(),
        };
        tokio::spawn(async move {
            loop {
                gen.borrow_and_update();
                let Some(transport) = shared.transport_for(net) else {
                    if gen.changed().await.is_err() {
                        break;
                    }
                    continue;
                };
                let res = tokio::select! {
                    r = transport.accept() => r,
                    _ = gen.changed() => continue,
                };
                drop(transport);
                match res {
                    Ok((mut stream, addr)) => {
                        if addr.network() != net {
                            continue;
                        }
                        // One slot per address: on the normal network the source port of
                        // each connection differs, so count by IP there.
                        let key = match addr.ip() {
                            Some(a) => PeerAddr::Ip(std::net::SocketAddr::new(a.ip(), 0)).hash(),
                            None => addr.hash(),
                        };
                        {
                            let mut pp = per_peer.lock().expect("per-peer");
                            let n = pp.entry(key).or_insert(0);
                            if *n >= MAX_PENDING_PER_PEER {
                                continue; // one destination may not hog the slots
                            }
                            *n += 1;
                        }
                        let release = {
                            let pp = per_peer.clone();
                            move || {
                                let mut pp = pp.lock().expect("per-peer");
                                if let Some(n) = pp.get_mut(&key) {
                                    *n -= 1;
                                    if *n == 0 {
                                        pp.remove(&key);
                                    }
                                }
                            }
                        };
                        let Ok(permit) = pending.clone().try_acquire_owned() else {
                            release();
                            continue; // too many half-open connections: drop this one
                        };
                        let torrents = torrents.clone();
                        let policy = shared.settings().clear_encryption;
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _guard = Defer(Some(release));
                            let hs = tokio::time::timeout(INCOMING_HANDSHAKE_TIMEOUT, async {
                                let mut agreed = None;
                                if net == Network::Clear {
                                    // Encrypted (MSE) or plain, as the policy allows. Only
                                    // torrents on the normal network are known here: a torrent
                                    // on I2P must not be detectable from the normal network.
                                    let mut first = [0u8; 20];
                                    stream.read_exact(&mut first).await?;
                                    let known = |r: &[u8; 20]| {
                                        torrents
                                            .read()
                                            .expect("torrents lock")
                                            .iter()
                                            .filter(|(_, h)| {
                                                h.snapshot.borrow().network == Network::Clear
                                            })
                                            .map(|(k, _)| *k)
                                            .find(|k| &crate::mse::req2_hash(k) == r)
                                    };
                                    let (s, a) =
                                        crate::mse::accept(stream, first, known, policy).await?;
                                    stream = s;
                                    agreed = a;
                                }
                                let hs = wire::read_handshake(&mut stream).await?;
                                if agreed.is_some_and(|a| a != hs.info_hash) {
                                    return Err(std::io::Error::new(
                                        std::io::ErrorKind::InvalidData,
                                        "handshake for another torrent",
                                    ));
                                }
                                Ok::<_, std::io::Error>((stream, hs))
                            })
                            .await;
                            let Ok(Ok((stream, hs))) = hs else { return };
                            let handle = torrents
                                .read()
                                .expect("torrents lock")
                                .get(&hs.info_hash)
                                .cloned();
                            if let Some(h) = handle {
                                let _ = h.tx.send(TorrentCmd::Incoming(stream, addr, hs)).await;
                            }
                        });
                    }
                    Err(_) => {
                        // Session down: wait for a new transport (or retry after a while).
                        if let Ok(Err(_)) =
                            tokio::time::timeout(Duration::from_secs(2), gen.changed()).await
                        {
                            break;
                        }
                    }
                }
            }
        });
    }

    /// Enforces the active download/upload limits and ratio/seed-time limits.
    fn spawn_queue_manager(&self) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(2));
            loop {
                tick.tick().await;
                me.queue_round().await;
            }
        });
    }

    async fn queue_round(&self) {
        let s = self.settings();
        let order = self.order.read().expect("order lock").clone();
        let handles = self.torrents.read().expect("torrents lock").clone();
        let mut downloads = 0usize;
        let mut uploads = 0usize;
        for id in order {
            let Some(h) = handles.get(&id) else { continue };
            let snap = h.snapshot.borrow().clone();
            if snap.user_paused
                || matches!(
                    snap.state,
                    TorrentState::Error(_) | TorrentState::Checking(_)
                )
            {
                continue;
            }
            let complete = snap.progress >= 1.0 && snap.total_size > 0;
            // Ratio / seeding-time limits.
            if complete {
                let ratio_hit = s.ratio_limit.is_some_and(|r| r > 0.0 && snap.ratio >= r);
                let time_hit = s
                    .seed_time_limit
                    .is_some_and(|t| t.as_secs() > 0 && snap.seeding_secs >= t.as_secs());
                if ratio_hit || time_hit {
                    let _ = self.shared.events.send(EngineEvent::LimitReached {
                        id,
                        action: s.limit_action,
                    });
                    match s.limit_action {
                        LimitAction::Pause => {
                            let _ = h.tx.send(TorrentCmd::Pause).await;
                        }
                        LimitAction::Remove => {
                            let _ = self.remove(id, false).await;
                        }
                    }
                    continue;
                }
            }
            let slot_free = if complete {
                uploads += 1;
                uploads <= s.max_active_uploads.max(1)
            } else {
                downloads += 1;
                downloads <= s.max_active_downloads.max(1)
            };
            let _ = h.tx.send(TorrentCmd::SetQueued(!slot_free)).await;
        }
    }

    /// Adds a torrent or magnet.
    pub fn add(&self, source: Source, opts: AddOptions) -> Result<InfoHash, EngineError> {
        // Every tracker is kept (both networks); the torrent uses only those of its network.
        let (id, name, meta, mut trackers, magnet_uri, peers) = match source {
            Source::Metainfo(m) => (
                m.info_hash,
                m.name.clone(),
                Some(m.clone()),
                m.all_trackers().map(str::to_owned).collect::<Vec<_>>(),
                None,
                Vec::new(),
            ),
            Source::Magnet(mg) => {
                let peers: Vec<PeerAddr> = mg
                    .peers
                    .iter()
                    .filter_map(|p| match torrente_sam::Destination::from_b64(p) {
                        Ok(d) => Some(PeerAddr::Dest(Arc::new(d))),
                        Err(_) => p.parse::<std::net::SocketAddr>().ok().map(PeerAddr::Ip),
                    })
                    .collect();
                (
                    mg.info_hash,
                    mg.name.clone().unwrap_or_else(|| mg.info_hash.to_hex()),
                    None,
                    mg.trackers.clone(),
                    Some(mg.to_uri()),
                    peers,
                )
            }
        };
        if let Some(r) = &opts.resume {
            for t in &r.trackers {
                if !trackers.contains(t) {
                    trackers.push(t.clone());
                }
            }
        }
        trackers.truncate(256);
        let mut torrents = self.torrents.write().expect("torrents lock");
        if torrents.contains_key(&id) {
            return Err(EngineError::Duplicate);
        }
        let r = opts.resume.as_ref();
        let num = meta.as_ref().map(|m| m.num_pieces());
        let have = match (r.and_then(|r| r.have.as_ref()), num) {
            (Some(b), Some(n)) => Bitfield::from_bytes(b, n),
            _ => None,
        };
        let file_priorities = opts
            .file_priorities
            .clone()
            .or_else(|| {
                r.map(|r| {
                    r.file_priorities
                        .iter()
                        .map(|p| FilePriority::from_u8(*p))
                        .collect()
                })
            })
            .unwrap_or_default();
        let mut all_peers = peers;
        all_peers.extend(opts.extra_peers.iter().cloned());
        let init = Init {
            info_hash: id,
            name: r
                .map(|r| r.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or(name.clone()),
            meta,
            save_dir: opts.save_dir.clone(),
            trackers,
            peers: all_peers,
            paused: opts.paused,
            sequential: opts.sequential,
            file_priorities,
            have,
            uploaded: r.map(|r| r.uploaded).unwrap_or(0),
            downloaded: r.map(|r| r.downloaded).unwrap_or(0),
            added_at: r.map(|r| r.added_at).unwrap_or_else(unix_now),
            completed_at: r.and_then(|r| r.completed_at),
            seeding_secs: r.map(|r| r.seeding_secs).unwrap_or(0),
            down_limit: r.map(|r| r.down_limit).unwrap_or(0),
            up_limit: r.map(|r| r.up_limit).unwrap_or(0),
            magnet: magnet_uri.or_else(|| r.and_then(|r| r.magnet.clone())),
            choose_files: opts.choose_files || r.is_some_and(|r| r.awaiting_files),
            network: r.map(|r| r.network).unwrap_or(opts.network),
        };
        let handle = torrent::spawn(self.shared.clone(), init);
        torrents.insert(id, handle);
        self.order.write().expect("order lock").push(id);
        let _ = self
            .shared
            .events
            .send(EngineEvent::TorrentAdded { id, name });
        Ok(id)
    }

    fn handle(&self, id: InfoHash) -> Result<TorrentHandle, EngineError> {
        self.torrents
            .read()
            .expect("torrents lock")
            .get(&id)
            .cloned()
            .ok_or(EngineError::NotFound)
    }

    async fn send(&self, id: InfoHash, cmd: TorrentCmd) -> Result<(), EngineError> {
        self.handle(id)?
            .tx
            .send(cmd)
            .await
            .map_err(|_| EngineError::Closed)
    }

    /// Snapshots of all torrents in queue order.
    pub fn list(&self) -> Vec<TorrentSnapshot> {
        let torrents = self.torrents.read().expect("torrents lock");
        self.order
            .read()
            .expect("order lock")
            .iter()
            .filter_map(|id| torrents.get(id).map(|h| h.snapshot.borrow().clone()))
            .collect()
    }

    pub fn ids(&self) -> Vec<InfoHash> {
        self.order.read().expect("order lock").clone()
    }

    pub async fn detail(&self, id: InfoHash) -> Result<TorrentDetail, EngineError> {
        let (tx, rx) = oneshot::channel();
        self.send(id, TorrentCmd::Detail(tx)).await?;
        rx.await.map_err(|_| EngineError::Closed)
    }

    pub async fn resume_data(&self, id: InfoHash) -> Result<ResumeData, EngineError> {
        let (tx, rx) = oneshot::channel();
        self.send(id, TorrentCmd::Resume_(tx)).await?;
        rx.await.map_err(|_| EngineError::Closed)
    }

    pub async fn pause(&self, id: InfoHash) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::Pause).await
    }

    pub async fn resume(&self, id: InfoHash) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::Resume).await
    }

    /// Moves a torrent's data to `dir` and keeps sharing from there.
    pub async fn move_storage(&self, id: InfoHash, dir: PathBuf) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.send(id, TorrentCmd::Move(dir, tx))
            .await
            .map_err(|e| e.to_string())?;
        rx.await.map_err(|_| EngineError::Closed.to_string())?
    }

    pub async fn recheck(&self, id: InfoHash) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::Recheck).await
    }

    pub async fn announce_now(&self, id: InfoHash) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::AnnounceNow).await
    }

    pub async fn set_file_priority(
        &self,
        id: InfoHash,
        file: usize,
        p: FilePriority,
    ) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::SetFilePriority(file, p)).await
    }

    /// Sets every file's priority at once and starts a torrent that waited for the choice.
    pub async fn choose_files(
        &self,
        id: InfoHash,
        priorities: Vec<FilePriority>,
    ) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::ChooseFiles(priorities)).await
    }

    pub async fn set_sequential(&self, id: InfoHash, on: bool) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::SetSequential(on)).await
    }

    /// Per-torrent limits in bytes per second (0 = unlimited).
    pub async fn set_torrent_limits(
        &self,
        id: InfoHash,
        down: u64,
        up: u64,
    ) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::SetLimits(down, up)).await
    }

    pub async fn add_peers(
        &self,
        id: InfoHash,
        peers: Vec<PeerAddr>,
        source: PeerSource,
    ) -> Result<(), EngineError> {
        self.send(id, TorrentCmd::AddPeers(peers, source)).await
    }

    /// Removes a torrent, optionally deleting its downloaded data.
    pub async fn remove(&self, id: InfoHash, delete_data: bool) -> Result<(), EngineError> {
        let handle = self
            .torrents
            .write()
            .expect("torrents lock")
            .remove(&id)
            .ok_or(EngineError::NotFound)?;
        self.order.write().expect("order lock").retain(|x| *x != id);
        let (tx, rx) = oneshot::channel();
        if handle
            .tx
            .send(TorrentCmd::Stop(tx, delete_data))
            .await
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_secs(30), rx).await;
        }
        let _ = self.shared.events.send(EngineEvent::TorrentRemoved { id });
        Ok(())
    }

    /// Moves a torrent in the queue (lower position = earlier).
    pub fn move_in_queue(&self, id: InfoHash, up: bool) {
        let mut order = self.order.write().expect("order lock");
        if let Some(i) = order.iter().position(|x| *x == id) {
            let j = if up {
                i.saturating_sub(1)
            } else {
                (i + 1).min(order.len() - 1)
            };
            order.swap(i, j);
        }
    }

    /// Stops every torrent (announcing "stopped" where possible).
    pub async fn shutdown(&self) {
        for id in self.ids() {
            let handle = self
                .torrents
                .read()
                .expect("torrents lock")
                .get(&id)
                .cloned();
            if let Some(h) = handle {
                let (tx, rx) = oneshot::channel();
                if h.tx.send(TorrentCmd::Stop(tx, false)).await.is_ok() {
                    let _ = tokio::time::timeout(Duration::from_secs(5), rx).await;
                }
            }
        }
        self.torrents.write().expect("torrents lock").clear();
    }
}

/// Runs a closure when dropped.
struct Defer<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for Defer<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}
