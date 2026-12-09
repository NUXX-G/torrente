//! One task per peer connection.
//!
//! The task splits the stream into a reader and a writer, runs an upload worker, and keeps
//! the request pipeline full. Pipeline depth adapts to the measured bandwidth × RTT, which
//! is essential on I2P where round trips take seconds. Timeouts are long and based on the
//! measured latency so that slow-but-good peers are not dropped.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::ext::{self, ExtHandshake, MetadataMsg};
use crate::metainfo::InfoHash;
use crate::pieces::{Bitfield, BlockReq};
use crate::ratelimit::{Meter, RateLimiter};
use crate::storage::Storage;
use crate::transport::{BoxStream, Network, PeerAddr};
use crate::wire::{self, Handshake, Message, BLOCK_SIZE};

/// Handshake timeout. I2P stream setup plus a round trip can take tens of seconds.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(90);
/// Disconnect after this long without receiving anything.
const IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const KEEPALIVE: Duration = Duration::from_secs(90);
/// Minimum request timeout on I2P.
const MIN_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_UPLOAD_QUEUE: usize = 256;
const MAX_REQUEST_LEN: u32 = 128 * 1024;

/// Live statistics of a peer (shared with the torrent actor and the UI).
#[derive(Debug, Default)]
pub struct PeerStats {
    pub down: Meter,
    pub up: Meter,
    pub rtt_ms: AtomicU64,
    pub queue_depth: AtomicU32,
    pub outstanding: AtomicU32,
    pub peer_choking: AtomicBool,
    pub am_choking: AtomicBool,
    pub am_interested: AtomicBool,
    pub peer_interested: AtomicBool,
    pub remote_pieces: AtomicU32,
}

/// Rate limiters that apply to a peer (global and per torrent).
#[derive(Clone)]
pub struct Limiters {
    pub global_down: Arc<RateLimiter>,
    pub global_up: Arc<RateLimiter>,
    pub torrent_down: Arc<RateLimiter>,
    pub torrent_up: Arc<RateLimiter>,
}

/// Commands from the torrent actor to a peer task.
#[derive(Debug)]
pub enum PeerCmd {
    Requests(Vec<BlockReq>),
    NoBlocks,
    Interested(bool),
    Choke(bool),
    Have(u32),
    /// Endgame: someone else delivered this block first.
    Cancel(BlockReq),
    /// Metadata became available (magnet): enables uploads and bitfield exchange.
    MetaReady {
        storage: Arc<Storage>,
        metadata: Arc<Vec<u8>>,
        bitfield: Bitfield,
    },
    RequestMetadata(u32),
    Pex {
        added: Vec<PeerAddr>,
        dropped: Vec<PeerAddr>,
    },
    Close,
}

/// Events from peer tasks to the torrent actor.
#[derive(Debug)]
pub enum PeerEvent {
    Bitfield([u8; 32], Bytes),
    HaveAll([u8; 32]),
    Have([u8; 32], u32),
    Choked([u8; 32], bool),
    Interested([u8; 32], bool),
    Block {
        key: [u8; 32],
        piece: u32,
        offset: u32,
        data: Bytes,
    },
    WantBlocks([u8; 32], usize),
    /// Requests that will not be answered (choke, timeout): free them for other peers.
    Released([u8; 32], Vec<BlockReq>),
    Ext([u8; 32], ExtHandshake),
    Metadata([u8; 32], MetadataMsg),
    Pex([u8; 32], Vec<PeerAddr>),
    DhtPort([u8; 32], u16),
    Closed {
        key: [u8; 32],
        /// Connection id, so the end of a replaced connection is not mistaken for the
        /// connection that replaced it.
        conn: u64,
        reason: String,
        outstanding: Vec<BlockReq>,
    },
}

/// Everything a peer task needs.
pub struct PeerCtx {
    pub key: [u8; 32],
    pub conn: u64,
    pub info_hash: InfoHash,
    pub events: mpsc::Sender<PeerEvent>,
    pub online: watch::Receiver<bool>,
    pub limiters: Limiters,
    pub stats: Arc<PeerStats>,
    pub storage: Option<Arc<Storage>>,
    pub metadata: Option<Arc<Vec<u8>>>,
    pub bitfield: Option<Bitfield>,
    pub pex: bool,
    pub dht_port: Option<u16>,
    /// The torrent's network: decides which extensions are offered and understood.
    pub net: Network,
}

/// Performs the outgoing side of the handshake.
pub async fn handshake_outgoing(
    stream: &mut BoxStream,
    info_hash: InfoHash,
    our_id: [u8; 20],
) -> std::io::Result<Handshake> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        wire::write_handshake(stream, &Handshake::new(info_hash, our_id)).await?;
        let h = wire::read_handshake(stream).await?;
        if h.info_hash != info_hash {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "info-hash mismatch",
            ));
        }
        if h.peer_id == our_id {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "connected to ourselves",
            ));
        }
        Ok(h)
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "handshake timeout"))?
}

struct UploadJob {
    req: BlockReq,
    generation: u64,
}

/// Runs a connected, handshaken peer until it closes.
pub async fn run(
    mut ctx: PeerCtx,
    stream: BoxStream,
    remote_ext: bool,
    mut cmd_rx: mpsc::Receiver<PeerCmd>,
) {
    let key = ctx.key;
    let (rd, mut wr) = tokio::io::split(stream);

    // Writer task.
    let (out_tx, mut out_rx) = mpsc::channel::<Bytes>(128);
    let writer = tokio::spawn(async move {
        while let Some(b) = out_rx.recv().await {
            if wr.write_all(&b).await.is_err() {
                break;
            }
            // Flush only when the queue is drained (batches small messages).
            if out_rx.is_empty() && wr.flush().await.is_err() {
                break;
            }
        }
        let _ = wr.shutdown().await;
    });

    // Reader task.
    let (in_tx, mut in_rx) = mpsc::channel::<Result<Message, String>>(64);
    let reader = tokio::spawn(async move {
        let mut rd = rd;
        loop {
            let r = tokio::time::timeout(IDLE_TIMEOUT, wire::read_message(&mut rd)).await;
            let item = match r {
                Ok(Ok(m)) => Ok(m),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("idle timeout".into()),
            };
            let stop = item.is_err();
            if in_tx.send(item).await.is_err() || stop {
                break;
            }
        }
    });

    // Upload worker.
    let generation = Arc::new(AtomicU64::new(0));
    let cancelled: Arc<Mutex<HashSet<BlockReq>>> = Arc::default();
    let (up_tx, mut up_rx) = mpsc::channel::<UploadJob>(MAX_UPLOAD_QUEUE);
    let storage_slot: Arc<Mutex<Option<Arc<Storage>>>> = Arc::new(Mutex::new(ctx.storage.clone()));
    let uploader = {
        let generation = generation.clone();
        let cancelled = cancelled.clone();
        let out = out_tx.clone();
        let limiters = ctx.limiters.clone();
        let stats = ctx.stats.clone();
        let storage_slot = storage_slot.clone();
        tokio::spawn(async move {
            while let Some(job) = up_rx.recv().await {
                if job.generation != generation.load(Ordering::Relaxed)
                    || cancelled.lock().expect("cancel set").remove(&job.req)
                {
                    continue;
                }
                let Some(storage) = storage_slot.lock().expect("storage slot").clone() else {
                    continue;
                };
                let Ok(data) = storage
                    .read_block(job.req.piece, job.req.offset, job.req.len)
                    .await
                else {
                    break;
                };
                limiters.global_up.acquire(data.len()).await;
                limiters.torrent_up.acquire(data.len()).await;
                if job.generation != generation.load(Ordering::Relaxed) {
                    continue;
                }
                let msg = Message::Piece {
                    index: job.req.piece,
                    begin: job.req.offset,
                    data: Bytes::from(data),
                };
                let len = job.req.len as u64;
                if out.send(msg.encode()).await.is_err() {
                    break;
                }
                stats.up.add(len);
            }
        })
    };

    let mut st = State {
        am_choking: true,
        am_interested: false,
        peer_choking: true,
        outstanding: HashMap::new(),
        asked: false,
        starved_until: None,
        target: 16,
        rtt: None,
        last_sent: Instant::now(),
        remote_ext: None,
        num_pieces: ctx.bitfield.as_ref().map(|b| b.len()),
        remote_reqq: 250,
    };
    ctx.stats.am_choking.store(true, Ordering::Relaxed);
    ctx.stats.peer_choking.store(true, Ordering::Relaxed);

    let send = |out: &mpsc::Sender<Bytes>, m: Message| {
        // try_send keeps the control loop responsive; a full queue means a stuck peer.
        out.try_send(m.encode()).is_ok()
    };

    if remote_ext {
        let hs = ext::build_handshake(
            ctx.metadata.as_ref().map(|m| m.len()),
            ctx.pex,
            ctx.dht_port.is_some(),
            ctx.net,
        );
        send(
            &out_tx,
            Message::Extended {
                id: 0,
                payload: Bytes::from(hs),
            },
        );
    }
    if let Some(bf) = &ctx.bitfield {
        if bf.count() > 0 {
            send(
                &out_tx,
                Message::Bitfield(Bytes::copy_from_slice(bf.as_bytes())),
            );
        }
    }

    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut online = ctx.online.clone();
    let reason: String = loop {
        tokio::select! {
            biased;
            changed = online.changed() => {
                if changed.is_err() || !*online.borrow() {
                    break "kill switch: I2P session down".into();
                }
            }
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break "torrent closed".into() };
                match cmd {
                    PeerCmd::Close => break "closed by torrent".into(),
                    PeerCmd::Requests(reqs) => {
                        st.asked = false;
                        let now = Instant::now();
                        for r in reqs {
                            if send(&out_tx, Message::Request { index: r.piece, begin: r.offset, length: r.len }) {
                                st.outstanding.insert(r, now);
                                st.last_sent = now;
                            } else {
                                let _ = ctx.events.send(PeerEvent::Released(key, vec![r])).await;
                            }
                        }
                    }
                    PeerCmd::NoBlocks => {
                        st.asked = false;
                        st.starved_until = Some(Instant::now() + Duration::from_secs(2));
                    }
                    PeerCmd::Interested(b) => {
                        if b != st.am_interested {
                            st.am_interested = b;
                            ctx.stats.am_interested.store(b, Ordering::Relaxed);
                            send(&out_tx, if b { Message::Interested } else { Message::NotInterested });
                            st.last_sent = Instant::now();
                        }
                    }
                    PeerCmd::Choke(c) => {
                        if c != st.am_choking {
                            st.am_choking = c;
                            ctx.stats.am_choking.store(c, Ordering::Relaxed);
                            if c {
                                // Drop queued uploads.
                                generation.fetch_add(1, Ordering::Relaxed);
                            }
                            send(&out_tx, if c { Message::Choke } else { Message::Unchoke });
                            st.last_sent = Instant::now();
                        }
                    }
                    PeerCmd::Have(i) => {
                        send(&out_tx, Message::Have(i));
                    }
                    PeerCmd::Cancel(r) => {
                        if st.outstanding.remove(&r).is_some() {
                            send(&out_tx, Message::Cancel { index: r.piece, begin: r.offset, length: r.len });
                        }
                    }
                    PeerCmd::MetaReady { storage, metadata, bitfield } => {
                        *storage_slot.lock().expect("storage slot") = Some(storage);
                        st.num_pieces = Some(bitfield.len());
                        ctx.metadata = Some(metadata);
                        if bitfield.count() > 0 {
                            send(&out_tx, Message::Bitfield(Bytes::copy_from_slice(bitfield.as_bytes())));
                        }
                    }
                    PeerCmd::RequestMetadata(p) => {
                        if let Some(id) = st.remote_ext.as_ref().and_then(|e| e.ut_metadata) {
                            send(&out_tx, Message::Extended { id, payload: Bytes::from(MetadataMsg::Request(p).encode()) });
                        }
                    }
                    PeerCmd::Pex { added, dropped } => {
                        let payload = match ctx.net {
                            Network::I2p => st.remote_ext.as_ref().and_then(|e| e.i2p_pex).map(|id| {
                                let h = |v: &[PeerAddr]| v.iter().filter(|p| p.network() == Network::I2p).map(PeerAddr::hash).collect::<Vec<_>>();
                                (id, ext::encode_pex(&h(&added), &h(&dropped)))
                            }),
                            Network::Clear => st.remote_ext.as_ref().and_then(|e| e.ut_pex).map(|id| {
                                let ips = |v: &[PeerAddr]| v.iter().filter_map(PeerAddr::ip).collect::<Vec<_>>();
                                (id, ext::encode_ut_pex(&ips(&added), &ips(&dropped)))
                            }),
                        };
                        if let Some((id, payload)) = payload {
                            send(&out_tx, Message::Extended { id, payload: Bytes::from(payload) });
                        }
                    }
                }
            }
            msg = in_rx.recv() => {
                let msg = match msg {
                    Some(Ok(m)) => m,
                    Some(Err(e)) => break e,
                    None => break "connection closed".into(),
                };
                if let Err(e) = handle_message(&mut ctx, &mut st, msg, &out_tx, &up_tx, &generation, &cancelled).await {
                    break e;
                }
            }
            _ = tick.tick() => {
                let now = Instant::now();
                ctx.stats.down.tick(Duration::from_secs(1));
                ctx.stats.up.tick(Duration::from_secs(1));
                // Adaptive pipeline depth: bandwidth × delay, plus headroom.
                let rtt = st.rtt.unwrap_or(Duration::from_secs(2));
                let bdp_blocks = (ctx.stats.down.rate() as f64 * rtt.as_secs_f64() / BLOCK_SIZE as f64) as usize;
                st.target = (bdp_blocks * 3 / 2 + 8).clamp(8, st.remote_reqq.clamp(8, 500) as usize);
                ctx.stats.queue_depth.store(st.target as u32, Ordering::Relaxed);
                ctx.stats.outstanding.store(st.outstanding.len() as u32, Ordering::Relaxed);
                // Adaptive request timeout.
                let timeout = (rtt * 6).max(MIN_REQUEST_TIMEOUT);
                let expired: Vec<BlockReq> = st.outstanding.iter()
                    .filter(|(_, t)| now.duration_since(**t) > timeout)
                    .map(|(r, _)| *r)
                    .collect();
                if !expired.is_empty() {
                    for r in &expired {
                        st.outstanding.remove(r);
                        send(&out_tx, Message::Cancel { index: r.piece, begin: r.offset, length: r.len });
                    }
                    // Snubbed: shrink the pipeline until it delivers again.
                    st.target = 4;
                    let _ = ctx.events.send(PeerEvent::Released(key, expired)).await;
                }
                if now.duration_since(st.last_sent) > KEEPALIVE {
                    send(&out_tx, Message::KeepAlive);
                    st.last_sent = now;
                }
            }
        }
        maybe_request(&ctx, &mut st).await;
    };

    reader.abort();
    uploader.abort();
    drop(out_tx);
    let _ = tokio::time::timeout(Duration::from_secs(5), writer).await;
    let outstanding: Vec<BlockReq> = st.outstanding.keys().copied().collect();
    let _ = ctx
        .events
        .send(PeerEvent::Closed {
            key,
            conn: ctx.conn,
            reason,
            outstanding,
        })
        .await;
}

struct State {
    am_choking: bool,
    am_interested: bool,
    peer_choking: bool,
    outstanding: HashMap<BlockReq, Instant>,
    asked: bool,
    starved_until: Option<Instant>,
    target: usize,
    rtt: Option<Duration>,
    last_sent: Instant,
    remote_ext: Option<ExtHandshake>,
    num_pieces: Option<u32>,
    remote_reqq: u32,
}

async fn maybe_request(ctx: &PeerCtx, st: &mut State) {
    if !st.am_interested || st.peer_choking || st.asked || st.num_pieces.is_none() {
        return;
    }
    if st.starved_until.is_some_and(|t| Instant::now() < t) {
        return;
    }
    // Batch: ask when at least a quarter of the pipeline is free.
    let free = st.target.saturating_sub(st.outstanding.len());
    if free == 0 || free * 4 < st.target {
        return;
    }
    st.asked = true;
    let _ = ctx.events.send(PeerEvent::WantBlocks(ctx.key, free)).await;
}

async fn handle_message(
    ctx: &mut PeerCtx,
    st: &mut State,
    msg: Message,
    out: &mpsc::Sender<Bytes>,
    up_tx: &mpsc::Sender<UploadJob>,
    generation: &AtomicU64,
    cancelled: &Mutex<HashSet<BlockReq>>,
) -> Result<(), String> {
    let key = ctx.key;
    let ev = &ctx.events;
    match msg {
        Message::KeepAlive | Message::Port(_) => {}
        Message::Choke => {
            st.peer_choking = true;
            ctx.stats.peer_choking.store(true, Ordering::Relaxed);
            // Pending requests are void after a choke.
            let reqs: Vec<BlockReq> = st.outstanding.drain().map(|(r, _)| r).collect();
            if !reqs.is_empty() {
                let _ = ev.send(PeerEvent::Released(key, reqs)).await;
            }
            let _ = ev.send(PeerEvent::Choked(key, true)).await;
        }
        Message::Unchoke => {
            st.peer_choking = false;
            ctx.stats.peer_choking.store(false, Ordering::Relaxed);
            st.starved_until = None;
            let _ = ev.send(PeerEvent::Choked(key, false)).await;
        }
        Message::Interested | Message::NotInterested => {
            let b = matches!(msg, Message::Interested);
            ctx.stats.peer_interested.store(b, Ordering::Relaxed);
            let _ = ev.send(PeerEvent::Interested(key, b)).await;
        }
        Message::Have(i) => {
            if st.num_pieces.is_some_and(|n| i >= n) {
                return Err("HAVE out of range".into());
            }
            ctx.stats.remote_pieces.fetch_add(1, Ordering::Relaxed);
            st.starved_until = None;
            let _ = ev.send(PeerEvent::Have(key, i)).await;
        }
        Message::Bitfield(b) => {
            if let Some(n) = st.num_pieces {
                let bf = Bitfield::from_bytes(&b, n).ok_or("bad bitfield length")?;
                ctx.stats.remote_pieces.store(bf.count(), Ordering::Relaxed);
            }
            let _ = ev.send(PeerEvent::Bitfield(key, b)).await;
        }
        Message::Request {
            index,
            begin,
            length,
        } => {
            let Some(n) = st.num_pieces else {
                return Ok(());
            };
            if index >= n || length == 0 || length > MAX_REQUEST_LEN {
                return Err("invalid request".into());
            }
            if st.am_choking {
                return Ok(()); // ignore requests while choked
            }
            let req = BlockReq {
                piece: index,
                offset: begin,
                len: length,
            };
            cancelled.lock().expect("cancel set").remove(&req);
            let _ = up_tx.try_send(UploadJob {
                req,
                generation: generation.load(Ordering::Relaxed),
            });
        }
        Message::Cancel {
            index,
            begin,
            length,
        } => {
            let mut c = cancelled.lock().expect("cancel set");
            if c.len() < 4 * MAX_UPLOAD_QUEUE {
                c.insert(BlockReq {
                    piece: index,
                    offset: begin,
                    len: length,
                });
            }
        }
        Message::Piece { index, begin, data } => {
            let req = BlockReq {
                piece: index,
                offset: begin,
                len: data.len() as u32,
            };
            if let Some(sent) = st.outstanding.remove(&req) {
                let sample = sent.elapsed();
                st.rtt = Some(match st.rtt {
                    None => sample,
                    Some(r) => (r * 7 + sample) / 8,
                });
                ctx.stats.rtt_ms.store(
                    st.rtt.unwrap_or_default().as_millis() as u64,
                    Ordering::Relaxed,
                );
            }
            ctx.stats.down.add(data.len() as u64);
            ctx.limiters.global_down.acquire(data.len()).await;
            ctx.limiters.torrent_down.acquire(data.len()).await;
            let _ = ev
                .send(PeerEvent::Block {
                    key,
                    piece: index,
                    offset: begin,
                    data,
                })
                .await;
        }
        Message::Extended { id, payload } => match id {
            0 => {
                if let Some(h) = ext::parse_handshake(&payload) {
                    if let Some(q) = h.reqq {
                        st.remote_reqq = q.clamp(1, 2000);
                    }
                    if let (Some(_), Some(port)) = (h.i2p_dht, ctx.dht_port) {
                        let _ = out.try_send(
                            Message::Extended {
                                id: h.i2p_dht.unwrap_or(0),
                                payload: Bytes::from(ext::encode_dht_ports(port)),
                            }
                            .encode(),
                        );
                    }
                    st.remote_ext = Some(h.clone());
                    let _ = ev.send(PeerEvent::Ext(key, h)).await;
                }
            }
            ext::UT_METADATA => {
                if let Some(m) = MetadataMsg::decode(&payload) {
                    if let MetadataMsg::Request(p) = m {
                        let reply = match (
                            &ctx.metadata,
                            st.remote_ext.as_ref().and_then(|e| e.ut_metadata),
                        ) {
                            (Some(md), Some(rid)) => {
                                let start = p as usize * ext::METADATA_PIECE;
                                let msg = if start < md.len() {
                                    let end = (start + ext::METADATA_PIECE).min(md.len());
                                    MetadataMsg::Data {
                                        piece: p,
                                        total_size: md.len(),
                                        data: md[start..end].to_vec(),
                                    }
                                } else {
                                    MetadataMsg::Reject(p)
                                };
                                Some((rid, msg))
                            }
                            (None, Some(rid)) => Some((rid, MetadataMsg::Reject(p))),
                            _ => None,
                        };
                        if let Some((rid, msg)) = reply {
                            let _ = out.try_send(
                                Message::Extended {
                                    id: rid,
                                    payload: Bytes::from(msg.encode()),
                                }
                                .encode(),
                            );
                        }
                    } else {
                        let _ = ev.send(PeerEvent::Metadata(key, m)).await;
                    }
                }
            }
            ext::I2P_PEX if ctx.pex => {
                let added = match ctx.net {
                    Network::I2p => ext::decode_pex(&payload).map(|(a, _)| a),
                    Network::Clear => ext::decode_ut_pex(&payload).map(|(a, _)| a),
                };
                if let Some(added) = added.filter(|a| !a.is_empty()) {
                    let _ = ev.send(PeerEvent::Pex(key, added)).await;
                }
            }
            ext::I2P_DHT if ctx.net == Network::I2p => {
                if let Some((port, _)) = ext::decode_dht_ports(&payload) {
                    let _ = ev.send(PeerEvent::DhtPort(key, port)).await;
                }
            }
            _ => {}
        },
    }
    Ok(())
}

/// Small helper used by the torrent to keep at most N peers in a queue of candidates.
pub fn dedup_push(q: &mut VecDeque<PeerAddr>, p: PeerAddr, max: usize) {
    if !q.contains(&p) && q.len() < max {
        q.push_back(p);
    }
}
