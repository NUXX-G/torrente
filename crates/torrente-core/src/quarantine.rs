//! Quarantine (SPEC §8).
//!
//! New torrents download into `<quarantine>/<info hash>/`. Each file is hashed and analysed
//! as soon as it completes (file-type checks, then local engines, then online engines); when
//! the torrent completes, any file not analysed yet is, and the torrent moves to its
//! destination only if every file is CLEAN, or UNKNOWN when no confirmation is required.
//! Otherwise it stays in quarantine, paused so it is not shared further, until the user
//! deletes it, keeps it, or releases it with explicit confirmation.
//!
//! Files that complete after the torrent left quarantine (e.g. un-skipped later) are
//! analysed where they are; a bad verdict pauses the torrent and raises the alert again.
//!
//! Online verdicts are cached by hash in the state store (encrypted when state encryption is
//! on), and only when history is kept: the cache is itself a record of what you downloaded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use torrente_bt::{Engine, EngineEvent, FilePriority, InfoHash, TorrentDetail};
use torrente_scan::{combine, EngineResult, FileReport, ScanEngine, TorrentKind, Verdict};

use crate::state::State;

const PREFIX: &str = "quarantine.";
const CACHE_PREFIX: &str = "scan.";
/// How long an online verdict is reused. "Unknown" expires sooner: new samples are added to
/// the databases every day.
const CACHE_TTL: u64 = 30 * 24 * 3600;
const CACHE_TTL_UNKNOWN: u64 = 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Still downloading into quarantine.
    Downloading,
    Scanning,
    /// Something was found (or confirmation is needed): waiting for the user.
    Held,
    /// The user chose to keep it in quarantine.
    Kept,
    /// Left quarantine; later files are still analysed in place.
    Released,
}

/// What the store keeps per torrent that went through quarantine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub final_dir: PathBuf,
    pub status: Status,
    pub reports: Vec<FileReport>,
    /// Why a torrent that looked fine is still held (e.g. the destination already exists).
    #[serde(default)]
    pub note: Option<String>,
}

/// User decisions on a held torrent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Move to the destination despite the verdict (explicit confirmation in the UI).
    Release,
    /// Stay in quarantine; stop asking.
    Keep,
    /// Remove the torrent and its files.
    Delete,
}

#[derive(Serialize, Deserialize)]
struct Cached {
    at: u64,
    verdict: Verdict,
}

pub struct Quarantine {
    engine: Engine,
    state: Arc<State>,
    root: PathBuf,
    engines: RwLock<Vec<Arc<dyn ScanEngine>>>,
    confirm_unknown: AtomicBool,
    cache: AtomicBool,
    locks: Mutex<HashMap<InfoHash, Arc<tokio::sync::Mutex<()>>>>,
}

fn key(id: &InfoHash) -> String {
    format!("{PREFIX}{}", id.to_hex())
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Quarantine {
    /// `cache`: keep online verdicts by hash (only when history is kept).
    pub fn new(
        engine: Engine,
        state: Arc<State>,
        root: PathBuf,
        confirm_unknown: bool,
        cache: bool,
    ) -> Arc<Self> {
        Arc::new(Quarantine {
            engine,
            state,
            root,
            engines: RwLock::default(),
            confirm_unknown: AtomicBool::new(confirm_unknown),
            cache: AtomicBool::new(cache),
            locks: Mutex::default(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a new torrent downloads while in quarantine.
    pub fn dir_for(&self, id: &InfoHash) -> PathBuf {
        self.root.join(id.to_hex())
    }

    pub fn set_engines(&self, engines: Vec<Arc<dyn ScanEngine>>) {
        *self.engines.write().expect("engines") = engines;
    }

    pub fn engine_ids(&self) -> Vec<&'static str> {
        self.engines
            .read()
            .expect("engines")
            .iter()
            .map(|e| e.id())
            .collect()
    }

    pub fn set_confirm_unknown(&self, on: bool) {
        self.confirm_unknown.store(on, Ordering::Relaxed);
    }

    /// Turning the cache off also deletes it.
    pub fn set_cache(&self, on: bool) {
        self.cache.store(on, Ordering::Relaxed);
        if !on {
            let _ = self.state.delete_prefix(CACHE_PREFIX);
        }
    }

    pub fn record(&self, id: &InfoHash) -> Option<Record> {
        let raw = self.state.get(&key(id)).ok()??;
        serde_json::from_slice(&raw).ok()
    }

    fn put(&self, id: &InfoHash, r: &Record) {
        if let Ok(b) = serde_json::to_vec(r) {
            let _ = self.state.put(&key(id), &b);
        }
    }

    /// Drops the record of a torrent that could not be added.
    pub fn discard(&self, id: &InfoHash) {
        self.forget(id);
    }

    fn forget(&self, id: &InfoHash) {
        let _ = self.state.delete(&key(id));
        self.locks.lock().expect("locks").remove(id);
    }

    fn lock(&self, id: &InfoHash) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .expect("locks")
            .entry(*id)
            .or_default()
            .clone()
    }

    /// Notes that `id` downloads into quarantine and belongs in `final_dir` afterwards.
    pub fn register(&self, id: InfoHash, final_dir: PathBuf) {
        self.put(
            &id,
            &Record {
                final_dir,
                status: Status::Downloading,
                reports: Vec::new(),
                note: None,
            },
        );
    }

    /// One word for the torrent list: pending (downloading into quarantine), scanning, or the
    /// worst verdict among its files.
    pub fn summary(&self, id: &InfoHash) -> Option<String> {
        let r = self.record(id)?;
        Some(match r.status {
            Status::Downloading => "pending".into(),
            Status::Scanning => "scanning".into(),
            // Never blank for a decided torrent: a hold with no report (nothing could be
            // analysed) shows as an error, a release with none as unknown.
            status => r
                .reports
                .iter()
                .map(|f| &f.verdict)
                .max_by_key(|v| v.severity())
                .map(|v| v.label())
                .unwrap_or(if status == Status::Released {
                    "unknown"
                } else {
                    "error"
                })
                .into(),
        })
    }

    /// Torrents still in quarantine (for the interface), with their names.
    pub fn list(&self) -> Vec<(InfoHash, String, Record)> {
        self.engine
            .list()
            .into_iter()
            .filter_map(|s| {
                let r = self.record(&s.id)?;
                (r.status != Status::Released).then_some((s.id, s.name, r))
            })
            .collect()
    }

    /// Follows engine events. Also finishes torrents that completed while we were not
    /// running (or were interrupted mid-scan).
    pub fn spawn(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        let mut events = self.engine.subscribe();
        tokio::spawn(async move {
            me.catch_up();
            loop {
                match events.recv().await {
                    Ok(EngineEvent::FileCompleted { id, .. }) => {
                        let q = me.clone();
                        tokio::spawn(async move { q.reconcile(id).await });
                    }
                    Ok(EngineEvent::TorrentCompleted { id, .. }) => {
                        let q = me.clone();
                        tokio::spawn(async move { q.finish(id).await });
                    }
                    Ok(EngineEvent::TorrentRemoved { id }) => {
                        me.forget(&id);
                        // Leftover empty folder of a torrent removed from quarantine.
                        let _ = std::fs::remove_dir(me.dir_for(&id));
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => me.catch_up(),
                    Err(_) => break,
                }
            }
        })
    }

    /// After start-up or missed events: finish completed torrents still in quarantine and
    /// analyse any completed file that has no report yet (also for released torrents).
    fn catch_up(self: &Arc<Self>) {
        for s in self.engine.list() {
            let Some(r) = self.record(&s.id) else {
                continue;
            };
            let q = self.clone();
            let pending = matches!(r.status, Status::Downloading | Status::Scanning);
            if pending && (s.completed_at.is_some() || s.progress >= 1.0) {
                tokio::spawn(async move { q.finish(s.id).await });
            } else {
                tokio::spawn(async move { q.reconcile(s.id).await });
            }
        }
    }

    /// Analyses every completed file without a report. A bad verdict on a torrent that
    /// already left quarantine pauses it and raises the alert again.
    pub async fn reconcile(&self, id: InfoHash) {
        let lock = self.lock(&id);
        let _g = lock.lock().await;
        let Some(mut rec) = self.record(&id) else {
            return;
        };
        if matches!(rec.status, Status::Kept | Status::Scanning) {
            return;
        }
        let Ok(detail) = self.engine.detail(id).await else {
            return;
        };
        let kind = kind_of(&detail);
        let mut changed = false;
        let mut bad = false;
        let confirm = self.confirm_unknown.load(Ordering::Relaxed);
        for f in detail
            .files
            .iter()
            .filter(|f| f.size > 0 && f.done >= f.size)
        {
            // A report made while the file was incomplete does not count.
            if rec
                .reports
                .iter()
                .any(|r| r.path == f.path && r.size == f.size && !r.partial)
            {
                continue;
            }
            let full = detail.snapshot.save_dir.join(&f.path);
            let report = self
                .analyse(&full, &f.path, f.size, kind, f.done < f.size)
                .await;
            bad |= !report.verdict.releasable(confirm);
            rec.reports.retain(|r| r.path != report.path);
            rec.reports.push(report);
            changed = true;
        }
        if !changed {
            return;
        }
        if rec.status == Status::Released && bad {
            // Already out of quarantine: stop sharing and ask the user again.
            let _ = self.engine.pause(id).await;
            rec.status = Status::Held;
        }
        self.put(&id, &rec);
    }

    /// The torrent completed: analyse what is missing and decide.
    pub async fn finish(&self, id: InfoHash) {
        let lock = self.lock(&id);
        let _g = lock.lock().await;
        let Some(mut rec) = self.record(&id) else {
            return;
        };
        if !matches!(rec.status, Status::Downloading | Status::Scanning) {
            return;
        }
        rec.status = Status::Scanning;
        self.put(&id, &rec);
        let Ok(detail) = self.engine.detail(id).await else {
            return;
        };
        let kind = kind_of(&detail);
        // Everything that will move with the torrent: wanted files, and skipped files that
        // have data on disk anyway (pieces span file boundaries; a file may have been
        // skipped after it downloaded). Earlier reports are kept, so a bad one still counts.
        for f in detail.files.iter().filter(|f| f.size > 0) {
            let full = detail.snapshot.save_dir.join(&f.path);
            let present = f.priority != FilePriority::Skip || f.done > 0 || full.exists();
            let known = rec
                .reports
                .iter()
                .any(|r| r.path == f.path && r.size == f.size);
            if present && !known {
                let report = self
                    .analyse(&full, &f.path, f.size, kind, f.done < f.size)
                    .await;
                rec.reports.retain(|r| r.path != report.path);
                rec.reports.push(report);
            }
        }
        let confirm = self.confirm_unknown.load(Ordering::Relaxed);
        let has_data = detail.files.iter().any(|f| f.size > 0);
        if has_data && rec.reports.is_empty() {
            // Nothing analysed: never release blindly.
            let _ = self.engine.pause(id).await;
            rec.status = Status::Held;
            rec.note = Some("no file could be analysed".into());
            self.put(&id, &rec);
        } else if rec.reports.iter().all(|r| r.verdict.releasable(confirm)) {
            match self.release(id, &detail, &rec).await {
                Ok(()) => {
                    rec.status = Status::Released;
                    rec.note = None;
                    self.put(&id, &rec);
                }
                Err(e) => {
                    let _ = self.engine.pause(id).await;
                    rec.status = Status::Held;
                    rec.note = Some(format!("cannot move to the destination: {e}"));
                    self.put(&id, &rec);
                }
            }
        } else {
            // Stop sharing files we consider dangerous, then raise the alert.
            let _ = self.engine.pause(id).await;
            rec.status = Status::Held;
            self.put(&id, &rec);
        }
    }

    /// Moves the data to its destination and removes the emptied quarantine folder.
    async fn release(
        &self,
        id: InfoHash,
        detail: &TorrentDetail,
        rec: &Record,
    ) -> Result<(), String> {
        let from = detail.snapshot.save_dir.clone();
        if from == rec.final_dir {
            return Ok(());
        }
        self.engine.move_storage(id, rec.final_dir.clone()).await?;
        if from.starts_with(&self.root) {
            let _ = std::fs::remove_dir(&from);
        }
        Ok(())
    }

    /// Hashes, file-type checks, then engines (local first; online through the cache).
    async fn analyse(
        &self,
        full: &Path,
        rel: &Path,
        size: u64,
        kind: TorrentKind,
        partial: bool,
    ) -> FileReport {
        let (p, name) = (full.to_path_buf(), rel.to_path_buf());
        let pre = tokio::task::spawn_blocking(move || {
            let findings = torrente_scan::inspect(&p, &name, kind);
            torrente_scan::hash_file(&p).map(|(h, n)| (h, n, findings))
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| e.to_string()));
        let (hashes, size, findings) = match pre {
            Ok(v) => v,
            Err(e) => {
                return FileReport {
                    path: rel.to_path_buf(),
                    size,
                    hashes: torrente_scan::Hashes {
                        sha256: String::new(),
                        sha1: String::new(),
                        md5: String::new(),
                    },
                    findings: Vec::new(),
                    engines: Vec::new(),
                    verdict: Verdict::Error(format!("cannot read the file: {e}")),
                    partial,
                }
            }
        };
        let engines = self.engines.read().expect("engines").clone();
        let mut results = Vec::new();
        for local in [true, false] {
            for e in engines.iter().filter(|e| e.local() == local) {
                let verdict = if local {
                    e.scan(full, &hashes).await
                } else {
                    match self.cached(e.id(), &hashes.sha256) {
                        Some(v) => v,
                        None => {
                            let v = e.scan(full, &hashes).await;
                            self.store(e.id(), &hashes.sha256, &v);
                            v
                        }
                    }
                };
                results.push(EngineResult {
                    engine: e.id().into(),
                    verdict,
                });
            }
        }
        let verdict = combine(&findings, &results);
        FileReport {
            path: rel.to_path_buf(),
            size,
            hashes,
            findings,
            engines: results,
            verdict,
            partial,
        }
    }

    fn cache_key(engine: &str, sha256: &str) -> String {
        format!("{CACHE_PREFIX}{engine}.{sha256}")
    }

    fn cached(&self, engine: &str, sha256: &str) -> Option<Verdict> {
        if !self.cache.load(Ordering::Relaxed) {
            return None;
        }
        let raw = self.state.get(&Self::cache_key(engine, sha256)).ok()??;
        let c: Cached = serde_json::from_slice(&raw).ok()?;
        let ttl = if c.verdict == Verdict::Unknown {
            CACHE_TTL_UNKNOWN
        } else {
            CACHE_TTL
        };
        (now().saturating_sub(c.at) < ttl).then_some(c.verdict)
    }

    fn store(&self, engine: &str, sha256: &str, v: &Verdict) {
        // Errors are never cached: the next analysis should try again.
        if !self.cache.load(Ordering::Relaxed) || matches!(v, Verdict::Error(_)) {
            return;
        }
        let c = Cached {
            at: now(),
            verdict: v.clone(),
        };
        if let Ok(b) = serde_json::to_vec(&c) {
            let _ = self.state.put(&Self::cache_key(engine, sha256), &b);
        }
    }

    pub async fn act(&self, id: InfoHash, action: Action) -> Result<(), String> {
        let lock = self.lock(&id);
        let _g = lock.lock().await;
        let mut rec = self.record(&id).ok_or("not in quarantine")?;
        if matches!(rec.status, Status::Downloading | Status::Scanning) && action != Action::Delete
        {
            return Err("still downloading or being analysed".into());
        }
        match action {
            Action::Release => {
                let detail = self.engine.detail(id).await.map_err(|e| e.to_string())?;
                self.release(id, &detail, &rec).await?;
                rec.status = Status::Released;
                rec.note = None;
                self.put(&id, &rec);
                let _ = self.engine.resume(id).await;
            }
            Action::Keep => {
                rec.status = Status::Kept;
                self.put(&id, &rec);
            }
            Action::Delete => {
                self.engine
                    .remove(id, true)
                    .await
                    .map_err(|e| e.to_string())?;
                // TorrentRemoved forgets the record and removes the folder.
            }
        }
        Ok(())
    }
}

fn kind_of(detail: &TorrentDetail) -> TorrentKind {
    TorrentKind::of(
        &detail
            .files
            .iter()
            .filter(|f| f.priority != FilePriority::Skip)
            .map(|f| (f.path.as_path(), f.size))
            .collect::<Vec<_>>(),
    )
}
