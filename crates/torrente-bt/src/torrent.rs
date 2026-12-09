//! The torrent actor: one task per torrent that owns its piece state, peers, trackers and
//! statistics. Peer tasks and helper jobs talk to it through channels, so no lock is held
//! across awaits and the logic stays sequential and testable.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use rand::seq::IndexedRandom;
use sha1::{Digest, Sha1};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use crate::engine::{EngineEvent, EngineShared};
use crate::ext::{self, ExtHandshake, MetadataMsg};
use crate::metainfo::{InfoHash, Metainfo};
use crate::peer::{self, Limiters, PeerCmd, PeerCtx, PeerEvent, PeerStats};
use crate::pieces::{Bitfield, BlockReq, BlockResult, PieceManager, Priority};
use crate::ratelimit::{Meter, RateLimiter};
use crate::storage::{hash_piece, Storage};
use crate::tracker::{self, AnnounceRequest, Event, I2P_FAKE_PORT};
use crate::transport::{BoxStream, Network, PeerAddr};
use crate::wire::Handshake;

const MAX_KNOWN_PEERS: usize = 2000;
const MAX_CONNECTING: usize = 8;
const CHOKE_INTERVAL: Duration = Duration::from_secs(10);
const OPTIMISTIC_INTERVAL: Duration = Duration::from_secs(30);
pub const DHT_INTERVAL: Duration = Duration::from_secs(15 * 60);
const DHT_INTERVAL_FEW: Duration = Duration::from_secs(5 * 60);
/// Default interval between PEX messages (BEP 11: at most one per minute).
pub const PEX_INTERVAL: Duration = Duration::from_secs(60);
const UPLOAD_SLOTS: usize = 4;
const ANNOUNCE_TIMEOUT: Duration = Duration::from_secs(120);

/// Per-file download priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilePriority {
    Skip,
    Normal,
    High,
}

impl FilePriority {
    pub fn to_u8(self) -> u8 {
        match self {
            FilePriority::Skip => 0,
            FilePriority::Normal => 1,
            FilePriority::High => 2,
        }
    }
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => FilePriority::Skip,
            2 => FilePriority::High,
            _ => FilePriority::Normal,
        }
    }
    pub fn next(self) -> Self {
        match self {
            FilePriority::Normal => FilePriority::High,
            FilePriority::High => FilePriority::Skip,
            FilePriority::Skip => FilePriority::Normal,
        }
    }
}

/// Where a peer address came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerSource {
    Tracker,
    Pex,
    Dht,
    Incoming,
    Manual,
    Magnet,
}

impl PeerSource {
    pub fn label(self) -> &'static str {
        match self {
            PeerSource::Tracker => "tracker",
            PeerSource::Pex => "pex",
            PeerSource::Dht => "dht",
            PeerSource::Incoming => "in",
            PeerSource::Manual => "manual",
            PeerSource::Magnet => "magnet",
        }
    }
}

/// Visible state of a torrent.
#[derive(Debug, Clone, PartialEq)]
pub enum TorrentState {
    FetchingMetadata,
    Checking(f32),
    Downloading,
    Seeding,
    /// All wanted files done, some files skipped.
    Completed,
    Paused,
    Queued,
    /// The kill switch is holding all traffic until I2P is back.
    Blocked,
    Error(String),
}

impl TorrentState {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            TorrentState::Downloading
                | TorrentState::Seeding
                | TorrentState::Completed
                | TorrentState::FetchingMetadata
        )
    }
}

/// Summary for lists (published once per second).
#[derive(Debug, Clone)]
pub struct TorrentSnapshot {
    pub id: InfoHash,
    pub name: String,
    pub state: TorrentState,
    /// Bytes of wanted files, and how many of them we have.
    pub wanted_size: u64,
    pub total_size: u64,
    pub have_bytes: u64,
    pub progress: f64,
    pub downloaded: u64,
    pub uploaded: u64,
    pub down_rate: u64,
    pub up_rate: u64,
    pub peers: u32,
    pub seeds: u32,
    pub known_peers: u32,
    /// Mean measured round trip to connected peers (0 = none measured yet). Over I2P this is
    /// dominated by the tunnels of both ends.
    pub avg_rtt_ms: u32,
    pub eta: Option<Duration>,
    pub ratio: f64,
    pub sequential: bool,
    pub save_dir: PathBuf,
    pub private: bool,
    pub added_at: u64,
    pub completed_at: Option<u64>,
    pub seeding_secs: u64,
    pub user_paused: bool,
    pub queued: bool,
    pub down_limit: u64,
    pub up_limit: u64,
    pub num_files: usize,
    /// Added with "choose the files first": paused until the user picks them.
    pub awaiting_files: bool,
    /// The network this torrent uses.
    pub network: Network,
    /// How long it has been looking for peers without ever knowing one (active time only).
    pub lonely: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct FileDetail {
    pub path: PathBuf,
    pub size: u64,
    pub done: u64,
    pub priority: FilePriority,
}

#[derive(Debug, Clone)]
pub struct PeerDetail {
    pub addr: String,
    pub source: PeerSource,
    pub outgoing: bool,
    pub progress: f64,
    pub down_rate: u64,
    pub up_rate: u64,
    pub downloaded: u64,
    pub uploaded: u64,
    pub rtt_ms: u64,
    pub queue: u32,
    pub outstanding: u32,
    /// D: we download (interested & unchoked), U: we upload, c/C: choked by/choking, i/I.
    pub flags: String,
}

#[derive(Debug, Clone)]
pub struct TrackerDetail {
    pub url: String,
    pub status: String,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub last_peers: usize,
    pub next_announce: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct TorrentDetail {
    pub snapshot: TorrentSnapshot,
    pub files: Vec<FileDetail>,
    pub peers: Vec<PeerDetail>,
    pub trackers: Vec<TrackerDetail>,
    pub piece_length: u64,
    pub num_pieces: u32,
    pub have: Vec<u8>,
    pub partial: Vec<(u32, u32, u32)>,
    pub availability: Vec<u16>,
    pub comment: Option<String>,
    pub magnet: String,
    pub hash_fails: u32,
    pub wasted: u64,
}

/// What is needed to restore a torrent after a restart.
#[derive(Debug, Clone)]
pub struct ResumeData {
    pub info_hash: InfoHash,
    pub name: String,
    pub torrent: Option<Vec<u8>>,
    pub magnet: Option<String>,
    pub save_dir: PathBuf,
    pub have: Option<Vec<u8>>,
    pub file_priorities: Vec<u8>,
    pub sequential: bool,
    pub paused: bool,
    pub uploaded: u64,
    pub downloaded: u64,
    pub added_at: u64,
    pub completed_at: Option<u64>,
    pub seeding_secs: u64,
    pub down_limit: u64,
    pub up_limit: u64,
    pub trackers: Vec<String>,
    /// Network the torrent was on.
    pub network: Network,
    /// Still waiting for the user's choice of files.
    pub awaiting_files: bool,
}

/// Commands to a torrent actor.
pub enum TorrentCmd {
    Pause,
    Resume,
    SetQueued(bool),
    Recheck,
    /// Move the data to another folder (peers are disconnected meanwhile).
    Move(PathBuf, oneshot::Sender<Result<(), String>>),
    Stop(oneshot::Sender<()>, bool),
    SetFilePriority(usize, FilePriority),
    /// Moves the torrent to another network (closes everything on the old one first).
    SetNetwork(Network),
    /// The user's choice of files for a torrent awaiting it; starts the download.
    ChooseFiles(Vec<FilePriority>),
    SetSequential(bool),
    SetLimits(u64, u64),
    AddPeers(Vec<PeerAddr>, PeerSource),
    Incoming(BoxStream, PeerAddr, Handshake),
    Detail(oneshot::Sender<TorrentDetail>),
    Resume_(oneshot::Sender<ResumeData>),
    AnnounceNow,
}

/// Results of helper jobs spawned by the actor.
enum Internal {
    /// A finished handshake; `bool` = we opened the connection.
    Connected(PeerAddr, BoxStream, Handshake, bool),
    ConnectFailed([u8; 32], String),
    /// Piece verified (and written when ok); the buffer comes back for reuse.
    PieceDone(u32, bool, u64, Vec<u8>),
    CheckDone(Bitfield),
    CheckProgress(u32),
    Moved(
        Result<(PathBuf, Arc<Storage>), String>,
        oneshot::Sender<Result<(), String>>,
    ),
    /// Tracker answer; the first number is the network generation it was sent in.
    Announced(u64, usize, Result<tracker::AnnounceResponse, String>),
    DhtDone(u64, Vec<PeerAddr>),
}

struct PeerEntry {
    addr: PeerAddr,
    tx: mpsc::Sender<PeerCmd>,
    stats: Arc<PeerStats>,
    bitfield: Option<Bitfield>,
    pending_bitfield: Option<Bytes>,
    outstanding: HashSet<BlockReq>,
    peer_choking: bool,
    peer_interested: bool,
    am_choking: bool,
    am_interested: bool,
    ext: Option<ExtHandshake>,
    source: PeerSource,
    outgoing: bool,
    connected_at: Instant,
    /// Peers already sent to this one by PEX.
    pex_sent: HashMap<[u8; 32], PeerAddr>,
    /// Upload bytes of this connection already added to the torrent meter.
    up_seen: u64,
    conn: u64,
}

struct Known {
    addr: PeerAddr,
    source: PeerSource,
    failures: u32,
    next_try: Instant,
}

struct TrackerState {
    url: String,
    next: Instant,
    interval: Duration,
    announcing: bool,
    started: bool,
    failures: u32,
    status: String,
    seeders: Option<u32>,
    leechers: Option<u32>,
    last_peers: usize,
}

/// Metadata download for magnet links (BEP 9).
struct MetaFetch {
    size: Option<usize>,
    /// Each received piece with the peer that sent it.
    pieces: Vec<Option<(Vec<u8>, [u8; 32])>>,
    requested: HashMap<u32, (Instant, [u8; 32])>,
    last_progress: Instant,
    /// Failed rounds each peer took part in (several peers mixed: culprit unknown).
    strikes: HashMap<[u8; 32], u32>,
    /// After a mixed failed round, every piece comes from a single peer, so the next
    /// failure identifies the liar exactly.
    single_source: bool,
}

impl MetaFetch {
    fn new() -> Self {
        MetaFetch {
            size: None,
            pieces: Vec::new(),
            requested: HashMap::new(),
            last_progress: Instant::now(),
            strikes: HashMap::new(),
            single_source: false,
        }
    }

    /// Drops everything a peer supplied or was asked for (it left, refused or stalled), so a
    /// silent single source cannot lock the fetch.
    fn drop_peer(&mut self, key: [u8; 32]) {
        self.requested.retain(|_, (_, k)| *k != key);
        for p in self.pieces.iter_mut() {
            if p.as_ref().is_some_and(|(_, k)| *k == key) {
                *p = None;
            }
        }
    }

    /// The peer already supplying this round, if any.
    fn source(&self) -> Option<[u8; 32]> {
        self.pieces
            .iter()
            .flatten()
            .map(|(_, k)| *k)
            .chain(self.requested.values().map(|(_, k)| *k))
            .next()
    }

    /// Forgets the size and every piece (a peer lied about the size or the content).
    fn reset(&mut self) {
        self.size = None;
        self.pieces.clear();
        self.requested.clear();
        self.last_progress = Instant::now();
    }
}

/// How long metadata may make no progress before the advertised size is distrusted.
const METADATA_STALL: Duration = Duration::from_secs(120);

pub(crate) struct Init {
    pub info_hash: InfoHash,
    pub name: String,
    pub meta: Option<Arc<Metainfo>>,
    pub save_dir: PathBuf,
    pub trackers: Vec<String>,
    pub peers: Vec<PeerAddr>,
    pub paused: bool,
    pub sequential: bool,
    pub file_priorities: Vec<FilePriority>,
    pub have: Option<Bitfield>,
    pub uploaded: u64,
    pub downloaded: u64,
    pub added_at: u64,
    pub completed_at: Option<u64>,
    pub seeding_secs: u64,
    pub down_limit: u64,
    pub up_limit: u64,
    pub magnet: Option<String>,
    pub choose_files: bool,
    pub network: Network,
}

/// Handle kept by the engine.
#[derive(Clone)]
pub struct TorrentHandle {
    pub tx: mpsc::Sender<TorrentCmd>,
    pub snapshot: watch::Receiver<TorrentSnapshot>,
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

struct Actor {
    shared: Arc<EngineShared>,
    id: InfoHash,
    name: String,
    meta: Option<Arc<Metainfo>>,
    metadata_bytes: Option<Arc<Vec<u8>>>,
    magnet: Option<String>,
    save_dir: PathBuf,
    storage: Option<Arc<Storage>>,
    /// Data being moved to another folder (no peers, no writes).
    moving: bool,
    pm: Option<PieceManager>,
    file_prio: Vec<FilePriority>,
    completed_files: HashSet<usize>,
    peers: HashMap<[u8; 32], PeerEntry>,
    connecting: HashSet<[u8; 32]>,
    known: HashMap<[u8; 32], Known>,
    trackers: Vec<TrackerState>,
    fetch: Option<MetaFetch>,
    user_paused: bool,
    queued: bool,
    checking: Option<f32>,
    error: Option<String>,
    sequential: bool,
    limiter_down: Arc<RateLimiter>,
    limiter_up: Arc<RateLimiter>,
    down: Meter,
    up: Meter,
    prev_downloaded: u64,
    prev_uploaded: u64,
    added_at: u64,
    completed_at: Option<u64>,
    seeding_secs: u64,
    hash_fails: u32,
    wasted: u64,
    optimistic: Option<[u8; 32]>,
    last_choke: Instant,
    last_optimistic: Instant,
    last_pex: Instant,
    /// Next DHT lookup; `dht_running` while one is in flight.
    next_dht: Instant,
    dht_running: bool,
    internal_tx: mpsc::UnboundedSender<Internal>,
    peer_tx: mpsc::Sender<PeerEvent>,
    snap_tx: watch::Sender<TorrentSnapshot>,
    stopping: bool,
    /// Peers that sent bad data (forged metadata): never contacted again by this torrent.
    banned: HashSet<[u8; 32]>,
    next_conn: u64,
    /// Waits for the user's choice of files (paused as soon as the metadata is known).
    awaiting_files: bool,
    /// Active time spent without knowing a single peer; reset by a pause or the kill switch.
    lonely_since: Option<Instant>,
    /// The network in use, every tracker known (both networks) and whether the network just
    /// changed (the run loop then watches the other kill switch).
    network: Network,
    all_trackers: Vec<String>,
    network_changed: bool,
    /// Bumped on every network change: late answers from the old network are ignored.
    net_gen: u64,
    found_peer: bool,
}

/// The trackers a torrent announces to on `net`: those of its own that belong to that
/// network, or the default list of the network when it has none (never for private
/// torrents, whose trackers are their own business).
fn tracker_states(
    all: &[String],
    net: Network,
    s: &crate::engine::EngineSettings,
    private: bool,
) -> Vec<TrackerState> {
    let mut urls = tracker::usable_trackers(net, all.iter().map(String::as_str));
    if urls.is_empty() && !private {
        urls = match net {
            Network::I2p if s.add_default_trackers => {
                tracker::i2p_trackers(s.default_trackers.iter().map(String::as_str))
            }
            Network::Clear => {
                tracker::clear_trackers(s.clear_default_trackers.iter().map(String::as_str))
            }
            _ => Vec::new(),
        };
    }
    let now = Instant::now();
    urls.into_iter()
        .map(|u| TrackerState {
            url: u,
            next: now,
            interval: Duration::from_secs(1800),
            announcing: false,
            started: false,
            failures: 0,
            status: "waiting".into(),
            seeders: None,
            leechers: None,
            last_peers: 0,
        })
        .collect()
}

pub(crate) fn spawn(shared: Arc<EngineShared>, init: Init) -> TorrentHandle {
    let (tx, cmd_rx) = mpsc::channel(64);
    let (internal_tx, internal_rx) = mpsc::unbounded_channel();
    let (peer_tx, peer_rx) = mpsc::channel(1024);
    let placeholder = TorrentSnapshot {
        id: init.info_hash,
        name: init.name.clone(),
        state: TorrentState::Queued,
        wanted_size: 0,
        total_size: 0,
        have_bytes: 0,
        progress: 0.0,
        downloaded: init.downloaded,
        uploaded: init.uploaded,
        down_rate: 0,
        up_rate: 0,
        peers: 0,
        seeds: 0,
        known_peers: 0,
        avg_rtt_ms: 0,
        eta: None,
        ratio: 0.0,
        sequential: init.sequential,
        save_dir: init.save_dir.clone(),
        private: false,
        added_at: init.added_at,
        completed_at: init.completed_at,
        seeding_secs: init.seeding_secs,
        user_paused: init.paused,
        queued: false,
        down_limit: init.down_limit,
        up_limit: init.up_limit,
        num_files: 0,
        awaiting_files: init.choose_files,
        network: init.network,
        lonely: None,
    };
    let (snap_tx, snapshot) = watch::channel(placeholder);
    let now = Instant::now();
    let private = init.meta.as_ref().is_some_and(|m| m.private);
    let trackers = tracker_states(&init.trackers, init.network, &shared.settings(), private);
    let mut actor = Actor {
        shared,
        id: init.info_hash,
        name: init.name,
        meta: None,
        metadata_bytes: None,
        magnet: init.magnet,
        save_dir: init.save_dir,
        storage: None,
        moving: false,
        pm: None,
        file_prio: init.file_priorities.clone(),
        completed_files: HashSet::new(),
        peers: HashMap::new(),
        connecting: HashSet::new(),
        known: HashMap::new(),
        trackers,
        fetch: None,
        user_paused: init.paused,
        queued: false,
        checking: None,
        error: None,
        sequential: init.sequential,
        limiter_down: Arc::new(RateLimiter::new(init.down_limit)),
        limiter_up: Arc::new(RateLimiter::new(init.up_limit)),
        down: Meter::default(),
        up: Meter::default(),
        prev_downloaded: init.downloaded,
        prev_uploaded: init.uploaded,
        added_at: init.added_at,
        completed_at: init.completed_at,
        seeding_secs: init.seeding_secs,
        hash_fails: 0,
        wasted: 0,
        optimistic: None,
        last_choke: now,
        last_optimistic: now,
        last_pex: now,
        next_dht: now,
        dht_running: false,
        internal_tx,
        peer_tx,
        snap_tx,
        stopping: false,
        banned: HashSet::new(),
        next_conn: 0,
        awaiting_files: init.choose_files,
        lonely_since: None,
        found_peer: false,
        network: init.network,
        all_trackers: init.trackers,
        network_changed: false,
        net_gen: 0,
    };
    actor.add_known(init.peers, PeerSource::Magnet);
    match init.meta {
        Some(m) => actor.set_meta(m, init.have),
        None => actor.fetch = Some(MetaFetch::new()),
    }
    actor.publish();
    tokio::spawn(actor.run(cmd_rx, internal_rx, peer_rx));
    TorrentHandle { tx, snapshot }
}

impl Actor {
    /// The kill switch of this torrent's network is released.
    fn online(&self) -> bool {
        *self.shared.online_for(self.network).borrow()
    }

    fn transport(&self) -> Option<Arc<dyn crate::transport::Transport>> {
        self.shared.transport_for(self.network)
    }

    fn our_id(&self) -> [u8; 20] {
        self.shared.peer_id_for(self.network)
    }

    fn active(&self) -> bool {
        !self.moving
            && !self.user_paused
            && !self.queued
            && self.checking.is_none()
            && self.error.is_none()
            && !self.stopping
            && self.online()
    }

    /// Peer exchange for this torrent (never for private torrents).
    fn pex_enabled(&self, s: &crate::engine::EngineSettings) -> bool {
        !self.private()
            && match self.network {
                Network::I2p => s.pex,
                Network::Clear => s.clear_pex,
            }
    }

    fn private(&self) -> bool {
        self.meta.as_ref().is_some_and(|m| m.private)
    }

    fn set_meta(&mut self, meta: Arc<Metainfo>, have: Option<Bitfield>) {
        self.name = meta.name.clone();
        if self.file_prio.len() != meta.files.len() {
            self.file_prio = vec![FilePriority::Normal; meta.files.len()];
        }
        let storage = match Storage::new(&self.save_dir, &meta, self.shared.settings().preallocate)
        {
            Ok(s) => Arc::new(s),
            Err(e) => {
                self.error = Some(format!("storage: {e}"));
                self.meta = Some(meta);
                return;
            }
        };
        let mut pm = PieceManager::new(
            meta.num_pieces(),
            meta.piece_length,
            meta.total_length,
            self.shared.settings().cache_bytes,
        );
        self.metadata_bytes = Some(Arc::new(meta.info_bytes.clone()));
        self.meta = Some(meta.clone());
        self.storage = Some(storage.clone());
        let have_valid = have.filter(|h| h.len() == meta.num_pieces());
        match have_valid {
            Some(h) => {
                storage.set_have(&h);
                pm.set_have(h);
                self.pm = Some(pm);
                self.apply_priorities();
                self.mark_completed_files(false);
            }
            None => {
                self.pm = Some(pm);
                self.apply_priorities();
                // Check existing data only if something is on disk.
                let any = (0..meta.files.len()).any(|i| storage.on_disk_len(i) > 0);
                if any {
                    self.start_check();
                }
            }
        }
        // Peers connected during metadata fetch learn the metadata now.
        let bf = self.pm.as_ref().map(|p| p.have().clone());
        for (k, p) in self.peers.iter_mut() {
            let _ = p.tx.try_send(PeerCmd::MetaReady {
                storage: storage.clone(),
                metadata: self.metadata_bytes.clone().expect("metadata"),
                bitfield: bf.clone().expect("pm"),
            });
            if let Some(raw) = p.pending_bitfield.take() {
                p.bitfield = Bitfield::from_bytes(&raw, meta.num_pieces());
            }
            if p.bitfield.is_none() {
                p.bitfield = Some(Bitfield::new(meta.num_pieces()));
            }
            let _ = k;
        }
        let bfs: Vec<Bitfield> = self
            .peers
            .values()
            .filter_map(|p| p.bitfield.clone())
            .collect();
        if let Some(pm) = self.pm.as_mut() {
            for b in &bfs {
                pm.peer_bitfield(b);
            }
        }
        self.update_all_interest();
        if self.awaiting_files {
            let real_files = meta.files.iter().filter(|f| !f.padding).count();
            if real_files <= 1 {
                // Nothing to choose.
                self.awaiting_files = false;
            } else if !self.user_paused {
                // Hold here, before a single piece is requested, until the user picks.
                self.user_paused = true;
                self.close_all_peers();
                self.announce_all(Event::Stopped);
            }
        }
    }

    fn apply_priorities(&mut self) {
        let (Some(meta), Some(pm)) = (&self.meta, self.pm.as_mut()) else {
            return;
        };
        let mut prio = vec![Priority::Skip; meta.num_pieces() as usize];
        for (fi, f) in meta.files.iter().enumerate() {
            if f.padding {
                continue;
            }
            let p = match self
                .file_prio
                .get(fi)
                .copied()
                .unwrap_or(FilePriority::Normal)
            {
                FilePriority::Skip => continue,
                FilePriority::Normal => Priority::Normal,
                FilePriority::High => Priority::High,
            };
            if let Some((a, b)) = meta.pieces_for_file(fi) {
                for i in a..=b {
                    if p > prio[i as usize] {
                        prio[i as usize] = p;
                    }
                }
            }
        }
        pm.set_priorities(prio);
    }

    fn start_check(&mut self) {
        let (Some(storage), Some(meta)) = (self.storage.clone(), self.meta.clone()) else {
            return;
        };
        self.checking = Some(0.0);
        self.close_all_peers();
        let tx = self.internal_tx.clone();
        let hashes = Arc::new(meta.pieces.clone());
        tokio::spawn(async move {
            let ptx = tx.clone();
            let bf = storage
                .check(hashes, move |i| {
                    let _ = ptx.send(Internal::CheckProgress(i));
                })
                .await;
            let _ = tx.send(Internal::CheckDone(bf));
        });
    }

    fn close_all_peers(&mut self) {
        for p in self.peers.values() {
            let _ = p.tx.try_send(PeerCmd::Close);
        }
    }

    fn add_known(&mut self, peers: Vec<PeerAddr>, source: PeerSource) {
        let me = self.transport().map(|t| t.local().hash());
        let now = Instant::now();
        for p in peers {
            // Peers of the other network are never contacted (and never mixed).
            if p.network() != self.network {
                continue;
            }
            let h = p.hash();
            if Some(h) == me || self.banned.contains(&h) {
                continue;
            }
            let full = self.known.len() >= MAX_KNOWN_PEERS;
            match self.known.get_mut(&h) {
                Some(k) => {
                    k.addr = k.addr.clone().richer(p);
                    if source == PeerSource::Manual {
                        k.next_try = now;
                        k.failures = 0;
                    }
                }
                None if !full => {
                    self.known.insert(
                        h,
                        Known {
                            addr: p,
                            source,
                            failures: 0,
                            next_try: now,
                        },
                    );
                }
                None => {}
            }
        }
    }

    async fn run(
        mut self,
        mut cmd_rx: mpsc::Receiver<TorrentCmd>,
        mut internal_rx: mpsc::UnboundedReceiver<Internal>,
        mut peer_rx: mpsc::Receiver<PeerEvent>,
    ) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut online = self.shared.online_for(self.network);
        let mut stop_reply: Option<(oneshot::Sender<()>, bool)> = None;
        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    if let TorrentCmd::Stop(reply, delete) = cmd {
                        stop_reply = Some((reply, delete));
                        break;
                    }
                    self.handle_cmd(cmd);
                    if std::mem::take(&mut self.network_changed) {
                        online = self.shared.online_for(self.network);
                        online.borrow_and_update();
                    }
                }
                Some(ev) = peer_rx.recv() => self.handle_peer(ev),
                Some(i) = internal_rx.recv() => self.handle_internal(i),
                changed = online.changed() => {
                    if changed.is_err() { break; }
                    if !*online.borrow() {
                        // Kill switch: drop every connection immediately.
                        self.close_all_peers();
                        if let Some(pm) = self.pm.as_mut() { pm.reset_requests(); }
                    } else {
                        // Session back: announce and reconnect right away.
                        let now = Instant::now();
                        for t in &mut self.trackers { t.next = now; }
                        for k in self.known.values_mut() { k.next_try = now; k.failures = 0; }
                    }
                }
                _ = tick.tick() => self.on_tick(),
            }
        }
        self.stopping = true;
        self.close_all_peers();
        // Best-effort "stopped" announce, without waiting for it.
        self.announce_all(Event::Stopped);
        if let Some((reply, delete)) = stop_reply {
            if let Some(s) = &self.storage {
                s.close();
                if delete {
                    let _ = s.delete_files();
                }
            }
            let _ = reply.send(());
        }
    }

    fn handle_cmd(&mut self, cmd: TorrentCmd) {
        match cmd {
            TorrentCmd::Pause => {
                self.user_paused = true;
                self.close_all_peers();
                self.announce_all(Event::Stopped);
            }
            TorrentCmd::Resume => {
                self.awaiting_files = false;
                self.user_paused = false;
                self.error = None;
                for t in &mut self.trackers {
                    t.next = Instant::now();
                    t.started = false;
                }
            }
            TorrentCmd::SetQueued(q) => {
                if q != self.queued {
                    self.queued = q;
                    if q {
                        self.close_all_peers();
                    } else {
                        for t in &mut self.trackers {
                            t.next = Instant::now();
                        }
                    }
                }
            }
            TorrentCmd::Recheck => self.start_check(),
            TorrentCmd::Move(dir, reply) => self.start_move(dir, reply),
            TorrentCmd::Stop(..) => {}
            TorrentCmd::SetNetwork(net) => self.switch_network(net),
            TorrentCmd::ChooseFiles(prio) => {
                // One flag per file the user sees (padding files are hidden).
                if let Some(m) = self.meta.as_ref() {
                    let real: Vec<usize> = (0..m.files.len())
                        .filter(|&i| !m.files[i].padding)
                        .collect();
                    if real.len() == prio.len() {
                        let mut full = vec![FilePriority::Normal; m.files.len()];
                        for (k, &i) in real.iter().enumerate() {
                            full[i] = prio[k];
                        }
                        self.file_prio = full;
                        self.apply_priorities();
                    }
                }
                self.awaiting_files = false;
                self.user_paused = false;
                self.error = None;
                for t in &mut self.trackers {
                    t.next = Instant::now();
                    t.started = false;
                }
                self.update_all_interest();
            }
            TorrentCmd::SetFilePriority(shown, p) => {
                // `shown` counts the files the user sees (padding files are hidden).
                let i = self.meta.as_ref().and_then(|m| {
                    (0..m.files.len())
                        .filter(|&i| !m.files[i].padding)
                        .nth(shown)
                });
                let Some(i) = i else { return };
                if i < self.file_prio.len() {
                    let was_complete = self.pm.as_ref().is_some_and(|pm| pm.is_complete());
                    self.file_prio[i] = p;
                    self.apply_priorities();
                    self.update_all_interest();
                    let wants_more = !self.pm.as_ref().is_some_and(|pm| pm.is_complete());
                    if was_complete && wants_more {
                        // Peers dropped while we had everything we wanted (seed to seed)
                        // may have what we want now: retry the healthy ones at once.
                        let now = Instant::now();
                        for kn in self.known.values_mut().filter(|k| k.failures == 0) {
                            kn.next_try = kn.next_try.min(now);
                        }
                    }
                }
            }
            TorrentCmd::SetSequential(s) => self.sequential = s,
            TorrentCmd::SetLimits(d, u) => {
                self.limiter_down.set_rate(d);
                self.limiter_up.set_rate(u);
            }
            TorrentCmd::AddPeers(p, src) => {
                if src == PeerSource::Pex || src == PeerSource::Dht {
                    if !self.private() {
                        self.add_known(p, src);
                    }
                } else {
                    self.add_known(p, src);
                }
            }
            TorrentCmd::Incoming(stream, addr, hs) => self.incoming(stream, addr, hs),
            TorrentCmd::Detail(reply) => {
                let _ = reply.send(self.detail());
            }
            TorrentCmd::Resume_(reply) => {
                let _ = reply.send(self.resume_data());
            }
            TorrentCmd::AnnounceNow => {
                for t in &mut self.trackers {
                    t.next = Instant::now();
                }
            }
        }
    }

    /// Whether a connection with this peer may be set up. A peer we are already connected
    /// to passes: [`start_peer`](Self::start_peer) decides which of the two survives.
    fn can_accept_peer(&self, key: &[u8; 32]) -> bool {
        let s = self.shared.settings();
        self.active()
            && !self.banned.contains(key)
            && (self.peers.contains_key(key)
                || (self.peers.len() < s.max_peers_per_torrent
                    && self.shared.global_peers.load(Ordering::Relaxed) < s.max_peers_global))
    }

    /// Removes a peer from the actor's state (the connection task is told to close).
    fn detach_peer(&mut self, key: &[u8; 32], outstanding: &[BlockReq]) -> Option<PeerEntry> {
        let p = self.peers.remove(key)?;
        let _ = p.tx.try_send(PeerCmd::Close);
        self.shared.global_peers.fetch_sub(1, Ordering::Relaxed);
        if let Some(pm) = self.pm.as_mut() {
            for r in outstanding.iter().chain(p.outstanding.iter()) {
                pm.cancel(r);
            }
            if let Some(bf) = &p.bitfield {
                pm.peer_gone(bf);
            }
        }
        if let Some(f) = self.fetch.as_mut() {
            if f.single_source {
                f.drop_peer(*key);
            } else {
                f.requested.retain(|_, (_, k)| k != key);
            }
        }
        Some(p)
    }

    fn incoming(&mut self, mut stream: BoxStream, addr: PeerAddr, hs: Handshake) {
        let key = addr.hash();
        // A connection from the other network is dropped without an answer: replying would
        // tell that peer this torrent is also shared from here.
        if addr.network() != self.network || !self.can_accept_peer(&key) {
            return;
        }
        let our = Handshake::new(self.id, self.our_id());
        let tx = self.internal_tx.clone();
        // Reply to the handshake off the actor loop.
        tokio::spawn(async move {
            if crate::wire::write_handshake(&mut stream, &our)
                .await
                .is_ok()
            {
                let _ = tx.send(Internal::Connected(addr, stream, hs, false));
            }
        });
        self.add_known(Vec::new(), PeerSource::Incoming);
    }

    fn start_peer(&mut self, addr: PeerAddr, stream: BoxStream, hs: Handshake, outgoing: bool) {
        let key = addr.hash();
        if !self.active() {
            return;
        }
        if addr.network() != self.network {
            return;
        }
        if let Some(existing) = self.peers.get(&key) {
            // Two connections with the same peer (both dialled at once). Both sides keep the
            // one opened by the peer with the lower destination hash (I2P) or peer ID (normal
            // network, where nobody knows their own public address), so they agree.
            let preferred_outgoing = match self.network {
                Network::I2p => self
                    .transport()
                    .map(|t| t.local().hash())
                    .is_some_and(|me| me < key),
                Network::Clear => self.our_id() < hs.peer_id,
            };
            let new_ok = outgoing == preferred_outgoing;
            let old_ok = existing.outgoing == preferred_outgoing;
            if !new_ok || old_ok {
                return; // the new stream is dropped
            }
            self.detach_peer(&key, &[]);
        }
        self.next_conn += 1;
        let conn = self.next_conn;
        let s = self.shared.settings();
        let (tx, rx) = mpsc::channel(256);
        let stats = Arc::new(PeerStats::default());
        let ctx = PeerCtx {
            key,
            conn,
            info_hash: self.id,
            events: self.peer_tx.clone(),
            online: self.shared.online_for(self.network),
            limiters: Limiters {
                global_down: self.shared.limit_down.clone(),
                global_up: self.shared.limit_up.clone(),
                torrent_down: self.limiter_down.clone(),
                torrent_up: self.limiter_up.clone(),
            },
            stats: stats.clone(),
            storage: self.storage.clone(),
            metadata: self.metadata_bytes.clone(),
            bitfield: self.pm.as_ref().map(|p| p.have().clone()),
            pex: self.pex_enabled(&s),
            dht_port: if self.private() || self.network != Network::I2p {
                None
            } else {
                s.dht_port
            },
            net: self.network,
        };
        self.shared.global_peers.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(peer::run(ctx, stream, hs.supports_extensions(), rx));
        let source = self
            .known
            .get(&key)
            .map(|k| k.source)
            .unwrap_or(PeerSource::Incoming);
        if let Some(k) = self.known.get_mut(&key) {
            k.failures = 0;
        } else if self.known.len() < MAX_KNOWN_PEERS {
            self.known.insert(
                key,
                Known {
                    addr: addr.clone(),
                    source: PeerSource::Incoming,
                    failures: 0,
                    next_try: Instant::now(),
                },
            );
        }
        let n = self.meta.as_ref().map(|m| m.num_pieces());
        self.peers.insert(
            key,
            PeerEntry {
                addr,
                tx,
                stats,
                bitfield: n.map(Bitfield::new),
                pending_bitfield: None,
                outstanding: HashSet::new(),
                peer_choking: true,
                peer_interested: false,
                am_choking: true,
                am_interested: false,
                ext: None,
                source,
                outgoing,
                connected_at: Instant::now(),
                pex_sent: HashMap::new(),
                up_seen: 0,
                conn,
            },
        );
    }

    fn handle_internal(&mut self, i: Internal) {
        match i {
            Internal::Connected(addr, stream, hs, outgoing) => {
                if outgoing {
                    self.connecting.remove(&addr.hash());
                }
                if self.can_accept_peer(&addr.hash()) {
                    self.start_peer(addr, stream, hs, outgoing);
                }
            }
            Internal::ConnectFailed(key, _e) => {
                self.connecting.remove(&key);
                if let Some(k) = self.known.get_mut(&key) {
                    k.failures += 1;
                    let backoff = 60u64.saturating_mul(1 << k.failures.min(6));
                    k.next_try = Instant::now() + Duration::from_secs(backoff);
                    if k.failures > 8 {
                        self.known.remove(&key);
                    }
                }
            }
            Internal::PieceDone(index, ok, len, buf) => {
                if let Some(pm) = self.pm.as_mut() {
                    pm.recycle(buf);
                }
                self.piece_done(index, ok, len)
            }
            Internal::Moved(res, reply) => {
                self.moving = false;
                let out = match res {
                    Ok((dir, storage)) => {
                        self.save_dir = dir.clone();
                        self.storage = Some(storage);
                        let _ = self
                            .shared
                            .events
                            .send(EngineEvent::StorageMoved { id: self.id, dir });
                        self.publish();
                        Ok(())
                    }
                    Err(e) => Err(e),
                };
                let _ = reply.send(out);
            }
            Internal::CheckProgress(i) => {
                if let (Some(c), Some(m)) = (self.checking.as_mut(), &self.meta) {
                    *c = (*c).max((i + 1) as f32 / m.num_pieces().max(1) as f32);
                }
            }
            Internal::CheckDone(bf) => {
                self.checking = None;
                if let Some(pm) = self.pm.as_mut() {
                    pm.set_have(bf);
                }
                self.completed_files.clear();
                self.mark_completed_files(false);
                if let Some(pm) = &self.pm {
                    if pm.is_complete() && self.completed_at.is_none() {
                        self.completed_at = Some(unix_now());
                    }
                }
            }
            Internal::Announced(gen, idx, res) => {
                if gen == self.net_gen {
                    self.announced(idx, res);
                }
            }
            Internal::DhtDone(gen, peers) => {
                if gen != self.net_gen {
                    return;
                }
                self.dht_running = false;
                // Fewer peers → look again sooner.
                let wait = if self.peers.len() < 5 {
                    DHT_INTERVAL_FEW
                } else {
                    DHT_INTERVAL
                };
                self.next_dht = Instant::now() + wait;
                if !self.private() {
                    self.add_known(peers, PeerSource::Dht);
                }
            }
        }
    }

    fn handle_peer(&mut self, ev: PeerEvent) {
        match ev {
            PeerEvent::Bitfield(key, raw) => {
                let n = self.meta.as_ref().map(|m| m.num_pieces());
                if let Some(p) = self.peers.get_mut(&key) {
                    match n {
                        Some(n) => {
                            if let Some(bf) = Bitfield::from_bytes(&raw, n) {
                                if let Some(pm) = self.pm.as_mut() {
                                    if let Some(old) = &p.bitfield {
                                        pm.peer_gone(old);
                                    }
                                    pm.peer_bitfield(&bf);
                                }
                                p.bitfield = Some(bf);
                            }
                        }
                        None => p.pending_bitfield = Some(raw),
                    }
                }
                self.update_interest(&key);
            }
            PeerEvent::HaveAll(key) => {
                if let (Some(p), Some(m)) = (self.peers.get_mut(&key), &self.meta) {
                    let bf = Bitfield::full(m.num_pieces());
                    if let Some(pm) = self.pm.as_mut() {
                        pm.peer_bitfield(&bf);
                    }
                    p.bitfield = Some(bf);
                }
                self.update_interest(&key);
            }
            PeerEvent::Have(key, i) => {
                if let Some(p) = self.peers.get_mut(&key) {
                    if let Some(bf) = p.bitfield.as_mut() {
                        if bf.set(i) {
                            if let Some(pm) = self.pm.as_mut() {
                                pm.peer_have(i);
                            }
                        }
                    }
                    let wanted = self.pm.as_ref().is_some_and(|pm| pm.wanted(i));
                    if wanted && !p.am_interested {
                        p.am_interested = true;
                        let _ = p.tx.try_send(PeerCmd::Interested(true));
                    }
                }
            }
            PeerEvent::Choked(key, c) => {
                if let Some(p) = self.peers.get_mut(&key) {
                    p.peer_choking = c;
                }
            }
            PeerEvent::Interested(key, i) => {
                if let Some(p) = self.peers.get_mut(&key) {
                    p.peer_interested = i;
                }
            }
            PeerEvent::Block {
                key,
                piece,
                offset,
                data,
            } => self.on_block(key, piece, offset, data),
            PeerEvent::WantBlocks(key, n) => {
                let active = self.active();
                let seq = self.sequential;
                let Some(p) = self.peers.get_mut(&key) else {
                    return;
                };
                let reqs = match (self.pm.as_mut(), &p.bitfield, active) {
                    (Some(pm), Some(bf), true) => pm.pick(bf, n, seq, &p.outstanding),
                    _ => Vec::new(),
                };
                if reqs.is_empty() {
                    let _ = p.tx.try_send(PeerCmd::NoBlocks);
                } else {
                    p.outstanding.extend(reqs.iter().copied());
                    if p.tx.try_send(PeerCmd::Requests(reqs.clone())).is_err() {
                        for r in &reqs {
                            p.outstanding.remove(r);
                            if let Some(pm) = self.pm.as_mut() {
                                pm.cancel(r);
                            }
                        }
                    }
                }
            }
            PeerEvent::Released(key, reqs) => {
                if let Some(p) = self.peers.get_mut(&key) {
                    for r in &reqs {
                        if p.outstanding.remove(r) {
                            if let Some(pm) = self.pm.as_mut() {
                                pm.cancel(r);
                            }
                        }
                    }
                }
            }
            PeerEvent::Ext(key, h) => {
                let size = h.metadata_size;
                let has_ut = h.ut_metadata.is_some();
                if let Some(p) = self.peers.get_mut(&key) {
                    p.ext = Some(h);
                }
                if self.fetch.is_some() && has_ut {
                    if let Some(sz) = size {
                        self.metadata_start(sz);
                    }
                    self.metadata_request(key);
                }
            }
            PeerEvent::Metadata(key, msg) => self.metadata_msg(key, msg),
            PeerEvent::Pex(_, peers) => {
                if !self.private() {
                    self.add_known(peers, PeerSource::Pex);
                }
            }
            PeerEvent::DhtPort(key, port) => {
                if let Some(p) = self.peers.get(&key) {
                    if let Some(dht) = self.shared.dht().filter(|_| !self.private()) {
                        dht.add_node(&p.addr, port);
                    }
                    let _ = self.shared.events.send(EngineEvent::DhtNode {
                        addr: p.addr.clone(),
                        port,
                    });
                }
            }
            PeerEvent::Closed {
                key,
                conn,
                outstanding,
                ..
            } => {
                if self.peers.get(&key).is_some_and(|p| p.conn != conn) {
                    // The end of a connection that was already replaced (its requests were
                    // released when it was detached).
                    return;
                }
                if let Some(p) = self.detach_peer(&key, &outstanding) {
                    if let Some(k) = self.known.get_mut(&key) {
                        // Short-lived connections get a back-off before retrying.
                        let lived = p.connected_at.elapsed();
                        if lived < Duration::from_secs(60) {
                            k.failures += 1;
                        }
                        k.next_try = Instant::now() + Duration::from_secs(60);
                    }
                }
            }
        }
    }

    fn on_block(&mut self, key: [u8; 32], piece: u32, offset: u32, data: Bytes) {
        let Some(pm) = self.pm.as_mut() else { return };
        let req = BlockReq {
            piece,
            offset,
            len: data.len() as u32,
        };
        if let Some(p) = self.peers.get_mut(&key) {
            p.outstanding.remove(&req);
        }
        let len = data.len() as u64;
        match pm.on_block(piece, offset, &data) {
            BlockResult::Unexpected => {
                self.wasted += len;
            }
            res => {
                self.down.add(len);
                // Endgame: cancel duplicates of this block at other peers.
                for (k, p) in self.peers.iter_mut() {
                    if *k != key && p.outstanding.remove(&req) {
                        let _ = p.tx.try_send(PeerCmd::Cancel(req));
                    }
                }
                if let BlockResult::Complete(buf) = res {
                    self.verify_piece(piece, buf);
                }
            }
        }
    }

    fn verify_piece(&mut self, index: u32, data: Vec<u8>) {
        let (Some(meta), Some(storage)) = (self.meta.clone(), self.storage.clone()) else {
            return;
        };
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            let len = data.len() as u64;
            let (data, h) = hash_piece(data).await;
            let (ok, buf) = if h == meta.pieces[index as usize] {
                match storage.write_piece(index, data).await {
                    Ok(buf) => (true, buf),
                    Err(_) => (false, Vec::new()),
                }
            } else {
                (false, data)
            };
            let _ = tx.send(Internal::PieceDone(index, ok, len, buf));
        });
    }

    fn piece_done(&mut self, index: u32, ok: bool, len: u64) {
        let Some(pm) = self.pm.as_mut() else { return };
        pm.piece_verified(index, ok);
        if !ok {
            self.hash_fails += 1;
            self.wasted += len;
            return;
        }
        for p in self.peers.values() {
            let has = p.bitfield.as_ref().is_some_and(|b| b.get(index));
            if !has {
                let _ = p.tx.try_send(PeerCmd::Have(index));
            }
        }
        self.mark_completed_files(true);
        let complete = self.pm.as_ref().is_some_and(|pm| pm.is_complete());
        if complete && self.completed_at.is_none() {
            self.completed_at = Some(unix_now());
            let _ = self.shared.events.send(EngineEvent::TorrentCompleted {
                id: self.id,
                name: self.name.clone(),
            });
            self.announce_all(Event::Completed);
            self.update_all_interest();
        }
    }

    /// Emits FileCompleted for files whose pieces are all verified.
    fn mark_completed_files(&mut self, emit: bool) {
        let (Some(meta), Some(pm)) = (&self.meta, &self.pm) else {
            return;
        };
        for (fi, f) in meta.files.iter().enumerate() {
            if f.padding || self.completed_files.contains(&fi) {
                continue;
            }
            let done = match meta.pieces_for_file(fi) {
                Some((a, b)) => (a..=b).all(|i| pm.have().get(i)),
                None => true,
            };
            if done {
                self.completed_files.insert(fi);
                if emit {
                    let path = self
                        .storage
                        .as_ref()
                        .and_then(|s| s.file_path(fi).map(|p| p.to_path_buf()))
                        .unwrap_or_default();
                    let _ = self.shared.events.send(EngineEvent::FileCompleted {
                        id: self.id,
                        index: fi,
                        path,
                    });
                }
            }
        }
    }

    fn peer_is_interesting(&self, bf: &Bitfield) -> bool {
        let Some(pm) = &self.pm else { return false };
        bf.iter_set().any(|i| pm.wanted(i))
    }

    fn update_interest(&mut self, key: &[u8; 32]) {
        let interesting = self
            .peers
            .get(key)
            .and_then(|p| p.bitfield.as_ref())
            .map(|bf| self.peer_is_interesting(bf))
            .unwrap_or(false);
        if let Some(p) = self.peers.get_mut(key) {
            if p.am_interested != interesting {
                p.am_interested = interesting;
                let _ = p.tx.try_send(PeerCmd::Interested(interesting));
            }
        }
    }

    fn update_all_interest(&mut self) {
        let keys: Vec<[u8; 32]> = self.peers.keys().copied().collect();
        for k in keys {
            self.update_interest(&k);
        }
    }

    // ---- metadata (magnet) ----

    fn metadata_start(&mut self, size: usize) {
        let Some(f) = self.fetch.as_mut() else { return };
        if f.size.is_none() && size > 0 && size <= ext::MAX_METADATA {
            f.size = Some(size);
            f.pieces = vec![None; size.div_ceil(ext::METADATA_PIECE)];
            f.last_progress = Instant::now();
        }
    }

    /// Disconnects a peer and never talks to it again in this torrent.
    fn start_move(&mut self, dir: PathBuf, reply: oneshot::Sender<Result<(), String>>) {
        if self.moving {
            let _ = reply.send(Err("already moving".into()));
            return;
        }
        let (Some(storage), Some(meta)) = (self.storage.clone(), self.meta.clone()) else {
            // No data yet (magnet without metadata): only the destination changes.
            self.save_dir = dir;
            let _ = reply.send(Ok(()));
            return;
        };
        if self.checking.is_some() {
            let _ = reply.send(Err("the torrent is being checked".into()));
            return;
        }
        self.moving = true;
        // Peer tasks read from the old location: drop them, they reconnect afterwards.
        let keys: Vec<[u8; 32]> = self.peers.keys().copied().collect();
        let now = Instant::now();
        for k in keys {
            self.detach_peer(&k, &[]);
            // Our choice, not theirs: dial them again right after the move.
            if let Some(kn) = self.known.get_mut(&k) {
                kn.next_try = now;
            }
        }
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                storage
                    .relocate(&dir, &meta)
                    .map(|s| (dir, Arc::new(s)))
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            let _ = tx.send(Internal::Moved(res, reply));
        });
    }

    fn ban(&mut self, key: [u8; 32]) {
        self.banned.insert(key);
        self.known.remove(&key);
        if let Some(p) = self.peers.get(&key) {
            let _ = p.tx.try_send(PeerCmd::Close);
        }
    }

    fn metadata_request(&mut self, key: [u8; 32]) {
        let Some(f) = self.fetch.as_mut() else { return };
        let now = Instant::now();
        // Expire stale requests; a single source that stalls loses its round.
        let stale: Vec<[u8; 32]> = f
            .requested
            .values()
            .filter(|(t, _)| now.duration_since(*t) >= Duration::from_secs(60))
            .map(|(_, k)| *k)
            .collect();
        for k in stale {
            if f.single_source {
                f.drop_peer(k);
                *f.strikes.entry(k).or_insert(0) += 1;
            } else {
                f.requested.retain(|_, (_, rk)| *rk != k);
            }
        }
        let missing: Vec<u32> = (0..f.pieces.len() as u32)
            .filter(|i| f.pieces[*i as usize].is_none() && !f.requested.contains_key(i))
            .take(4)
            .collect();
        let Some(p) = self.peers.get(&key) else {
            return;
        };
        let advertised = p.ext.as_ref().and_then(|e| e.metadata_size);
        if advertised.is_some() && advertised != f.size {
            return;
        }
        if f.single_source && f.source().is_some_and(|src| src != key) {
            return;
        }
        for i in missing {
            if p.tx.try_send(PeerCmd::RequestMetadata(i)).is_ok() {
                f.requested.insert(i, (now, key));
            }
        }
    }

    fn metadata_msg(&mut self, key: [u8; 32], msg: MetadataMsg) {
        match msg {
            MetadataMsg::Data {
                piece,
                total_size,
                data,
            } => {
                let Some(f) = self.fetch.as_mut() else { return };
                // Only accept a piece we asked this very peer for.
                if f.requested.get(&piece).map(|r| r.1) != Some(key) {
                    return;
                }
                f.requested.remove(&piece);
                if f.size != Some(total_size) {
                    return;
                }
                let idx = piece as usize;
                let expected = (total_size - (idx * ext::METADATA_PIECE).min(total_size))
                    .min(ext::METADATA_PIECE);
                if idx >= f.pieces.len() || data.len() != expected {
                    return;
                }
                f.pieces[idx] = Some((data, key));
                f.last_progress = Instant::now();
                if f.pieces.iter().all(Option::is_some) {
                    let info: Vec<u8> = f
                        .pieces
                        .iter()
                        .flatten()
                        .flat_map(|(d, _)| d.iter().copied())
                        .collect();
                    let hash: [u8; 20] = Sha1::digest(&info).into();
                    if hash == self.id.0 {
                        match Metainfo::from_info_bytes(&info) {
                            Ok(mut m) => {
                                m.trackers =
                                    vec![self.trackers.iter().map(|t| t.url.clone()).collect()];
                                self.fetch = None;
                                let m = Arc::new(m);
                                let _ = self.shared.events.send(EngineEvent::MetadataReceived {
                                    id: self.id,
                                    name: m.name.clone(),
                                    torrent: m.to_torrent_bytes(),
                                });
                                self.set_meta(m, None);
                            }
                            Err(e) => {
                                self.error = Some(format!("invalid metadata: {e}"));
                                self.fetch = None;
                            }
                        }
                    } else {
                        // Forged metadata. With one supplier the liar is known; with several,
                        // each gets a strike and the next rounds use a single peer.
                        let suppliers: HashSet<[u8; 32]> =
                            f.pieces.iter().flatten().map(|(_, k)| *k).collect();
                        f.reset();
                        let mut to_ban = Vec::new();
                        if suppliers.len() == 1 {
                            to_ban.extend(suppliers);
                        } else {
                            f.single_source = true;
                            for k in suppliers {
                                let n = f.strikes.entry(k).or_insert(0);
                                *n += 1;
                                if *n >= 3 {
                                    to_ban.push(k);
                                }
                            }
                        }
                        for k in to_ban {
                            self.ban(k);
                        }
                    }
                } else {
                    self.metadata_request(key);
                }
            }
            MetadataMsg::Reject(p) => {
                if let Some(f) = self.fetch.as_mut() {
                    if f.requested.get(&p).map(|r| r.1) == Some(key) {
                        if f.single_source {
                            // The chosen source refuses: free the round for another peer.
                            f.drop_peer(key);
                        } else {
                            f.requested.remove(&p);
                        }
                    }
                }
            }
            MetadataMsg::Request(_) => {}
        }
    }

    // ---- periodic work ----

    fn on_tick(&mut self) {
        self.update_lonely();
        self.down.tick(Duration::from_secs(1));
        self.up.tick(Duration::from_secs(1));
        // The torrent upload meter accumulates what each connection sent since last tick.
        let mut delta = 0;
        for p in self.peers.values_mut() {
            let t = p.stats.up.total();
            delta += t.saturating_sub(p.up_seen);
            p.up_seen = t;
        }
        self.up.add(delta);
        let now = Instant::now();
        if self.active() {
            if self.pm.as_ref().is_some_and(|p| p.is_seed()) {
                self.seeding_secs += 1;
            }
            if now.duration_since(self.last_choke) >= CHOKE_INTERVAL {
                self.last_choke = now;
                self.choke_round(now);
            }
            self.connect_more();
            self.announce_due();
            self.dht_due(now);
            if now.duration_since(self.last_pex) >= self.shared.settings().pex_interval {
                self.last_pex = now;
                self.send_pex();
            }
            if let Some(f) = self.fetch.as_mut() {
                // A size nobody can satisfy (lying peer) must not block the fetch forever.
                if f.size.is_some() && f.last_progress.elapsed() > METADATA_STALL {
                    f.reset();
                    let sizes: Vec<usize> = self
                        .peers
                        .values()
                        .filter_map(|p| p.ext.as_ref().filter(|e| e.ut_metadata.is_some()))
                        .filter_map(|e| e.metadata_size)
                        .collect();
                    if let Some(sz) = sizes.choose(&mut rand::rng()).copied() {
                        self.metadata_start(sz);
                    }
                }
                let keys: Vec<[u8; 32]> = self
                    .peers
                    .iter()
                    .filter(|(_, p)| p.ext.as_ref().is_some_and(|e| e.ut_metadata.is_some()))
                    .map(|(k, _)| *k)
                    .collect();
                for k in keys {
                    self.metadata_request(k);
                }
            }
        }
        self.publish();
    }

    fn choke_round(&mut self, now: Instant) {
        let seeding = self.pm.as_ref().is_none_or(|p| p.is_complete());
        let mut cands: Vec<([u8; 32], u64)> = self
            .peers
            .iter()
            .filter(|(_, p)| p.peer_interested)
            .map(|(k, p)| {
                let r = if seeding {
                    p.stats.up.rate()
                } else {
                    p.stats.down.rate()
                };
                (*k, r)
            })
            .collect();
        cands.sort_by_key(|c| std::cmp::Reverse(c.1));
        let mut unchoke: HashSet<[u8; 32]> = cands
            .iter()
            .take(UPLOAD_SLOTS - 1)
            .map(|(k, _)| *k)
            .collect();
        if now.duration_since(self.last_optimistic) >= OPTIMISTIC_INTERVAL
            || self.optimistic.is_none()
        {
            self.last_optimistic = now;
            let choked: Vec<[u8; 32]> = cands
                .iter()
                .map(|(k, _)| *k)
                .filter(|k| !unchoke.contains(k))
                .collect();
            self.optimistic = choked.choose(&mut rand::rng()).copied();
        }
        if let Some(o) = self.optimistic {
            if self.peers.contains_key(&o) {
                unchoke.insert(o);
            }
        }
        for (k, p) in self.peers.iter_mut() {
            let choke = !unchoke.contains(k);
            if choke != p.am_choking {
                p.am_choking = choke;
                let _ = p.tx.try_send(PeerCmd::Choke(choke));
            }
        }
    }

    fn connect_more(&mut self) {
        if self.pm.as_ref().is_some_and(|p| p.is_seed()) && self.fetch.is_none() {
            // Seeds wait for leechers to connect, plus a few outgoing for availability.
            if self.peers.len() >= 4 {
                return;
            }
        }
        let s = self.shared.settings();
        let room = s
            .max_peers_per_torrent
            .saturating_sub(self.peers.len() + self.connecting.len());
        let global_room = s
            .max_peers_global
            .saturating_sub(self.shared.global_peers.load(Ordering::Relaxed));
        let slots = room
            .min(global_room)
            .min(MAX_CONNECTING.saturating_sub(self.connecting.len()));
        if slots == 0 {
            // At the limit: replace the worst peer if better candidates are waiting.
            self.maybe_replace_worst();
            return;
        }
        let now = Instant::now();
        let mut cands: Vec<(&[u8; 32], &Known)> = self
            .known
            .iter()
            .filter(|(k, kn)| {
                kn.next_try <= now && !self.peers.contains_key(*k) && !self.connecting.contains(*k)
            })
            .collect();
        cands.sort_by_key(|(_, k)| k.failures);
        let picked: Vec<PeerAddr> = cands
            .iter()
            .take(slots)
            .map(|(_, k)| k.addr.clone())
            .collect();
        let Some(transport) = self.transport() else {
            return;
        };
        // I2P tunnels take a long time to build; on the normal network a peer that does not
        // answer quickly is not worth waiting for.
        let timeout = match self.network {
            Network::I2p => Duration::from_secs(150),
            Network::Clear => s.clear_connect_timeout,
        };
        for addr in picked {
            let key = addr.hash();
            self.connecting.insert(key);
            if let Some(k) = self.known.get_mut(&key) {
                k.next_try = now + Duration::from_secs(120);
            }
            let transport = transport.clone();
            let tx = self.internal_tx.clone();
            let id = self.id;
            let our_id = self.our_id();
            let net = self.network;
            let policy = s.clear_encryption;
            tokio::spawn(async move {
                let dial = || async {
                    tokio::time::timeout(timeout, transport.connect(&addr))
                        .await
                        .map_err(|_| {
                            std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timeout")
                        })?
                };
                let res = async {
                    let mut s = dial().await?;
                    if net == Network::Clear {
                        // Encrypted first; plain only if the policy allows and the peer
                        // could not encrypt (a fresh connection: the failed one is spent).
                        let enc = tokio::time::timeout(
                            Duration::from_secs(20),
                            crate::mse::initiate(s, &id, policy),
                        )
                        .await;
                        s = match enc {
                            Ok(Ok(s)) => s,
                            _ if policy == crate::mse::Policy::Prefer => dial().await?,
                            Ok(Err(e)) => return Err(e),
                            Err(_) => {
                                return Err(std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    "encryption handshake timeout",
                                ))
                            }
                        };
                    }
                    let hs = peer::handshake_outgoing(&mut s, id, our_id).await?;
                    Ok::<_, std::io::Error>((s, hs))
                }
                .await;
                let _ = match res {
                    Ok((s, hs)) => tx.send(Internal::Connected(addr, s, hs, true)),
                    Err(e) => tx.send(Internal::ConnectFailed(key, e.to_string())),
                };
            });
        }
    }

    fn maybe_replace_worst(&mut self) {
        let now = Instant::now();
        let waiting = self
            .known
            .iter()
            .any(|(k, kn)| kn.failures == 0 && kn.next_try <= now && !self.peers.contains_key(k));
        if !waiting || self.peers.len() < 4 {
            return;
        }
        // Only every ~60 s: pick the slowest peer connected for more than 2 minutes.
        if now.duration_since(self.last_choke) > Duration::from_secs(1) {
            return;
        }
        let worst = self
            .peers
            .iter()
            .filter(|(_, p)| now.duration_since(p.connected_at) > Duration::from_secs(120))
            .min_by_key(|(_, p)| p.stats.down.rate() + p.stats.up.rate())
            .map(|(k, _)| *k);
        if let Some(k) = worst {
            if let Some(p) = self.peers.get(&k) {
                if p.stats.down.rate() + p.stats.up.rate() < 1024 {
                    let _ = p.tx.try_send(PeerCmd::Close);
                }
            }
        }
    }

    fn send_pex(&mut self) {
        if !self.pex_enabled(&self.shared.settings()) {
            return;
        }
        // On the normal network only peers we dialled are shared: for those that dialled us we
        // only know a temporary source port, not where they listen.
        let net = self.network;
        let current: HashMap<[u8; 32], PeerAddr> = self
            .peers
            .iter()
            .filter(|(_, p)| net == Network::I2p || p.outgoing)
            .map(|(k, p)| (*k, p.addr.clone()))
            .collect();
        for (k, p) in self.peers.iter_mut() {
            let supported = p.ext.as_ref().and_then(|e| match net {
                Network::I2p => e.i2p_pex,
                Network::Clear => e.ut_pex,
            });
            if supported.is_none() {
                continue;
            }
            let added: Vec<([u8; 32], PeerAddr)> = current
                .iter()
                .filter(|(h, _)| *h != k && !p.pex_sent.contains_key(*h))
                .take(ext::MAX_PEX_PEERS)
                .map(|(h, a)| (*h, a.clone()))
                .collect();
            let dropped: Vec<([u8; 32], PeerAddr)> = p
                .pex_sent
                .iter()
                .filter(|(h, _)| !current.contains_key(*h))
                .take(ext::MAX_PEX_PEERS)
                .map(|(h, a)| (*h, a.clone()))
                .collect();
            if added.is_empty() && dropped.is_empty() {
                continue;
            }
            for (h, a) in &added {
                p.pex_sent.insert(*h, a.clone());
            }
            for (h, _) in &dropped {
                p.pex_sent.remove(h);
            }
            let _ = p.tx.try_send(PeerCmd::Pex {
                added: added.into_iter().map(|(_, a)| a).collect(),
                dropped: dropped.into_iter().map(|(_, a)| a).collect(),
            });
        }
    }

    fn announce_request(&self, event: Event) -> AnnounceRequest {
        let (left, downloaded) = match &self.pm {
            Some(pm) => (pm.bytes_left(), self.prev_downloaded + self.down.total()),
            None => (1, 0),
        };
        let (port, key) = match self.network {
            Network::I2p => (I2P_FAKE_PORT, 0),
            Network::Clear => (
                // Nothing listens behind a proxy: any port will do, peers cannot reach us.
                self.transport()
                    .and_then(|t| t.listen_port())
                    .unwrap_or(I2P_FAKE_PORT),
                self.shared.clear_key,
            ),
        };
        AnnounceRequest {
            info_hash: self.id,
            peer_id: self.our_id(),
            uploaded: self.prev_uploaded + self.up.total(),
            downloaded,
            left,
            event,
            num_want: 50,
            port,
            key,
        }
    }

    fn announce_due(&mut self) {
        if !self.online() {
            return;
        }
        let now = Instant::now();
        let due: Vec<usize> = self
            .trackers
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.announcing && t.next <= now)
            .map(|(i, _)| i)
            .collect();
        for i in due {
            if self.udp_covers(i) {
                self.trackers[i].status = "standby (UDP)".into();
                continue;
            }
            let ev = if self.trackers[i].started {
                Event::None
            } else {
                Event::Started
            };
            self.announce_one(i, ev);
        }
    }

    /// Proposal 160: announce to one tracker over UDP *or* HTTP, not both. An HTTP tracker
    /// whose host also has a working UDP URL stays on standby; it takes over when UDP fails.
    fn udp_covers(&self, idx: usize) -> bool {
        let t = &self.trackers[idx];
        if self.network != Network::I2p
            || !t.url.starts_with("http")
            || self.shared.udp_tracker().is_none()
        {
            return false;
        }
        let host = |u: &str| {
            url::Url::parse(u)
                .ok()?
                .host_str()
                .map(str::to_ascii_lowercase)
        };
        let Some(h) = host(&t.url) else { return false };
        self.trackers.iter().any(|u| {
            u.url.starts_with("udp://") && u.failures == 0 && host(&u.url).as_deref() == Some(&h)
        })
    }

    /// Periodic DHT lookup + announce (never for private torrents).
    fn dht_due(&mut self, now: Instant) {
        if self.dht_running || now < self.next_dht || self.private() {
            return;
        }
        let ih = self.id;
        let tx = self.internal_tx.clone();
        let gen = self.net_gen;
        match self.network {
            Network::I2p => {
                let Some(dht) = self.shared.dht() else { return };
                self.dht_running = true;
                tokio::spawn(async move {
                    let r = dht.get_peers(ih, true).await;
                    let _ = tx.send(Internal::DhtDone(gen, r.peers));
                });
            }
            Network::Clear => {
                let Some(dht) = self.shared.clear_dht() else {
                    return;
                };
                if !self.online() {
                    return;
                }
                self.dht_running = true;
                let port = self.transport().and_then(|t| t.listen_port());
                tokio::spawn(async move {
                    let peers = dht.get_peers(ih, port).await;
                    let _ = tx.send(Internal::DhtDone(gen, peers));
                });
            }
        }
    }

    fn announce_all(&mut self, ev: Event) {
        if !self.online() {
            return;
        }
        for i in 0..self.trackers.len() {
            if ev == Event::Stopped && !self.trackers[i].started {
                continue;
            }
            self.announce_one(i, ev);
        }
    }

    fn announce_one(&mut self, idx: usize, event: Event) {
        let req = self.announce_request(event);
        let t = &mut self.trackers[idx];
        t.announcing = true;
        t.status = "announcing".into();
        if event == Event::Started {
            t.started = true;
        }
        if event == Event::Stopped {
            t.started = false;
        }
        let url = t.url.clone();
        let net = self.network;
        let transport = self.transport();
        let udp = self.shared.udp_for(net);
        let tx = self.internal_tx.clone();
        let gen = self.net_gen;
        tokio::spawn(async move {
            let res = if url.starts_with("udp://") {
                match (udp, net) {
                    (Some(u), _) => u.announce(&url, &req).await.map_err(|e| e.to_string()),
                    (None, Network::I2p) => Err("UDP trackers need SAM 3.3 datagrams".to_string()),
                    (None, Network::Clear) => {
                        Err("UDP trackers are not used through a proxy or Tor".to_string())
                    }
                }
            } else {
                match transport {
                    Some(t) => tracker::http_announce(t.as_ref(), &url, &req, ANNOUNCE_TIMEOUT)
                        .await
                        .map_err(|e| e.to_string()),
                    None => Err("the normal network is not available".to_string()),
                }
            };
            let _ = tx.send(Internal::Announced(gen, idx, res));
        });
    }

    fn announced(&mut self, idx: usize, res: Result<tracker::AnnounceResponse, String>) {
        let Some(t) = self.trackers.get_mut(idx) else {
            return;
        };
        t.announcing = false;
        match res {
            Ok(r) => {
                t.failures = 0;
                t.interval = r.min_interval.map_or(r.interval, |m| r.interval.max(m));
                t.next = Instant::now() + t.interval;
                t.seeders = r.seeders;
                t.leechers = r.leechers;
                t.last_peers = r.peers.len();
                t.status = match &r.warning {
                    Some(w) => format!("ok ({w})"),
                    None => "ok".into(),
                };
                self.add_known(r.peers, PeerSource::Tracker);
            }
            Err(e) => {
                t.failures += 1;
                let backoff = 60u64.saturating_mul(1 << t.failures.min(6)).min(3600);
                t.next = Instant::now() + Duration::from_secs(backoff);
                t.status = format!("error: {}", e.chars().take(120).collect::<String>());
            }
        }
    }

    // ---- reporting ----

    fn state(&self) -> TorrentState {
        if let Some(e) = &self.error {
            return TorrentState::Error(e.clone());
        }
        if let Some(c) = self.checking {
            return TorrentState::Checking(c);
        }
        if self.user_paused {
            return TorrentState::Paused;
        }
        if self.queued {
            return TorrentState::Queued;
        }
        if !self.online() {
            return TorrentState::Blocked;
        }
        if self.fetch.is_some() {
            return TorrentState::FetchingMetadata;
        }
        match &self.pm {
            Some(pm) if pm.is_seed() => TorrentState::Seeding,
            Some(pm) if pm.is_complete() => TorrentState::Completed,
            _ => TorrentState::Downloading,
        }
    }

    fn snapshot(&self) -> TorrentSnapshot {
        let (wanted_size, have_bytes, total, left) = match (&self.pm, &self.meta) {
            (Some(pm), Some(m)) => {
                let left = pm.bytes_left();
                let have = pm.bytes_have();
                let wanted: u64 = (0..pm.num_pieces())
                    .filter(|&i| pm.priority(i) != Priority::Skip)
                    .map(|i| pm.piece_size(i) as u64)
                    .sum();
                (wanted, have, m.total_length, left)
            }
            _ => (0, 0, 0, 0),
        };
        let progress = if wanted_size > 0 {
            1.0 - left as f64 / wanted_size as f64
        } else if self.meta.is_some() {
            1.0
        } else {
            0.0
        };
        let down_rate = self.down.rate();
        let up_rate = self.up.rate();
        let downloaded = self.prev_downloaded + self.down.total();
        let uploaded = self.prev_uploaded + self.up.total();
        let size_for_ratio =
            downloaded.max(self.meta.as_ref().map(|m| m.total_length).unwrap_or(0));
        TorrentSnapshot {
            id: self.id,
            name: self.name.clone(),
            state: self.state(),
            wanted_size,
            total_size: total,
            have_bytes,
            progress,
            downloaded,
            uploaded,
            down_rate,
            up_rate,
            peers: self.peers.len() as u32,
            seeds: self
                .peers
                .values()
                .filter(|p| p.bitfield.as_ref().is_some_and(|b| b.is_full()))
                .count() as u32,
            known_peers: self.known.len() as u32,
            avg_rtt_ms: {
                let rtts: Vec<u64> = self
                    .peers
                    .values()
                    .map(|p| p.stats.rtt_ms.load(Ordering::Relaxed))
                    .filter(|&r| r > 0)
                    .collect();
                if rtts.is_empty() {
                    0
                } else {
                    (rtts.iter().sum::<u64>() / rtts.len() as u64).min(u32::MAX as u64) as u32
                }
            },
            eta: (down_rate > 0 && left > 0).then(|| Duration::from_secs(left / down_rate)),
            ratio: if size_for_ratio > 0 {
                uploaded as f64 / size_for_ratio as f64
            } else {
                0.0
            },
            sequential: self.sequential,
            save_dir: self.save_dir.clone(),
            private: self.private(),
            added_at: self.added_at,
            completed_at: self.completed_at,
            seeding_secs: self.seeding_secs,
            user_paused: self.user_paused,
            queued: self.queued,
            down_limit: self.limiter_down.rate(),
            up_limit: self.limiter_up.rate(),
            num_files: self.meta.as_ref().map(|m| m.files.len()).unwrap_or(0),
            awaiting_files: self.awaiting_files,
            network: self.network,
            lonely: self.lonely_since.map(|t| t.elapsed()),
        }
    }

    /// Leaves the current network completely (connections closed, "stopped" announced,
    /// every known peer forgotten) and starts over on `net`.
    fn switch_network(&mut self, net: Network) {
        if net == self.network {
            return;
        }
        self.close_all_peers();
        self.announce_all(Event::Stopped);
        if let Some(pm) = self.pm.as_mut() {
            pm.reset_requests();
        }
        self.known.clear();
        self.connecting.clear();
        self.banned.clear();
        self.network = net;
        self.net_gen += 1;
        self.network_changed = true;
        self.trackers = tracker_states(
            &self.all_trackers,
            net,
            &self.shared.settings(),
            self.private(),
        );
        self.dht_running = false;
        self.next_dht = Instant::now();
        self.found_peer = false;
        self.lonely_since = None;
        if let Some(f) = self.fetch.as_mut() {
            *f = MetaFetch::new();
        }
        // Magnet peer hints of the new network (e.g. `x.pe=ip:port`).
        if let Some(m) = self
            .magnet
            .as_deref()
            .and_then(|m| crate::Magnet::parse(m).ok())
        {
            let hints: Vec<PeerAddr> = m
                .peers
                .iter()
                .filter_map(|p| p.parse::<std::net::SocketAddr>().ok())
                .map(PeerAddr::Ip)
                .collect();
            self.add_known(hints, PeerSource::Magnet);
        }
    }

    /// Tracks how long an active torrent has gone without knowing any peer.
    fn update_lonely(&mut self) {
        if !self.known.is_empty() || !self.peers.is_empty() {
            self.found_peer = true;
        }
        let looking = !self.found_peer
            && self.active()
            && !self.pm.as_ref().is_some_and(|pm| pm.is_complete());
        if !looking {
            self.lonely_since = None;
        } else if self.lonely_since.is_none() {
            self.lonely_since = Some(Instant::now());
        }
    }

    fn publish(&self) {
        let _ = self.snap_tx.send(self.snapshot());
    }

    fn detail(&self) -> TorrentDetail {
        let snapshot = self.snapshot();
        let mut files = Vec::new();
        if let (Some(m), Some(pm)) = (&self.meta, &self.pm) {
            for (fi, f) in m.files.iter().enumerate() {
                if f.padding {
                    continue;
                }
                let done = match m.pieces_for_file(fi) {
                    Some((a, b)) => (a..=b)
                        .filter(|&i| pm.have().get(i))
                        .map(|i| {
                            let ps = i as u64 * m.piece_length;
                            let pe = ps + m.piece_size(i);
                            pe.min(f.offset + f.length) - ps.max(f.offset)
                        })
                        .sum(),
                    None => 0,
                };
                files.push(FileDetail {
                    path: f.path.clone(),
                    size: f.length,
                    done,
                    priority: self
                        .file_prio
                        .get(fi)
                        .copied()
                        .unwrap_or(FilePriority::Normal),
                });
            }
        }
        let num = self.meta.as_ref().map(|m| m.num_pieces()).unwrap_or(0);
        let peers = self
            .peers
            .values()
            .map(|p| {
                let s = &p.stats;
                let mut flags = String::new();
                if !p.peer_choking && p.am_interested {
                    flags.push('D');
                }
                if !p.am_choking && p.peer_interested {
                    flags.push('U');
                }
                if p.peer_choking {
                    flags.push('c');
                }
                if p.am_choking {
                    flags.push('C');
                }
                if p.peer_interested {
                    flags.push('i');
                }
                if p.am_interested {
                    flags.push('I');
                }
                PeerDetail {
                    addr: p.addr.b32(),
                    source: p.source,
                    outgoing: p.outgoing,
                    progress: p
                        .bitfield
                        .as_ref()
                        .map(|b| b.count() as f64 / num.max(1) as f64)
                        .unwrap_or(0.0),
                    down_rate: s.down.rate(),
                    up_rate: s.up.rate(),
                    downloaded: s.down.total(),
                    uploaded: s.up.total(),
                    rtt_ms: s.rtt_ms.load(Ordering::Relaxed),
                    queue: s.queue_depth.load(Ordering::Relaxed),
                    outstanding: p.outstanding.len() as u32,
                    flags,
                }
            })
            .collect();
        let now = Instant::now();
        let trackers = self
            .trackers
            .iter()
            .map(|t| TrackerDetail {
                url: t.url.clone(),
                status: t.status.clone(),
                seeders: t.seeders,
                leechers: t.leechers,
                last_peers: t.last_peers,
                next_announce: (!t.announcing).then(|| t.next.saturating_duration_since(now)),
            })
            .collect();
        TorrentDetail {
            snapshot,
            files,
            peers,
            trackers,
            piece_length: self.meta.as_ref().map(|m| m.piece_length).unwrap_or(0),
            num_pieces: num,
            have: self
                .pm
                .as_ref()
                .map(|p| p.have().as_bytes().to_vec())
                .unwrap_or_default(),
            partial: self
                .pm
                .as_ref()
                .map(|p| p.partial_progress())
                .unwrap_or_default(),
            availability: self
                .pm
                .as_ref()
                .map(|p| (0..p.num_pieces()).map(|i| p.availability(i)).collect())
                .unwrap_or_default(),
            comment: self.meta.as_ref().and_then(|m| m.comment.clone()),
            magnet: crate::magnet::Magnet {
                info_hash: self.id,
                name: Some(self.name.clone()),
                trackers: self.trackers.iter().map(|t| t.url.clone()).collect(),
                peers: Vec::new(),
            }
            .to_uri(),
            hash_fails: self.hash_fails,
            wasted: self.wasted,
        }
    }

    fn resume_data(&self) -> ResumeData {
        ResumeData {
            info_hash: self.id,
            name: self.name.clone(),
            torrent: self.meta.as_ref().map(|m| m.to_torrent_bytes()),
            magnet: if self.meta.is_none() {
                self.magnet.clone()
            } else {
                None
            },
            save_dir: self.save_dir.clone(),
            have: if self.checking.is_none() {
                self.pm.as_ref().map(|p| p.have().as_bytes().to_vec())
            } else {
                None
            },
            file_priorities: self.file_prio.iter().map(|p| p.to_u8()).collect(),
            sequential: self.sequential,
            paused: self.user_paused,
            uploaded: self.prev_uploaded + self.up.total(),
            downloaded: self.prev_downloaded + self.down.total(),
            added_at: self.added_at,
            completed_at: self.completed_at,
            seeding_secs: self.seeding_secs,
            down_limit: self.limiter_down.rate(),
            up_limit: self.limiter_up.rate(),
            // Every tracker of the torrent (both networks); defaults are added again on load.
            trackers: self.all_trackers.clone(),
            network: self.network,
            awaiting_files: self.awaiting_files,
        }
    }
}
