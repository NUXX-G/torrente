//! I2P DHT (BEP 5 adapted to I2P, as documented on the I2P BitTorrent page).
//!
//! - Queries (ping, find_node, get_peers) are repliable datagrams (protocol 17) sent to the
//!   node's query `port`. Responses, errors and `announce_peer` are raw datagrams
//!   (protocol 18) sent to the response port `rport = port + 1`.
//! - Compact node info is 54 bytes: 20-byte node ID, 32-byte destination hash, 2-byte port.
//!   Compact peer info is a 32-byte destination hash; `values` is a list of them.
//! - Secure node IDs: bytes 0..4 equal the destination hash bytes 0..4, and bytes 4..6 equal
//!   hash bytes 4..6 XOR the (big-endian) query port. Queries from nodes whose ID does not
//!   follow the rule are ignored.
//! - Raw datagrams carry no sender, so an `announce_peer` is attributed to the node that
//!   received the token in a (signed) `get_peers` query.

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::oneshot;
use tokio::time::Instant;
use torrente_sam::{b32_address, Destination};

use crate::bencode::{self, Limits, Value};
use crate::metainfo::InfoHash;
use crate::transport::PeerAddr;

pub const COMPACT_NODE: usize = 54;
const K: usize = 8;
const ALPHA: usize = 3;
const MAX_NODES: usize = 3000;
const MAX_TORRENTS_STORED: usize = 2000;
const MAX_PEERS_PER_TORRENT: usize = 100;
const MAX_VALUES: usize = 50;
const PEER_TTL: Duration = Duration::from_secs(45 * 60);
const TOKEN_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_TOKENS: usize = 20_000;
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ROUNDS: usize = 8;

/// Where a DHT node can be reached.
#[derive(Debug, Clone)]
pub struct NodeAddr {
    pub hash: [u8; 32],
    /// Full destination when known (learned from a signed query); otherwise the b32 address
    /// is used.
    pub dest: Option<Arc<Destination>>,
    /// Query port; the response port is `port + 1`.
    pub port: u16,
}

impl NodeAddr {
    pub fn dial(&self) -> String {
        match &self.dest {
            Some(d) => d.to_b64(),
            None => b32_address(&self.hash),
        }
    }
}

/// A datagram that reached one of our two ports.
#[derive(Debug)]
pub struct Incoming {
    /// Sender of a repliable datagram (our query port); `None` for raw datagrams.
    pub from: Option<Arc<Destination>>,
    pub from_port: u16,
    /// `true` when received on the response port (raw).
    pub raw: bool,
    pub payload: Vec<u8>,
}

/// Datagram I/O for the DHT (SAM subsessions in production, memory in tests).
#[async_trait]
pub trait DhtNet: Send + Sync + 'static {
    /// Repliable datagram to `to.port` (queries).
    async fn send_query(&self, to: &NodeAddr, payload: &[u8]) -> io::Result<()>;
    /// Raw datagram to `port` at `to` (responses and announces, to the response port).
    async fn send_raw(&self, to: &NodeAddr, port: u16, payload: &[u8]) -> io::Result<()>;
    async fn recv(&self) -> io::Result<Incoming>;
    fn local_hash(&self) -> [u8; 32];
}

/// Node ID that satisfies the secure-ID rule for `hash` and `port`.
pub fn node_id_for(hash: &[u8; 32], port: u16) -> [u8; 20] {
    let mut id: [u8; 20] = rand::random();
    id[..4].copy_from_slice(&hash[..4]);
    let p = port.to_be_bytes();
    id[4] = hash[4] ^ p[0];
    id[5] = hash[5] ^ p[1];
    id
}

/// The query port a secure node ID encodes (bytes 4..6 = hash 4..6 XOR port).
pub fn port_from_node_id(id: &[u8; 20], hash: &[u8; 32]) -> Option<u16> {
    if id[..4] != hash[..4] {
        return None;
    }
    let p = u16::from_be_bytes([id[4] ^ hash[4], id[5] ^ hash[5]]);
    (p != 0).then_some(p)
}

pub fn node_id_valid(id: &[u8; 20], hash: &[u8; 32], port: u16) -> bool {
    let p = port.to_be_bytes();
    id[..4] == hash[..4] && id[4] == hash[4] ^ p[0] && id[5] == hash[5] ^ p[1]
}

fn distance(a: &[u8; 20], b: &[u8; 20]) -> [u8; 20] {
    let mut d = [0u8; 20];
    for i in 0..20 {
        d[i] = a[i] ^ b[i];
    }
    d
}

pub fn encode_nodes(nodes: &[([u8; 20], [u8; 32], u16)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nodes.len() * COMPACT_NODE);
    for (id, hash, port) in nodes {
        out.extend_from_slice(id);
        out.extend_from_slice(hash);
        out.extend_from_slice(&port.to_be_bytes());
    }
    out
}

pub fn decode_nodes(b: &[u8]) -> Vec<([u8; 20], [u8; 32], u16)> {
    if !b.len().is_multiple_of(COMPACT_NODE) {
        return Vec::new();
    }
    b.as_chunks::<COMPACT_NODE>()
        .0
        .iter()
        .take(K * 2)
        .map(|c| {
            (
                c[..20].try_into().expect("20"),
                c[20..52].try_into().expect("32"),
                u16::from_be_bytes([c[52], c[53]]),
            )
        })
        .filter(|(_, h, p)| *h != [0u8; 32] && *p != 0)
        .collect()
}

fn limits() -> Limits {
    Limits {
        max_depth: 6,
        max_items: 512,
        max_string: 8 * 1024,
    }
}

#[derive(Debug, Clone)]
struct Node {
    id: [u8; 20],
    addr: NodeAddr,
    last_seen: Instant,
    fails: u32,
}

#[derive(Default)]
struct Store {
    peers: HashMap<InfoHash, HashMap<[u8; 32], Instant>>,
}

struct Issued {
    hash: [u8; 32],
    port: u16,
    at: Instant,
}

struct Inner {
    net: Arc<dyn DhtNet>,
    id: [u8; 20],
    port: u16,
    nodes: Mutex<HashMap<[u8; 32], Node>>,
    pending: Mutex<HashMap<[u8; 4], oneshot::Sender<Value>>>,
    tokens: Mutex<HashMap<Vec<u8>, Issued>>,
    store: Mutex<Store>,
}

/// Handle to the DHT node. Cheap to clone.
#[derive(Clone)]
pub struct Dht {
    inner: Arc<Inner>,
}

/// Result of a `get_peers` lookup.
#[derive(Debug, Default)]
pub struct Lookup {
    pub peers: Vec<PeerAddr>,
    pub queried: usize,
    pub announced: usize,
}

impl Dht {
    /// Starts a node on `port` (query) / `port + 1` (response).
    pub fn new(net: Arc<dyn DhtNet>, port: u16) -> Dht {
        let id = node_id_for(&net.local_hash(), port);
        let inner = Arc::new(Inner {
            net,
            id,
            port,
            nodes: Mutex::default(),
            pending: Mutex::default(),
            tokens: Mutex::default(),
            store: Mutex::default(),
        });
        let weak = Arc::downgrade(&inner);
        let net = inner.net.clone();
        tokio::spawn(async move {
            while let Ok(msg) = net.recv().await {
                let Some(inner) = weak.upgrade() else { break };
                Dht { inner }.on_datagram(msg).await;
            }
        });
        Dht { inner }
    }

    pub fn port(&self) -> u16 {
        self.inner.port
    }

    pub fn id(&self) -> [u8; 20] {
        self.inner.id
    }

    pub fn node_count(&self) -> usize {
        self.inner.nodes.lock().expect("nodes").len()
    }

    /// Adds a node learned out of band (a peer's `i2p_dht` message); its ID is learned when it
    /// answers a ping.
    pub fn add_node(&self, peer: &PeerAddr, port: u16) {
        if port == 0
            || peer.network() != crate::transport::Network::I2p
            || peer.hash() == self.inner.net.local_hash()
        {
            return;
        }
        let addr = NodeAddr {
            hash: peer.hash(),
            dest: match peer {
                PeerAddr::Dest(d) => Some(d.clone()),
                PeerAddr::Hash(_) | PeerAddr::Ip(_) => None,
            },
            port,
        };
        let me = self.clone();
        tokio::spawn(async move {
            let _ = me.ping(&addr).await;
        });
    }

    /// Nodes to persist between runs (hash, port).
    pub fn nodes(&self) -> Vec<([u8; 32], u16)> {
        self.inner
            .nodes
            .lock()
            .expect("nodes")
            .values()
            .filter(|n| n.fails == 0)
            .map(|n| (n.addr.hash, n.addr.port))
            .collect()
    }

    fn remember(&self, id: [u8; 20], addr: NodeAddr) {
        if !node_id_valid(&id, &addr.hash, addr.port) {
            return;
        }
        let mut nodes = self.inner.nodes.lock().expect("nodes");
        if let Some(n) = nodes.get_mut(&addr.hash) {
            n.id = id;
            n.last_seen = Instant::now();
            n.fails = 0;
            if addr.dest.is_some() {
                n.addr = addr;
            }
            return;
        }
        if nodes.len() >= MAX_NODES {
            // Drop the stalest node.
            if let Some(old) = nodes
                .values()
                .max_by_key(|n| (n.fails, Instant::now() - n.last_seen))
                .map(|n| n.addr.hash)
            {
                nodes.remove(&old);
            }
        }
        nodes.insert(
            addr.hash,
            Node {
                id,
                addr,
                last_seen: Instant::now(),
                fails: 0,
            },
        );
    }

    fn closest(&self, target: &[u8; 20], n: usize) -> Vec<Node> {
        let nodes = self.inner.nodes.lock().expect("nodes");
        let mut v: Vec<Node> = nodes.values().filter(|n| n.fails < 3).cloned().collect();
        v.sort_by_key(|x| distance(&x.id, target));
        v.truncate(n);
        v
    }

    fn compact_closest(&self, target: &[u8; 20]) -> Vec<u8> {
        let v: Vec<_> = self
            .closest(target, K)
            .into_iter()
            .map(|n| (n.id, n.addr.hash, n.addr.port))
            .collect();
        encode_nodes(&v)
    }

    // ---- outgoing queries ----

    async fn query(&self, to: &NodeAddr, q: &str, args: Vec<(&str, Value)>) -> Option<Value> {
        let t: [u8; 4] = rand::random();
        let mut a = vec![("id", Value::Bytes(self.inner.id.to_vec()))];
        a.extend(args);
        let msg = Value::dict([
            ("t", Value::Bytes(t.to_vec())),
            ("y", Value::bytes("q")),
            ("q", Value::bytes(q)),
            ("a", Value::dict(a)),
        ])
        .encode();
        let (tx, rx) = oneshot::channel();
        self.inner.pending.lock().expect("pending").insert(t, tx);
        let sent = self.inner.net.send_query(to, &msg).await.is_ok();
        let reply = if sent {
            tokio::time::timeout(QUERY_TIMEOUT, rx)
                .await
                .ok()
                .and_then(Result::ok)
        } else {
            None
        };
        self.inner.pending.lock().expect("pending").remove(&t);
        match &reply {
            Some(r) => {
                if let Some(id) = r
                    .get("id")
                    .and_then(Value::as_bytes)
                    .and_then(|b| <[u8; 20]>::try_from(b).ok())
                {
                    self.remember(id, to.clone());
                }
            }
            None => {
                if let Some(n) = self.inner.nodes.lock().expect("nodes").get_mut(&to.hash) {
                    n.fails += 1;
                }
            }
        }
        reply
    }

    pub async fn ping(&self, to: &NodeAddr) -> bool {
        self.query(to, "ping", Vec::new()).await.is_some()
    }

    /// Iterative lookup of peers for `info_hash`; with `announce`, announces us to the
    /// closest nodes that gave a token.
    pub async fn get_peers(&self, info_hash: InfoHash, announce: bool) -> Lookup {
        let mut target = [0u8; 20];
        target.copy_from_slice(&info_hash.0);
        let mut result = Lookup::default();
        let mut queried: HashSet<[u8; 32]> = HashSet::new();
        let mut candidates: Vec<Node> = self.closest(&target, K * 2);
        let mut with_token: Vec<(Node, Vec<u8>)> = Vec::new();
        // Peers announced to us count too.
        let mut peers: HashSet<[u8; 32]> = {
            let store = self.inner.store.lock().expect("store");
            store
                .peers
                .get(&info_hash)
                .map(|m| {
                    m.iter()
                        .filter(|(_, at)| at.elapsed() < PEER_TTL)
                        .map(|(h, _)| *h)
                        .collect()
                })
                .unwrap_or_default()
        };
        for _ in 0..MAX_ROUNDS {
            candidates.sort_by_key(|n| distance(&n.id, &target));
            candidates.dedup_by_key(|n| n.addr.hash);
            let batch: Vec<Node> = candidates
                .iter()
                .filter(|n| !queried.contains(&n.addr.hash))
                .take(ALPHA)
                .cloned()
                .collect();
            if batch.is_empty() {
                break;
            }
            let futs = batch.iter().map(|n| {
                queried.insert(n.addr.hash);
                let me = self.clone();
                let n = n.clone();
                async move {
                    let r = me
                        .query(
                            &n.addr,
                            "get_peers",
                            vec![("info_hash", Value::Bytes(info_hash.0.to_vec()))],
                        )
                        .await;
                    (n, r)
                }
            });
            let replies = futures::future::join_all(futs).await;
            for (node, reply) in replies {
                let Some(r) = reply else { continue };
                result.queried += 1;
                if let Some(vals) = r.get("values").and_then(Value::as_list) {
                    for v in vals.iter().take(MAX_VALUES) {
                        if let Some(h) = v.as_bytes().and_then(|b| <[u8; 32]>::try_from(b).ok()) {
                            if h != self.inner.net.local_hash() {
                                peers.insert(h);
                            }
                        }
                    }
                }
                if let Some(nodes) = r.get("nodes").and_then(Value::as_bytes) {
                    for (id, hash, port) in decode_nodes(nodes) {
                        if hash != self.inner.net.local_hash() && node_id_valid(&id, &hash, port) {
                            candidates.push(Node {
                                id,
                                addr: NodeAddr {
                                    hash,
                                    dest: None,
                                    port,
                                },
                                last_seen: Instant::now(),
                                fails: 0,
                            });
                        }
                    }
                }
                if let Some(tok) = r.get("token").and_then(Value::as_bytes) {
                    if tok.len() <= 64 {
                        with_token.push((node, tok.to_vec()));
                    }
                }
            }
            // Stop when the closest K known nodes have all been asked.
            candidates.sort_by_key(|n| distance(&n.id, &target));
            if candidates
                .iter()
                .take(K)
                .all(|n| queried.contains(&n.addr.hash))
            {
                break;
            }
        }
        if announce {
            with_token.sort_by_key(|(n, _)| distance(&n.id, &target));
            for (node, token) in with_token.into_iter().take(K) {
                let t: [u8; 4] = rand::random();
                let msg = Value::dict([
                    ("t", Value::Bytes(t.to_vec())),
                    ("y", Value::bytes("q")),
                    ("q", Value::bytes("announce_peer")),
                    (
                        "a",
                        Value::dict([
                            ("id", Value::Bytes(self.inner.id.to_vec())),
                            ("info_hash", Value::Bytes(info_hash.0.to_vec())),
                            ("port", Value::Int(6881)),
                            ("token", Value::Bytes(token)),
                        ]),
                    ),
                ])
                .encode();
                if self
                    .inner
                    .net
                    .send_raw(&node.addr, node.addr.port.wrapping_add(1), &msg)
                    .await
                    .is_ok()
                {
                    result.announced += 1;
                }
            }
        }
        result.peers = peers.into_iter().map(PeerAddr::Hash).collect();
        result
    }

    // ---- incoming ----

    async fn on_datagram(&self, msg: Incoming) {
        let Ok(v) = bencode::decode_with(&msg.payload, limits()) else {
            return;
        };
        let Some(t) = v.get("t").and_then(Value::as_bytes).map(<[u8]>::to_vec) else {
            return;
        };
        match v.get("y").and_then(Value::as_str) {
            Some("r") | Some("e") if msg.raw => {
                let Ok(t4) = <[u8; 4]>::try_from(t.as_slice()) else {
                    return;
                };
                let reply = v
                    .get("r")
                    .cloned()
                    .unwrap_or_else(|| Value::dict(Vec::<(&str, Value)>::new()));
                if let Some(tx) = self.inner.pending.lock().expect("pending").remove(&t4) {
                    let _ = tx.send(reply);
                }
            }
            Some("q") => {
                let (Some(q), Some(a)) = (v.get("q").and_then(Value::as_str), v.get("a")) else {
                    return;
                };
                if msg.raw {
                    if q == "announce_peer" {
                        self.on_announce(&t, a).await;
                    }
                } else if let Some(from) = msg.from {
                    self.on_query(&t, q, a, from, msg.from_port).await;
                }
            }
            _ => {}
        }
    }

    fn token_for(&self, hash: &[u8; 32], port: u16) -> Vec<u8> {
        let tok: [u8; 8] = rand::random();
        let mut tokens = self.inner.tokens.lock().expect("tokens");
        if tokens.len() >= MAX_TOKENS {
            tokens.retain(|_, i| i.at.elapsed() < TOKEN_TTL);
            if tokens.len() >= MAX_TOKENS {
                tokens.clear();
            }
        }
        tokens.insert(
            tok.to_vec(),
            Issued {
                hash: *hash,
                port,
                at: Instant::now(),
            },
        );
        tok.to_vec()
    }

    async fn on_query(&self, t: &[u8], q: &str, a: &Value, from: Arc<Destination>, port: u16) {
        let hash = Destination::hash(&from);
        let Some(id) = a
            .get("id")
            .and_then(Value::as_bytes)
            .and_then(|b| <[u8; 20]>::try_from(b).ok())
        else {
            return;
        };
        // Secure node ID rule. Some SAM bridges (i2pd) do not report the source port of a
        // forwarded datagram (0): then the port is the one the node ID encodes.
        let port = if port == 0 {
            match port_from_node_id(&id, &hash) {
                Some(p) => p,
                None => return,
            }
        } else {
            port
        };
        if !node_id_valid(&id, &hash, port) {
            return;
        }
        let addr = NodeAddr {
            hash,
            dest: Some(from),
            port,
        };
        self.remember(id, addr.clone());
        let mut r = vec![("id", Value::Bytes(self.inner.id.to_vec()))];
        match q {
            "ping" => {}
            "find_node" => {
                let Some(target) = a
                    .get("target")
                    .and_then(Value::as_bytes)
                    .and_then(|b| <[u8; 20]>::try_from(b).ok())
                else {
                    return;
                };
                r.push(("nodes", Value::Bytes(self.compact_closest(&target))));
            }
            "get_peers" => {
                let Some(ih) = a
                    .get("info_hash")
                    .and_then(Value::as_bytes)
                    .and_then(|b| <[u8; 20]>::try_from(b).ok())
                else {
                    return;
                };
                r.push(("token", Value::Bytes(self.token_for(&hash, port))));
                let values: Vec<Value> = {
                    let mut store = self.inner.store.lock().expect("store");
                    match store.peers.get_mut(&InfoHash(ih)) {
                        Some(m) => {
                            m.retain(|_, at| at.elapsed() < PEER_TTL);
                            m.keys()
                                .filter(|h| **h != hash)
                                .take(MAX_VALUES)
                                .map(|h| Value::Bytes(h.to_vec()))
                                .collect()
                        }
                        None => Vec::new(),
                    }
                };
                if values.is_empty() {
                    r.push(("nodes", Value::Bytes(self.compact_closest(&ih))));
                } else {
                    r.push(("values", Value::List(values)));
                }
            }
            _ => {
                let e = Value::dict([
                    ("t", Value::Bytes(t.to_vec())),
                    ("y", Value::bytes("e")),
                    (
                        "e",
                        Value::List(vec![Value::Int(204), Value::bytes("Method Unknown")]),
                    ),
                ])
                .encode();
                let _ = self
                    .inner
                    .net
                    .send_raw(&addr, port.wrapping_add(1), &e)
                    .await;
                return;
            }
        }
        let reply = Value::dict([
            ("t", Value::Bytes(t.to_vec())),
            ("y", Value::bytes("r")),
            ("r", Value::dict(r)),
        ])
        .encode();
        let _ = self
            .inner
            .net
            .send_raw(&addr, port.wrapping_add(1), &reply)
            .await;
    }

    async fn on_announce(&self, t: &[u8], a: &Value) {
        let (Some(ih), Some(tok)) = (
            a.get("info_hash")
                .and_then(Value::as_bytes)
                .and_then(|b| <[u8; 20]>::try_from(b).ok()),
            a.get("token").and_then(Value::as_bytes),
        ) else {
            return;
        };
        // The token identifies who announces (raw datagrams have no sender).
        let issued = {
            let mut tokens = self.inner.tokens.lock().expect("tokens");
            tokens.remove(tok).filter(|i| i.at.elapsed() < TOKEN_TTL)
        };
        let Some(issued) = issued else { return };
        {
            let mut store = self.inner.store.lock().expect("store");
            if !store.peers.contains_key(&InfoHash(ih)) && store.peers.len() >= MAX_TORRENTS_STORED
            {
                store
                    .peers
                    .retain(|_, m| m.values().any(|at| at.elapsed() < PEER_TTL));
                if store.peers.len() >= MAX_TORRENTS_STORED {
                    return;
                }
            }
            let m = store.peers.entry(InfoHash(ih)).or_default();
            if m.len() >= MAX_PEERS_PER_TORRENT && !m.contains_key(&issued.hash) {
                if let Some(old) = m.iter().min_by_key(|(_, at)| **at).map(|(h, _)| *h) {
                    m.remove(&old);
                }
            }
            m.insert(issued.hash, Instant::now());
        }
        let addr = {
            let nodes = self.inner.nodes.lock().expect("nodes");
            nodes
                .get(&issued.hash)
                .map(|n| n.addr.clone())
                .unwrap_or(NodeAddr {
                    hash: issued.hash,
                    dest: None,
                    port: issued.port,
                })
        };
        let reply = Value::dict([
            ("t", Value::Bytes(t.to_vec())),
            ("y", Value::bytes("r")),
            (
                "r",
                Value::dict([("id", Value::Bytes(self.inner.id.to_vec()))]),
            ),
        ])
        .encode();
        let _ = self
            .inner
            .net
            .send_raw(&addr, addr.port.wrapping_add(1), &reply)
            .await;
    }
}

/// DHT over SAM: a repliable subsession on `port` and a raw one on `port + 1`.
pub struct SamDhtNet {
    query: torrente_sam::DatagramSocket,
    response: torrente_sam::DatagramSocket,
    local: [u8; 32],
    rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Incoming>>,
    session: torrente_sam::Session,
    /// Full destinations of nodes known only by hash (looked up once, bounded).
    resolved: Mutex<HashMap<[u8; 32], String>>,
}

impl SamDhtNet {
    pub async fn new(
        session: &torrente_sam::Session,
        port: u16,
    ) -> torrente_sam::Result<Arc<SamDhtNet>> {
        use torrente_sam::{DatagramKind, Sender};
        let query = session.add_datagram(DatagramKind::Repliable, port).await?;
        let response = session
            .add_datagram(DatagramKind::Raw, port.wrapping_add(1))
            .await?;
        let (tx, rx) = tokio::sync::mpsc::channel(256);
        let net = Arc::new(SamDhtNet {
            query,
            response,
            local: Destination::hash(session.destination()),
            rx: tokio::sync::Mutex::new(rx),
            session: session.clone(),
            resolved: Mutex::default(),
        });
        let weak = Arc::downgrade(&net);
        tokio::spawn(async move {
            loop {
                let Some(net) = weak.upgrade() else { break };
                let msg = tokio::select! {
                    d = net.query.recv() => d.map(|d| Incoming {
                        from: match d.sender { Sender::Destination(x) => Some(Arc::new(x)), _ => None },
                        from_port: d.from_port,
                        raw: false,
                        payload: d.payload,
                    }),
                    d = net.response.recv() => d.map(|d| Incoming {
                        from: None,
                        from_port: d.from_port,
                        raw: true,
                        payload: d.payload,
                    }),
                };
                drop(net);
                match msg {
                    Ok(m) => {
                        if tx.send(m).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(net)
    }
}

impl SamDhtNet {
    /// Where to send a datagram: the full destination (some bridges do not accept b32
    /// names in datagram headers), looked up when only the hash is known.
    async fn target(&self, to: &NodeAddr) -> io::Result<String> {
        if let Some(d) = &to.dest {
            return Ok(d.to_b64());
        }
        if let Some(d) = self.resolved.lock().expect("resolved").get(&to.hash) {
            return Ok(d.clone());
        }
        let d = self
            .session
            .lookup(&to.dial())
            .await
            .map_err(io_err)?
            .to_b64();
        let mut r = self.resolved.lock().expect("resolved");
        if r.len() >= MAX_NODES {
            r.clear();
        }
        r.insert(to.hash, d.clone());
        Ok(d)
    }
}

fn io_err(e: torrente_sam::Error) -> io::Error {
    io::Error::other(e.to_string())
}

#[async_trait]
impl DhtNet for SamDhtNet {
    async fn send_query(&self, to: &NodeAddr, payload: &[u8]) -> io::Result<()> {
        let dest = self.target(to).await?;
        self.query
            .send_to(&dest, to.port, payload)
            .await
            .map_err(io_err)
    }
    async fn send_raw(&self, to: &NodeAddr, port: u16, payload: &[u8]) -> io::Result<()> {
        let dest = self.target(to).await?;
        self.response
            .send_to(&dest, port, payload)
            .await
            .map_err(io_err)
    }
    async fn recv(&self) -> io::Result<Incoming> {
        self.rx
            .lock()
            .await
            .recv()
            .await
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "session closed"))
    }
    fn local_hash(&self) -> [u8; 32] {
        self.local
    }
}

/// In-memory datagram network for tests.
pub mod memory {
    use super::*;
    use tokio::sync::mpsc;

    type Inboxes = HashMap<([u8; 32], u16), mpsc::Sender<Incoming>>;

    #[derive(Clone, Default)]
    pub struct Hub {
        nodes: Arc<Mutex<Inboxes>>,
        dests: Arc<Mutex<HashMap<[u8; 32], Arc<Destination>>>>,
    }

    pub struct MemNet {
        hub: Hub,
        dest: Arc<Destination>,
        port: u16,
        rx: tokio::sync::Mutex<mpsc::Receiver<Incoming>>,
    }

    impl Hub {
        pub fn node(&self, dest: Arc<Destination>, port: u16) -> Arc<MemNet> {
            let (tx, rx) = mpsc::channel(1024);
            let h = Destination::hash(&dest);
            let mut n = self.nodes.lock().unwrap();
            n.insert((h, port), tx.clone());
            n.insert((h, port + 1), tx);
            self.dests.lock().unwrap().insert(h, dest.clone());
            Arc::new(MemNet {
                hub: self.clone(),
                dest,
                port,
                rx: tokio::sync::Mutex::new(rx),
            })
        }
    }

    impl MemNet {
        fn deliver(&self, hash: [u8; 32], port: u16, m: Incoming) -> io::Result<()> {
            let tx = self.hub.nodes.lock().unwrap().get(&(hash, port)).cloned();
            match tx {
                Some(tx) => {
                    let _ = tx.try_send(m);
                    Ok(())
                }
                None => Ok(()), // datagrams to nowhere vanish
            }
        }
    }

    #[async_trait]
    impl DhtNet for MemNet {
        async fn send_query(&self, to: &NodeAddr, payload: &[u8]) -> io::Result<()> {
            self.deliver(
                to.hash,
                to.port,
                Incoming {
                    from: Some(self.dest.clone()),
                    from_port: self.port,
                    raw: false,
                    payload: payload.to_vec(),
                },
            )
        }
        async fn send_raw(&self, to: &NodeAddr, port: u16, payload: &[u8]) -> io::Result<()> {
            // Raw datagrams to a query port are not delivered as raw: keep the port split.
            self.deliver(
                to.hash,
                port,
                Incoming {
                    from: None,
                    from_port: self.port + 1,
                    raw: true,
                    payload: payload.to_vec(),
                },
            )
        }
        async fn recv(&self) -> io::Result<Incoming> {
            self.rx
                .lock()
                .await
                .recv()
                .await
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "closed"))
        }
        fn local_hash(&self) -> [u8; 32] {
            Destination::hash(&self.dest)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::memory::fake_destination;

    #[test]
    fn secure_ids() {
        let h = [7u8; 32];
        let id = node_id_for(&h, 6881);
        assert!(node_id_valid(&id, &h, 6881));
        assert!(!node_id_valid(&id, &h, 6882));
        assert!(!node_id_valid(&id, &[8u8; 32], 6881));
    }

    #[test]
    fn compact_nodes_roundtrip() {
        let n = vec![([1u8; 20], [2u8; 32], 6881), ([3u8; 20], [4u8; 32], 7000)];
        let b = encode_nodes(&n);
        assert_eq!(b.len(), 108);
        assert_eq!(decode_nodes(&b), n);
        assert!(decode_nodes(&b[..53]).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lookup_and_announce_across_nodes() {
        let hub = memory::Hub::default();
        let mut dhts = Vec::new();
        for i in 0..12u64 {
            let d = Arc::new(fake_destination(1000 + i));
            dhts.push((Dht::new(hub.node(d.clone(), 6881), 6881), d));
        }
        // A chain of introductions: each node knows the next one.
        for i in 0..dhts.len() - 1 {
            let (a, _) = &dhts[i];
            let (_, d) = &dhts[i + 1];
            let addr = NodeAddr {
                hash: Destination::hash(d),
                dest: Some(d.clone()),
                port: 6881,
            };
            assert!(a.ping(&addr).await);
        }
        // Spread knowledge with a few lookups.
        for (d, _) in &dhts {
            d.get_peers(InfoHash(rand::random()), false).await;
        }
        let ih = InfoHash([0x42; 20]);
        let announcer = &dhts[0].0;
        let r = announcer.get_peers(ih, true).await;
        assert!(r.announced > 0, "{r:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
        // Another node finds the announcer.
        let found = dhts[11].0.get_peers(ih, false).await;
        let me = Destination::hash(&dhts[0].1);
        assert!(found.peers.iter().any(|p| p.hash() == me), "{found:?}");
    }

    #[tokio::test]
    async fn forged_ids_and_tokens_are_rejected() {
        let hub = memory::Hub::default();
        let a_dest = Arc::new(fake_destination(1));
        let a = Dht::new(hub.node(a_dest.clone(), 6881), 6881);
        // A query whose ID does not match the sender's hash is ignored (no reply, no entry).
        let attacker = hub.node(Arc::new(fake_destination(2)), 6881);
        let bad = Value::dict([
            ("t", Value::bytes("aaaa")),
            ("y", Value::bytes("q")),
            ("q", Value::bytes("ping")),
            ("a", Value::dict([("id", Value::Bytes(vec![9; 20]))])),
        ])
        .encode();
        let to = NodeAddr {
            hash: Destination::hash(&a_dest),
            dest: None,
            port: 6881,
        };
        attacker.send_query(&to, &bad).await.unwrap();
        // An announce with an unknown token is dropped.
        let ann = Value::dict([
            ("t", Value::bytes("bbbb")),
            ("y", Value::bytes("q")),
            ("q", Value::bytes("announce_peer")),
            (
                "a",
                Value::dict([
                    ("id", Value::Bytes(vec![9; 20])),
                    ("info_hash", Value::Bytes(vec![1; 20])),
                    ("token", Value::bytes("nope")),
                ]),
            ),
        ])
        .encode();
        attacker.send_raw(&to, 6882, &ann).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(a.node_count(), 0);
        assert!(a.inner.store.lock().unwrap().peers.is_empty());
    }
}
