//! The real interface driven by simulated data: for the README's GIF and screenshots
//! (`docs/tapes/*.tape`). Nothing touches the network or the disk.
//!
//! `cargo run -p torrente-tui --example demo -- [--wizard] [es] [--screen N]`
//!
//! The content is neutral sample data made up for the demo.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use torrente_core::api::*;
use torrente_core::config::{Config, Language};
use torrente_tui::app::Screen;
use torrente_tui::wizard::{self, RouterProbe};
use torrente_tui::TuiOptions;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

struct Item {
    id: String,
    name: &'static str,
    size: u64,
    /// Bytes per second while downloading.
    rate: u64,
    /// Progress at start, 0..=1.
    start: f64,
    paused: bool,
    sequential: bool,
    files: Vec<(&'static str, u64)>,
}

struct Demo {
    started: Instant,
    items: Mutex<Vec<Item>>,
}

fn hex_id(seed: u8) -> String {
    (0..20u8)
        .map(|i| format!("{:02x}", seed.wrapping_mul(37).wrapping_add(i * 11)))
        .collect()
}

impl Demo {
    fn new() -> Demo {
        let items = vec![
            Item {
                id: hex_id(1),
                name: "Open-source OS installer 24.1 (x86_64)",
                size: 3 * GIB + 200 * MIB,
                rate: 620_000,
                start: 0.41,
                paused: false,
                sequential: false,
                files: vec![
                    ("os-installer-24.1-x86_64.iso", 3 * GIB + 199 * MIB),
                    ("SHA256SUMS", 1_024),
                    ("README.txt", 4_096),
                ],
            },
            Item {
                id: hex_id(2),
                name: "Public-domain audiobook collection",
                size: GIB + 640 * MIB,
                rate: 410_000,
                start: 0.73,
                paused: false,
                sequential: true,
                files: vec![
                    ("audiobooks/part-01.ogg", 420 * MIB),
                    ("audiobooks/part-02.ogg", 410 * MIB),
                    ("audiobooks/part-03.ogg", 400 * MIB),
                    ("audiobooks/part-04.ogg", 410 * MIB),
                ],
            },
            Item {
                id: hex_id(3),
                name: "Creative Commons nature footage (4K)",
                size: 8 * GIB,
                rate: 0,
                start: 1.0,
                paused: false,
                sequential: false,
                files: vec![
                    ("footage/forest.mkv", 4 * GIB),
                    ("footage/coast.mkv", 4 * GIB),
                ],
            },
            Item {
                id: hex_id(4),
                name: "Open dataset: weather stations 1950-2025",
                size: 2 * GIB + 300 * MIB,
                rate: 280_000,
                start: 0.12,
                paused: false,
                sequential: false,
                files: vec![("weather/stations.csv.zst", 2 * GIB + 300 * MIB)],
            },
            Item {
                id: hex_id(5),
                name: "Free software conference talks 2025",
                size: 5 * GIB + 512 * MIB,
                rate: 0,
                start: 0.27,
                paused: true,
                sequential: false,
                files: vec![
                    ("talks/day-1.webm", 2 * GIB),
                    ("talks/day-2.webm", 3 * GIB + 512 * MIB),
                ],
            },
        ];
        Demo {
            started: Instant::now(),
            items: Mutex::new(items),
        }
    }

    fn progress(&self, it: &Item) -> f64 {
        if it.paused || it.rate == 0 {
            return it.start;
        }
        let secs = self.started.elapsed().as_secs_f64();
        (it.start + it.rate as f64 * secs / it.size as f64).min(1.0)
    }

    fn info(&self, it: &Item) -> TorrentInfo {
        let p = self.progress(it);
        let have = (it.size as f64 * p) as u64;
        let done = p >= 1.0;
        let state = if it.paused {
            State::Paused
        } else if done {
            State::Seeding
        } else {
            State::Downloading
        };
        let down_rate = if state == State::Downloading {
            jitter(it.rate, self)
        } else {
            0
        };
        let up_rate = if it.paused {
            0
        } else {
            jitter(it.rate / 4 + 60_000, self)
        };
        let uploaded = (have as f64 * if done { 1.34 } else { 0.21 }) as u64;
        TorrentInfo {
            id: it.id.clone(),
            name: it.name.into(),
            state,
            state_detail: None,
            size: it.size,
            total_size: it.size,
            have,
            progress: p,
            downloaded: have,
            uploaded,
            down_rate,
            up_rate,
            peers: if it.paused {
                0
            } else {
                6 + (it.size % 7) as u32
            },
            seeds: if it.paused {
                0
            } else {
                2 + (it.size % 3) as u32
            },
            known_peers: 31,
            eta_secs: (state == State::Downloading && down_rate > 0)
                .then(|| (it.size - have) / down_rate.max(1)),
            ratio: uploaded as f64 / have.max(1) as f64,
            sequential: it.sequential,
            save_dir: "/home/demo/Downloads".into(),
            private: false,
            added_at: 1_765_000_000,
            completed_at: done.then_some(1_765_100_000),
            down_limit: 0,
            up_limit: 0,
            files: it.files.len(),
            verdict: done.then(|| "clean".into()),
            awaiting_files: false,
            no_peers_secs: None,
            network: Default::default(),
        }
    }
}

/// A gentle, deterministic wobble so the speed graph looks alive.
fn jitter(rate: u64, d: &Demo) -> u64 {
    let t = d.started.elapsed().as_secs();
    let f = [1.0, 1.12, 0.94, 1.05, 0.88, 1.09, 0.97][(t % 7) as usize];
    (rate as f64 * f) as u64
}

/// A stable, made-up digest for the demo.
fn fake_sha256(path: &str) -> String {
    let mut x: u64 = 0xcbf2_9ce4_8422_2325;
    (0..32)
        .map(|i| {
            for b in path.bytes().chain([i as u8]) {
                x = (x ^ b as u64).wrapping_mul(0x1000_0000_01b3);
            }
            format!("{:02x}", (x >> 24) as u8)
        })
        .collect()
}

fn b32(seed: u8) -> String {
    let alphabet = b"abcdefghijklmnopqrstuvwxyz234567";
    (0..52u32)
        .map(|i| alphabet[((i * 7 + seed as u32 * 13) % 32) as usize] as char)
        .collect()
}

#[async_trait]
impl Api for Demo {
    async fn status(&self) -> ApiResult<Status> {
        let list = self.list().await?;
        Ok(Status {
            version: env!("CARGO_PKG_VERSION").into(),
            router: RouterState::Ready,
            router_mode: "bundled".into(),
            router_error: None,
            kill_switch_engaged: false,
            tunnel_profile: "max".into(),
            hops: (3, 3),
            identity: "ephemeral".into(),
            address: Some(format!("{}…b32.i2p", &b32(9)[..10])),
            down_rate: list.iter().map(|t| t.down_rate).sum(),
            up_rate: list.iter().map(|t| t.up_rate).sum(),
            down_limit: 0,
            up_limit: 0,
            torrents: list.len(),
            active: list.iter().filter(|t| t.state != State::Paused).count(),
            peers: list.iter().map(|t| t.peers).sum(),
            latency_ms: Some(1850),
            state_encrypted: true,
            quarantine_held: 1,
            scan_engines: vec!["clamav".into()],
            tor: Some("off".into()),
            session_uptime_secs: Some(5_400 + self.started.elapsed().as_secs()),
            schedule: None,
            remote: None,
            clearnet: Default::default(),
        })
    }

    async fn list(&self) -> ApiResult<Vec<TorrentInfo>> {
        let items = self.items.lock().expect("demo state");
        Ok(items.iter().map(|it| self.info(it)).collect())
    }

    async fn detail(&self, id: &str) -> ApiResult<Detail> {
        let items = self.items.lock().expect("demo state");
        let it = items
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| ApiError::new(format!("no torrent {id}")))?;
        let info = self.info(it);
        let piece_length = 4 * MIB;
        let num_pieces = it.size.div_ceil(piece_length) as usize;
        let done = (num_pieces as f64 * info.progress) as usize;
        let mut have = vec![0u8; num_pieces.div_ceil(8)];
        // Rarest-first looks scattered; sequential fills from the start.
        for i in 0..num_pieces {
            let set = if it.sequential {
                i < done
            } else {
                (i * 7919 % num_pieces) < done
            };
            if set {
                have[i / 8] |= 0x80 >> (i % 8);
            }
        }
        let files = it
            .files
            .iter()
            .enumerate()
            .map(|(n, (path, size))| FileInfo {
                path: (*path).into(),
                size: *size,
                done: ((*size as f64) * info.progress) as u64,
                priority: if n == 0 {
                    Priority::High
                } else {
                    Priority::Normal
                },
            })
            .collect();
        let peers = (0..info.peers.min(8))
            .map(|n| PeerInfo {
                addr: b32(n as u8 + 1)[..16].into(),
                source: ["tracker", "dht", "pex"][n as usize % 3].into(),
                outgoing: n % 2 == 0,
                progress: [1.0, 0.82, 0.55, 1.0, 0.31, 0.9, 0.12, 1.0][n as usize],
                down_rate: if info.down_rate > 0 {
                    info.down_rate / (n as u64 + 2)
                } else {
                    0
                },
                up_rate: info.up_rate / (n as u64 + 3),
                downloaded: (n as u64 + 1) * 37 * MIB,
                uploaded: (n as u64 + 1) * 9 * MIB,
                rtt_ms: 1400 + n as u64 * 230,
                queue: 24 + n * 4,
                flags: ["DUI", "DcI", "UI", "DI"][n as usize % 4].into(),
            })
            .collect();
        Ok(Detail {
            files,
            peers,
            trackers: vec![
                TrackerInfo {
                    url: "http://tracker.example.i2p/announce".into(),
                    status: "ok".into(),
                    seeders: Some(info.seeds),
                    leechers: Some(9),
                    peers: 14,
                    next_announce_secs: Some(1500),
                },
                TrackerInfo {
                    url: "udp://opentracker.example.i2p:6969/a".into(),
                    status: "ok".into(),
                    seeders: Some(info.seeds + 1),
                    leechers: Some(7),
                    peers: 11,
                    next_announce_secs: Some(1320),
                },
            ],
            piece_length,
            num_pieces: num_pieces as u32,
            have,
            availability: (0..num_pieces).map(|i| 1 + (i % 5) as u16).collect(),
            comment: Some("Sample content for the Torrente demo.".into()),
            magnet: format!("magnet:?xt=urn:btih:{}", it.id),
            hash_fails: 0,
            wasted: 0,
            info,
        })
    }

    async fn add(&self, _: AddRequest) -> ApiResult<String> {
        Ok(hex_id(9))
    }
    async fn pause(&self, id: &str) -> ApiResult<()> {
        self.set_paused(id, true);
        Ok(())
    }
    async fn resume(&self, id: &str) -> ApiResult<()> {
        self.set_paused(id, false);
        Ok(())
    }
    async fn remove(&self, id: &str, _: bool) -> ApiResult<()> {
        self.items
            .lock()
            .expect("demo state")
            .retain(|i| i.id != id);
        Ok(())
    }
    async fn recheck(&self, _: &str) -> ApiResult<()> {
        Ok(())
    }
    async fn announce(&self, _: &str) -> ApiResult<()> {
        Ok(())
    }
    async fn set_file_priority(&self, _: &str, _: usize, _: Priority) -> ApiResult<()> {
        Ok(())
    }
    async fn set_sequential(&self, id: &str, on: bool) -> ApiResult<()> {
        for it in self.items.lock().expect("demo state").iter_mut() {
            if it.id == id {
                it.sequential = on;
            }
        }
        Ok(())
    }
    async fn set_global_limits(&self, _: u64, _: u64) -> ApiResult<()> {
        Ok(())
    }
    async fn set_torrent_limits(&self, _: &str, _: u64, _: u64) -> ApiResult<()> {
        Ok(())
    }
    async fn move_in_queue(&self, _: &str, _: bool) -> ApiResult<()> {
        Ok(())
    }
    async fn shutdown(&self) -> ApiResult<()> {
        Ok(())
    }
    async fn search(&self, query: &str) -> ApiResult<SearchOutcome> {
        let q = if query.trim().is_empty() {
            "sample"
        } else {
            query.trim()
        };
        let r = |n: u32, cat: &str, size: u64| SearchResult {
            source: "Postman".into(),
            title: format!("{q} — open release {n}"),
            category: Some(cat.into()),
            size: Some(size),
            link: format!("http://tracker.example.i2p/d?id={n}"),
            page: None,
            published: Some(1_760_000_000 + n as i64 * 86_400),
        };
        Ok(SearchOutcome {
            results: vec![
                r(1, "Software", 900 * MIB),
                r(2, "Audio", 300 * MIB),
                r(3, "Documents", 40 * MIB),
            ],
            errors: Vec::new(),
        })
    }
    async fn rss(&self) -> ApiResult<Vec<FeedStatus>> {
        let item = |t: &str, downloaded: bool| FeedEntry {
            item: FeedItem {
                id: t.into(),
                title: t.into(),
                category: None,
                torrent: Some("http://feeds.example.i2p/x.torrent".into()),
                page: None,
                size: Some(GIB),
                published: None,
            },
            downloaded,
        };
        Ok(vec![FeedStatus {
            feed: RssFeed {
                url: "http://feeds.example.i2p/rss".into(),
                enabled: true,
                interval_minutes: 30,
                rules: vec![RssRule {
                    include: "podcast".into(),
                    ..RssRule::default()
                }],
            },
            checked_secs_ago: Some(120),
            next_check_secs: Some(1500),
            error: None,
            items: vec![
                item("Open science podcast — episode 42", true),
                item("Open science podcast — episode 43", false),
            ],
        }])
    }
    async fn schedule(&self) -> ApiResult<ScheduleStatus> {
        Ok(ScheduleStatus {
            config: Scheduler {
                enabled: true,
                rules: vec![
                    ScheduleRule {
                        days: vec![1, 2, 3, 4, 5],
                        start: "08:00".into(),
                        end: "18:00".into(),
                        action: ScheduleAction::Limit,
                        download_kbps: 400,
                        upload_kbps: 100,
                    },
                    ScheduleRule {
                        days: vec![],
                        start: "01:00".into(),
                        end: "07:00".into(),
                        action: ScheduleAction::Pause,
                        download_kbps: 0,
                        upload_kbps: 0,
                    },
                ],
            },
            active: None,
        })
    }
    async fn quarantine(&self) -> ApiResult<Vec<QuarantineItem>> {
        let file = |path: &str, size: u64, verdict: &str, detail: Option<&str>| ScannedFile {
            path: path.into(),
            size,
            verdict: verdict.into(),
            detail: detail.map(Into::into),
            sha256: fake_sha256(path),
            findings: Vec::new(),
            // The file-type check flags disguised executables; ClamAV had nothing to say.
            engines: vec![("clamav".into(), "clean".into(), None)],
        };
        Ok(vec![
            QuarantineItem {
                id: hex_id(7),
                name: "Sample media bundle".into(),
                status: "held".into(),
                destination: "/home/demo/Downloads".into(),
                note: None,
                files: vec![
                    file("bundle/video.mkv", 1_400 * MIB, "clean", None),
                    file("bundle/cover.jpg", 300_000, "clean", None),
                    file(
                        "bundle/video.mkv.exe",
                        2 * MIB,
                        "suspicious",
                        Some("executable disguised as a video (double extension)"),
                    ),
                ],
            },
            QuarantineItem {
                id: hex_id(3),
                name: "Creative Commons nature footage (4K)".into(),
                status: "released".into(),
                destination: "/home/demo/Downloads".into(),
                note: None,
                files: vec![
                    file("footage/forest.mkv", 4 * GIB, "clean", None),
                    file("footage/coast.mkv", 4 * GIB, "clean", None),
                ],
            },
        ])
    }
}

impl Demo {
    fn set_paused(&self, id: &str, paused: bool) {
        for it in self.items.lock().expect("demo state").iter_mut() {
            if it.id == id || id == "all" {
                it.paused = paused;
                if !paused && it.rate == 0 && it.start < 1.0 {
                    it.rate = 300_000;
                }
            }
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mut cfg = Config::default();
    if args.iter().any(|a| a == "es") {
        cfg.general.language = Language::Es;
    } else {
        cfg.general.language = Language::En;
    }
    let mut opts = TuiOptions::from_config(&cfg, false);
    // --screen N: start on screen N (1-6, as the F keys).
    if let Some(n) = args
        .iter()
        .position(|a| a == "--screen")
        .and_then(|i| args.get(i + 1))
        .and_then(|n| n.parse::<usize>().ok())
    {
        opts.start_screen = Screen::ALL[n.clamp(1, Screen::ALL.len()) - 1];
    }
    if args.iter().any(|a| a == "--wizard") {
        let probe: wizard::Probe = Arc::new(|| {
            Box::pin(async {
                RouterProbe {
                    bundled: Ok("/home/demo/.local/bin/i2pd".into()),
                    existing: false,
                }
            })
        });
        cfg.general.language = Language::Auto;
        match wizard::run(cfg, &opts, probe).await? {
            Some(c) => opts.language = c.general.language,
            None => return Ok(()),
        }
    }
    torrente_tui::run(Arc::new(Demo::new()), opts).await
}
