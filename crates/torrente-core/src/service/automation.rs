//! RSS auto-download and the scheduler, running inside the service.
//!
//! RSS: every enabled feed is checked at its interval with ±25 % random jitter (no fixed
//! pattern on the network). Only items that appear after the first check of a feed are
//! downloaded, so adding a feed never floods the queue with its backlog. Seen items are
//! remembered as truncated hashes of their ids — on disk only with `keep_history`; otherwise
//! in memory, and the first check after a start just learns the current items.
//!
//! Scheduler: applies the rule in force on every change; pauses only torrents that are
//! running and resumes only those it paused itself, never one held in quarantine.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use torrente_bt::{InfoHash, TorrentState};

use super::Service;
use crate::api::{AddRequest, AddSource, ApiError, ApiResult, FeedEntry, FeedStatus, RouterState};
use crate::config::RssFeed;
use crate::feed::{self, FeedItem, Rule};
use crate::quarantine::Status as QStatus;
use crate::scheduler::{self, Desired, Moment};

/// Downloads started by one check of one feed, at most.
const MAX_ADDS_PER_CHECK: usize = 20;
/// Seen item ids remembered per feed.
const MAX_SEEN: usize = 5000;
const MIN_INTERVAL_MINUTES: u32 = 10;
const SCHEDULER_PAUSED_KEY: &str = "scheduler.paused";

type ItemKey = [u8; 16];

fn item_key(id: &str) -> ItemKey {
    Sha256::digest(id.as_bytes())[..16]
        .try_into()
        .expect("16 bytes")
}

fn seen_key(url: &str) -> String {
    format!(
        "rss.seen.{}",
        hex::encode(&Sha256::digest(url.as_bytes())[..16])
    )
}

#[derive(Default)]
struct FeedRun {
    next: Option<Instant>,
    checked: Option<Instant>,
    error: Option<String>,
    items: Vec<FeedItem>,
    downloaded: HashSet<ItemKey>,
    /// `None` until the first check (or the saved set) is known.
    seen: Option<Vec<ItemKey>>,
}

#[derive(Default)]
pub(super) struct RssRuntime {
    feeds: Mutex<HashMap<String, FeedRun>>,
    wake: Notify,
}

#[derive(Default)]
pub(super) struct SchedRuntime {
    last: Mutex<Option<Desired>>,
    /// The user's own global limits (restored when no rule is in force).
    pub(super) user_limits: Mutex<(u64, u64)>,
}

fn jittered(minutes: u32) -> Duration {
    let base = f64::from(minutes.max(MIN_INTERVAL_MINUTES)) * 60.0;
    Duration::from_secs_f64(base * rand::random_range(0.75..1.25))
}

impl Service {
    pub(super) fn spawn_automation(self: &Arc<Self>) {
        tokio::spawn(self.clone().rss_loop());
        tokio::spawn(self.clone().scheduler_loop());
    }

    /// Whether fetches may run: the I2P session is up (or a test connector is in use).
    fn online(&self) -> bool {
        self.web_override.is_some() || *self.router_state.borrow() == RouterState::Ready
    }

    // ---------------------------------------------------------------- RSS

    async fn rss_loop(self: Arc<Self>) {
        let mut shutdown = self.shutdown_tx.subscribe();
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                _ = self.rss.wake.notified() => {}
                _ = shutdown.changed() => return,
            }
            if self.stopping() {
                return;
            }
            if !self.online() {
                continue; // kill switch: nothing leaves until the session is back
            }
            let now = Instant::now();
            let due: Vec<RssFeed> = {
                let feeds = self.rss.feeds.lock().expect("rss");
                self.config()
                    .rss
                    .feeds
                    .into_iter()
                    .filter(|f| f.enabled)
                    .filter(|f| {
                        feeds
                            .get(&f.url)
                            .and_then(|r| r.next)
                            .is_none_or(|n| n <= now)
                    })
                    .collect()
            };
            for f in due {
                if self.stopping() || !self.online() {
                    break;
                }
                self.check_feed(&f).await;
            }
        }
    }

    fn load_seen(&self, url: &str) -> Option<Vec<ItemKey>> {
        if !self.config().privacy.keep_history {
            return None;
        }
        let raw = self.state.get(&seen_key(url)).ok()??;
        Some(
            raw.as_chunks::<16>()
                .0
                .iter()
                .copied()
                .take(MAX_SEEN)
                .collect(),
        )
    }

    async fn check_feed(&self, f: &RssFeed) {
        let rules: Result<Vec<(usize, Rule)>, String> = f
            .rules
            .iter()
            .enumerate()
            .map(|(i, r)| Rule::new(r).map(|c| (i, c)))
            .collect();
        let fetched = match rules {
            Err(e) => Err(e),
            Ok(rules) => {
                let web = self.web();
                crate::web::get(web.as_ref(), &f.url, feed::MAX_FEED_BYTES)
                    .await
                    .and_then(|p| feed::parse(&p.body))
                    .map(|items| (rules, items))
            }
        };
        let saved = self.load_seen(&f.url);
        let mut adds: Vec<(ItemKey, String, usize)> = Vec::new();
        let error = {
            let mut feeds = self.rss.feeds.lock().expect("rss");
            let run = feeds.entry(f.url.clone()).or_default();
            run.checked = Some(Instant::now());
            run.next = Some(Instant::now() + jittered(f.interval_minutes));
            match fetched {
                Err(e) => {
                    run.error = Some(e.clone());
                    Some(e)
                }
                Ok((rules, items)) => {
                    run.error = None;
                    if run.seen.is_none() {
                        run.seen = saved;
                    }
                    let first = run.seen.is_none();
                    let seen = run.seen.get_or_insert_with(Vec::new);
                    let known: HashSet<ItemKey> = seen.iter().copied().collect();
                    // Oldest first, so the newest ids stay when the set is trimmed.
                    for item in items.iter().rev() {
                        let k = item_key(&item.id);
                        if known.contains(&k) {
                            continue;
                        }
                        seen.push(k);
                        if first || adds.len() >= MAX_ADDS_PER_CHECK {
                            continue;
                        }
                        let (Some(link), Some((i, _))) = (
                            item.torrent.as_ref(),
                            rules.iter().find(|(_, r)| r.matches(item)),
                        ) else {
                            continue;
                        };
                        adds.push((k, link.clone(), *i));
                    }
                    if seen.len() > MAX_SEEN {
                        let cut = seen.len() - MAX_SEEN;
                        seen.drain(..cut);
                    }
                    run.items = items;
                    None
                }
            }
        };
        if error.is_none() && self.config().privacy.keep_history {
            let bytes = {
                let feeds = self.rss.feeds.lock().expect("rss");
                feeds
                    .get(&f.url)
                    .and_then(|r| r.seen.as_ref())
                    .map(|s| s.concat())
                    .unwrap_or_default()
            };
            let _ = self.state.put(&seen_key(&f.url), &bytes);
        }
        for (k, link, rule) in adds {
            let r = &f.rules[rule];
            let req = AddRequest {
                source: AddSource::Link(link),
                save_dir: r.download_dir.clone(),
                paused: false,
                sequential: r.sequential.then_some(true),
                choose_files: false,
                network: Default::default(),
            };
            let outcome = self.add_request(req).await;
            let mut feeds = self.rss.feeds.lock().expect("rss");
            let run = feeds.entry(f.url.clone()).or_default();
            match outcome {
                Ok(_) => {
                    run.downloaded.insert(k);
                }
                Err(e) if e.0.contains("already") => {}
                Err(e) => run.error = Some(format!("download: {e}")),
            }
        }
    }

    pub(super) fn rss_status(&self) -> Vec<FeedStatus> {
        let now = Instant::now();
        let feeds = self.rss.feeds.lock().expect("rss");
        self.config()
            .rss
            .feeds
            .into_iter()
            .map(|feed| {
                let run = feeds.get(&feed.url);
                FeedStatus {
                    checked_secs_ago: run
                        .and_then(|r| r.checked)
                        .map(|t| now.saturating_duration_since(t).as_secs()),
                    next_check_secs: run
                        .and_then(|r| r.next)
                        .map(|t| t.saturating_duration_since(now).as_secs()),
                    error: run.and_then(|r| r.error.clone()),
                    items: run
                        .map(|r| {
                            r.items
                                .iter()
                                .map(|i| FeedEntry {
                                    downloaded: r.downloaded.contains(&item_key(&i.id)),
                                    item: i.clone(),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    feed,
                }
            })
            .collect()
    }

    pub(super) fn rss_check_now(&self, url: Option<&str>) -> ApiResult<()> {
        let cfg = self.config();
        if let Some(u) = url {
            if !cfg.rss.feeds.iter().any(|f| f.url == u) {
                return Err(ApiError::new("no such feed"));
            }
        }
        let mut feeds = self.rss.feeds.lock().expect("rss");
        for f in cfg
            .rss
            .feeds
            .iter()
            .filter(|f| url.is_none_or(|u| u == f.url))
        {
            feeds.entry(f.url.clone()).or_default().next = Some(Instant::now());
        }
        drop(feeds);
        self.rss.wake.notify_one();
        Ok(())
    }

    /// Forgets the runtime state (and saved seen set) of a removed feed.
    pub(super) fn rss_forget(&self, url: &str) {
        self.rss.feeds.lock().expect("rss").remove(url);
        let _ = self.state.delete(&seen_key(url));
    }

    // ---------------------------------------------------------- scheduler

    async fn scheduler_loop(self: Arc<Self>) {
        let mut shutdown = self.shutdown_tx.subscribe();
        loop {
            self.apply_schedule().await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(20)) => {}
                _ = shutdown.changed() => return,
            }
            if self.stopping() {
                return;
            }
        }
    }

    pub(super) fn desired_schedule(&self) -> (Desired, Option<usize>) {
        let cfg = self.config().scheduler;
        if !cfg.enabled {
            return (Desired::Normal, None);
        }
        let now = Moment::now();
        (
            scheduler::desired(&cfg.rules, now),
            scheduler::active(&cfg.rules, now),
        )
    }

    pub(super) async fn apply_schedule(&self) {
        let (want, _) = self.desired_schedule();
        let last = *self.sched.last.lock().expect("sched");
        if last == Some(want) {
            return;
        }
        // Leaving a pause window: resume what the scheduler paused.
        if last == Some(Desired::Paused) || (last.is_none() && want != Desired::Paused) {
            for id in self.scheduler_paused() {
                let held = self
                    .quarantine
                    .record(&id)
                    .is_some_and(|r| matches!(r.status, QStatus::Held | QStatus::Kept));
                if !held {
                    let _ = self.engine.resume(id).await;
                }
            }
            self.set_scheduler_paused(&[]);
        }
        match want {
            Desired::Normal => {
                let (d, u) = *self.sched.user_limits.lock().expect("sched");
                self.engine.set_global_limits(d, u);
            }
            Desired::Limits { down, up } => self.engine.set_global_limits(down, up),
            Desired::Paused => {
                let (d, u) = *self.sched.user_limits.lock().expect("sched");
                self.engine.set_global_limits(d, u);
                let mut paused = self.scheduler_paused();
                for s in self.engine.list() {
                    let running = !matches!(s.state, TorrentState::Paused | TorrentState::Error(_));
                    if running && !paused.contains(&s.id) && self.engine.pause(s.id).await.is_ok() {
                        paused.push(s.id);
                    }
                }
                self.set_scheduler_paused(&paused);
            }
        }
        *self.sched.last.lock().expect("sched") = Some(want);
    }

    fn scheduler_paused(&self) -> Vec<InfoHash> {
        let Ok(Some(raw)) = self.state.get(SCHEDULER_PAUSED_KEY) else {
            return Vec::new();
        };
        raw.as_chunks::<20>()
            .0
            .iter()
            .map(|c| InfoHash(*c))
            .collect()
    }

    fn set_scheduler_paused(&self, ids: &[InfoHash]) {
        if ids.is_empty() {
            let _ = self.state.delete(SCHEDULER_PAUSED_KEY);
        } else {
            let bytes: Vec<u8> = ids.iter().flat_map(|i| i.0).collect();
            let _ = self.state.put(SCHEDULER_PAUSED_KEY, &bytes);
        }
    }

    /// Text for the status bar.
    pub(super) fn schedule_label(&self) -> Option<String> {
        match self.desired_schedule().0 {
            Desired::Normal => None,
            Desired::Paused => Some("paused".into()),
            Desired::Limits { down, up } => {
                let k = |v: u64| {
                    if v == 0 {
                        "∞".to_owned()
                    } else {
                        (v / 1024).to_string()
                    }
                };
                Some(format!("limit {}/{} KiB/s", k(down), k(up)))
            }
        }
    }
}
