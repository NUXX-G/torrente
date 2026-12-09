//! The interface renders at any size and in both languages without panicking.

use std::sync::Arc;

use async_trait::async_trait;
use torrente_core::api::*;
use torrente_core::config::{Config, Language};
use torrente_tui::app::{Modal, Screen, Tab};
use torrente_tui::{new_app, snapshot, TuiOptions};

/// `hybrid`: one torrent alone on I2P for two minutes and one waiting for the choice
/// of its files; the calls received are recorded.
#[derive(Default)]
struct Fake {
    hybrid: bool,
    calls: std::sync::Mutex<Vec<String>>,
}

fn info() -> TorrentInfo {
    TorrentInfo {
        id: "ab".repeat(20),
        name: "Sample open-source distribution image with a rather long name".into(),
        state: State::Downloading,
        state_detail: None,
        size: 3 << 30,
        total_size: 3 << 30,
        have: 1 << 30,
        progress: 0.33,
        downloaded: 1 << 30,
        uploaded: 200 << 20,
        down_rate: 350_000,
        up_rate: 40_000,
        peers: 7,
        seeds: 3,
        known_peers: 25,
        eta_secs: Some(5400),
        ratio: 0.19,
        sequential: false,
        save_dir: "/downloads".into(),
        private: false,
        added_at: 1_765_000_000,
        completed_at: None,
        down_limit: 0,
        up_limit: 0,
        files: 2,
        verdict: None,
        awaiting_files: false,
        no_peers_secs: None,
        network: Default::default(),
    }
}

#[async_trait]
impl Api for Fake {
    async fn status(&self) -> ApiResult<Status> {
        Ok(Status {
            version: "0.1.0".into(),
            router: RouterState::Down,
            router_mode: "bundled".into(),
            router_error: Some("Cannot connect to the I2P SAM bridge.\n- line two".into()),
            kill_switch_engaged: true,
            tunnel_profile: "max".into(),
            hops: (3, 3),
            identity: "ephemeral".into(),
            address: None,
            down_rate: 350_000,
            up_rate: 40_000,
            down_limit: 0,
            up_limit: 100_000,
            torrents: 1,
            active: 1,
            peers: 7,
            latency_ms: Some(2400),
            state_encrypted: false,
            quarantine_held: 1,
            scan_engines: vec!["clamav".into()],
            tor: Some("off".into()),
            session_uptime_secs: None,
            schedule: None,
            remote: None,
            clearnet: ClearnetStatus {
                route: "direct".into(),
                offer_after_secs: 60,
                ..Default::default()
            },
        })
    }
    async fn list(&self) -> ApiResult<Vec<TorrentInfo>> {
        let mut v = vec![
            info(),
            TorrentInfo {
                state: State::Seeding,
                progress: 1.0,
                ..info()
            },
        ];
        if self.hybrid {
            v.push(TorrentInfo {
                id: "cd".repeat(20),
                name: "Lonely torrent".into(),
                peers: 0,
                known_peers: 0,
                no_peers_secs: Some(120),
                ..info()
            });
            v.push(TorrentInfo {
                id: "ef".repeat(20),
                name: "Waiting torrent".into(),
                state: State::Paused,
                awaiting_files: true,
                ..info()
            });
        } else {
            for t in &mut v {
                t.no_peers_secs = None;
            }
        }
        Ok(v)
    }
    async fn set_network(&self, id: &str, net: Net) -> ApiResult<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("net {id} {}", net.as_str()));
        Ok(())
    }
    async fn choose_files(&self, id: &str, wanted: Vec<bool>) -> ApiResult<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("files {id} {wanted:?}"));
        Ok(())
    }
    async fn detail(&self, _: &str) -> ApiResult<Detail> {
        Ok(Detail {
            info: info(),
            files: vec![
                FileInfo {
                    path: "dir/a.iso".into(),
                    size: 2 << 30,
                    done: 1 << 30,
                    priority: Priority::High,
                },
                FileInfo {
                    path: "dir/readme.txt".into(),
                    size: 1000,
                    done: 0,
                    priority: Priority::Skip,
                },
            ],
            peers: vec![PeerInfo {
                addr: "abcdefghijklmnop".into(),
                source: "tracker".into(),
                outgoing: true,
                progress: 0.5,
                down_rate: 100_000,
                up_rate: 0,
                downloaded: 1,
                uploaded: 0,
                rtt_ms: 2300,
                queue: 40,
                flags: "DcI".into(),
            }],
            trackers: vec![TrackerInfo {
                url: "http://opentracker.dg2.i2p/a".into(),
                status: "ok".into(),
                seeders: Some(3),
                leechers: Some(9),
                peers: 12,
                next_announce_secs: Some(1500),
            }],
            piece_length: 1 << 20,
            num_pieces: 3072,
            have: vec![0b1010_1111; 384],
            availability: vec![1; 3072],
            comment: Some("comment".into()),
            magnet: "magnet:?xt=urn:btih:abab".into(),
            hash_fails: 1,
            wasted: 16384,
        })
    }
    async fn add(&self, _: AddRequest) -> ApiResult<String> {
        Ok("id".into())
    }
    async fn pause(&self, _: &str) -> ApiResult<()> {
        Ok(())
    }
    async fn resume(&self, _: &str) -> ApiResult<()> {
        Ok(())
    }
    async fn remove(&self, _: &str, _: bool) -> ApiResult<()> {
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
    async fn set_sequential(&self, _: &str, _: bool) -> ApiResult<()> {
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
        Ok(SearchOutcome {
            results: vec![SearchResult {
                source: "Postman".into(),
                title: format!("Sample {query} release"),
                category: Some("Software".into()),
                size: Some(700 << 20),
                link: "http://tracker.example.i2p/d?id=1".into(),
                page: None,
                published: Some(1_800_000_000),
            }],
            errors: vec![("Other".into(), "unreachable".into())],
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
                size: Some(1 << 30),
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
                    include: "sample".into(),
                    ..RssRule::default()
                }],
            },
            checked_secs_ago: Some(120),
            next_check_secs: Some(1500),
            error: None,
            items: vec![item("Sample episode 2", true), item("Other thing", false)],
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
                        download_kbps: 200,
                        upload_kbps: 50,
                    },
                    ScheduleRule {
                        days: vec![],
                        start: "02:00".into(),
                        end: "06:00".into(),
                        action: ScheduleAction::Pause,
                        download_kbps: 0,
                        upload_kbps: 0,
                    },
                ],
            },
            active: Some(0),
        })
    }
    async fn quarantine(&self) -> ApiResult<Vec<QuarantineItem>> {
        let file = |path: &str, verdict: &str, detail: Option<&str>| ScannedFile {
            path: path.into(),
            size: 123_456,
            verdict: verdict.into(),
            detail: detail.map(Into::into),
            sha256: "e3".repeat(32),
            findings: Vec::new(),
            engines: vec![("clamav".into(), verdict.into(), detail.map(Into::into))],
        };
        Ok(vec![
            QuarantineItem {
                id: "cd".repeat(20),
                name: "Sample media collection".into(),
                status: "held".into(),
                destination: "/home/user/Downloads".into(),
                note: None,
                files: vec![
                    file("set/video.mkv", "clean", None),
                    file(
                        "set/player.exe",
                        "malicious",
                        Some("clamav: Win.Test.Sample"),
                    ),
                ],
            },
            QuarantineItem {
                id: "ef".repeat(20),
                name: "Another download".into(),
                status: "downloading".into(),
                destination: "/home/user/Downloads".into(),
                note: None,
                files: Vec::new(),
            },
        ])
    }
}

#[tokio::test]
async fn renders_everything_at_many_sizes() {
    for lang in [Language::En, Language::Es] {
        for ascii in [false, true] {
            let mut opts = TuiOptions::from_config(&Config::default(), true);
            opts.language = lang;
            opts.ascii = ascii;
            opts.vim = true;
            let mut app = new_app(Arc::new(Fake::default()), &opts);
            for screen in [Screen::Quarantine, Screen::Rss, Screen::Scheduler] {
                app.screen = screen;
                app.refresh().await;
            }
            app.search.input = "a very long query ".repeat(10);
            app.search.results = std::iter::repeat_n(
                Fake::default().search("x").await.unwrap().results[0].clone(),
                50,
            )
            .collect();
            app.search.done = true;
            for screen in Screen::ALL {
                app.screen = screen;
                for tab in Tab::ALL {
                    app.tab = tab;
                    for modal in [
                        Modal::None,
                        Modal::Help,
                        Modal::Quit,
                        Modal::Add {
                            input: "magnet:?xt=".into(),
                            error: Some("bad".into()),
                        },
                        Modal::Remove {
                            id: "x".into(),
                            name: "y".into(),
                        },
                        Modal::Profile { sel: 2 },
                        Modal::Profile { sel: 3 },
                        Modal::Regenerate,
                        Modal::QRelease {
                            id: "x".into(),
                            name: "y".into(),
                        },
                        Modal::QDelete {
                            id: "x".into(),
                            name: "y".into(),
                        },
                        Modal::RssAdd {
                            url: "http://x.i2p/rss".into(),
                            include: "words".into(),
                            field: 1,
                            error: Some("bad".into()),
                        },
                        Modal::Network {
                            id: "x".into(),
                            name: "y".into(),
                            to: Net::Clear,
                            offer: true,
                        },
                        Modal::Network {
                            id: "x".into(),
                            name: "y".into(),
                            to: Net::I2p,
                            offer: false,
                        },
                        Modal::Files {
                            id: "x".into(),
                            name: "y".into(),
                            files: (0..40)
                                .map(|i| (format!("dir/file {i}.bin"), 1 << 20))
                                .collect(),
                            wanted: vec![true; 40],
                            sel: 39,
                        },
                        Modal::Proxy {
                            input: "127.0.0.1:9050".into(),
                            error: Some("bad".into()),
                        },
                        Modal::RssRemove {
                            url: "http://x.i2p/rss".into(),
                        },
                    ] {
                        app.modal = modal;
                        for (w, h) in [(1, 1), (10, 4), (40, 12), (80, 24), (120, 34), (250, 70)] {
                            let buf = snapshot::render(&mut app, w, h);
                            assert_eq!(buf.area.width, w);
                        }
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn shows_kill_switch_help_and_rows() {
    let mut opts = TuiOptions::from_config(&Config::default(), true);
    opts.language = Language::En;
    let mut app = new_app(Arc::new(Fake::default()), &opts);
    app.refresh().await;
    let text = snapshot::to_text(&snapshot::render(&mut app, 140, 40));
    assert!(text.contains("BLOCKING"), "{text}");
    assert!(text.contains("Cannot connect to the I2P SAM bridge"));
    assert!(text.contains("Sample open-source"));
    assert!(text.contains("Max anonymity (3 hops)"));
    let svg = snapshot::to_svg(&snapshot::render(&mut app, 100, 30), "t");
    assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
}

#[tokio::test]
async fn settings_and_profile_chooser() {
    let mut opts = TuiOptions::from_config(&Config::default(), true);
    opts.language = Language::Es;
    let mut app = new_app(Arc::new(Fake::default()), &opts);
    app.refresh().await;
    app.screen = Screen::Settings;
    let text = snapshot::to_text(&snapshot::render(&mut app, 110, 34));
    println!("{text}");
    assert!(text.contains("Perfil de túnel"), "{text}");
    assert!(text.contains("Identidad I2P"));
    assert!(text.contains("Cifrado del estado"));
    assert!(text.contains("Qué afecta a la velocidad"));
    assert!(text.contains("Red normal"), "{text}");
    assert!(text.contains("cerrada (ningún torrent la usa)"), "{text}");
    app.modal = Modal::Profile { sel: 2 };
    let text = snapshot::to_text(&snapshot::render(&mut app, 110, 34));
    println!("{text}");
    assert!(text.contains("Rápido"));
    assert!(text.contains("Aviso"), "the Fast profile shows a warning");
}

#[tokio::test]
async fn quarantine_screen_shows_verdicts() {
    let mut opts = TuiOptions::from_config(&Config::default(), true);
    opts.language = Language::En;
    let mut app = new_app(Arc::new(Fake::default()), &opts);
    app.screen = Screen::Quarantine;
    app.refresh().await;
    let text = snapshot::to_text(&snapshot::render(&mut app, 130, 34));
    println!("{text}");
    assert!(text.contains("Sample media collection"), "{text}");
    assert!(text.contains("[held]"));
    assert!(text.contains("MALICIOUS"));
    assert!(text.contains("Win.Test.Sample"));
    assert!(text.contains("in quarantine (F4)"), "status bar alert");
    assert!(text.contains("r release"));
    app.modal = Modal::QRelease {
        id: "cd".repeat(20),
        name: "Sample media collection".into(),
    };
    let text = snapshot::to_text(&snapshot::render(&mut app, 130, 34));
    assert!(text.contains("Release from quarantine"), "{text}");
    assert!(text.contains("yes, I understand"));
}

fn key(c: crossterm::event::KeyCode) -> crossterm::event::Event {
    crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
        c,
        crossterm::event::KeyModifiers::NONE,
    ))
}

#[tokio::test]
async fn search_rss_and_schedule_screens() {
    use crossterm::event::KeyCode;
    let mut opts = TuiOptions::from_config(&Config::default(), true);
    opts.language = Language::En;
    let mut app = new_app(Arc::new(Fake::default()), &opts);
    app.refresh().await;

    // F2 opens the search with the cursor in the box; typing goes there, not to shortcuts.
    app.handle(key(KeyCode::F(2))).await;
    assert_eq!(app.screen, Screen::Search);
    for c in "debian q".chars() {
        app.handle(key(KeyCode::Char(c))).await;
    }
    assert_eq!(app.search.input, "debian q");
    app.handle(key(KeyCode::Enter)).await;
    for _ in 0..50 {
        app.refresh().await;
        if app.search.done {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let text = snapshot::to_text(&snapshot::render(&mut app, 120, 30));
    println!("{text}");
    assert!(text.contains("Sample debian q release"), "{text}");
    assert!(text.contains("Other: unreachable"));

    app.handle(key(KeyCode::F(3))).await;
    app.refresh().await;
    let text = snapshot::to_text(&snapshot::render(&mut app, 120, 30));
    println!("{text}");
    assert!(text.contains("http://feeds.example.i2p/rss"), "{text}");
    assert!(text.contains("Sample episode 2"));
    assert!(text.contains("“sample”"));

    app.handle(key(KeyCode::F(5))).await;
    app.refresh().await;
    let text = snapshot::to_text(&snapshot::render(&mut app, 120, 30));
    println!("{text}");
    assert!(text.contains("08:00–18:00"), "{text}");
    assert!(text.contains("Mon,Tue,Wed,Thu,Fri"));
    assert!(text.contains("← now"));
    assert!(text.contains("pause everything"));
}

#[tokio::test]
async fn alt_digits_switch_screens_like_f_keys() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let opts = TuiOptions::from_config(&Config::default(), true);
    let mut app = new_app(Arc::new(Fake::default()), &opts);
    let alt = |c| Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT));
    app.handle(alt('4')).await;
    assert_eq!(app.screen, Screen::Quarantine);
    app.handle(alt('6')).await;
    assert_eq!(app.screen, Screen::Settings);
    app.handle(alt('1')).await;
    assert_eq!(app.screen, Screen::Torrents);
    // Without Alt a digit still selects a detail tab.
    app.handle(key(KeyCode::Char('2'))).await;
    assert_eq!(app.screen, Screen::Torrents);
    assert_eq!(app.tab, Tab::ALL[1]);
}

#[tokio::test]
async fn offers_the_normal_network_and_asks_for_files() {
    use crossterm::event::KeyCode;
    let fake = Arc::new(Fake {
        hybrid: true,
        ..Fake::default()
    });
    let mut opts = TuiOptions::from_config(&Config::default(), true);
    opts.language = Language::Es;
    let mut app = new_app(fake.clone(), &opts);
    app.refresh().await;
    // First the files of the waiting torrent.
    assert!(matches!(app.modal, Modal::Files { .. }), "{:?}", app.modal);
    let text = snapshot::to_text(&snapshot::render(&mut app, 120, 34));
    assert!(text.contains("Elige los archivos"), "{text}");
    assert!(text.contains("2 de 2 archivos"), "{text}");
    app.handle(key(KeyCode::Char(' '))).await;
    let text = snapshot::to_text(&snapshot::render(&mut app, 120, 34));
    assert!(text.contains("1 de 2 archivos"), "{text}");
    app.handle(key(KeyCode::Enter)).await;
    assert_eq!(
        fake.calls.lock().unwrap().last().unwrap(),
        &format!("files {} [false, true]", "ef".repeat(20))
    );
    // Then, once, the normal network for the lonely torrent.
    app.refresh().await;
    assert!(
        matches!(
            &app.modal,
            Modal::Network {
                offer: true,
                to: Net::Clear,
                ..
            }
        ),
        "{:?}",
        app.modal
    );
    let text = snapshot::to_text(&snapshot::render(&mut app, 120, 40));
    assert!(text.contains("Nadie en I2P"), "{text}");
    assert!(text.contains("verán tu IP real"), "{text}");
    app.handle(key(KeyCode::Char('n'))).await;
    assert_eq!(app.modal, Modal::None);
    app.refresh().await;
    assert_eq!(app.modal, Modal::None, "the offer comes only once");
    assert!(fake
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|c| !c.starts_with("net")));
    // The n key moves it by hand.
    let i = app
        .torrents
        .iter()
        .position(|t| t.name == "Lonely torrent")
        .unwrap();
    for _ in 0..i {
        app.handle(key(KeyCode::Down)).await;
    }
    app.handle(key(KeyCode::Char('n'))).await;
    app.handle(key(KeyCode::Char('s'))).await;
    assert_eq!(
        fake.calls.lock().unwrap().last().unwrap(),
        &format!("net {} clear", "cd".repeat(20))
    );
}

#[tokio::test]
async fn pasting_a_magnet_adds_it() {
    let mut opts = TuiOptions::from_config(&Config::default(), true);
    opts.language = Language::En;
    let mut app = new_app(Arc::new(Fake::default()), &opts);
    app.refresh().await;
    app.handle(crossterm::event::Event::Paste(
        " magnet:?xt=urn:btih:abab ".into(),
    ))
    .await;
    assert_eq!(app.modal, Modal::None);
    assert!(app.visible_message().unwrap().0.contains("id"));
    // Random text is ignored.
    app.handle(crossterm::event::Event::Paste("hello".into()))
        .await;
    assert_eq!(app.modal, Modal::None);
}
