//! RSS auto-download, search and the scheduler through the service, with a fake `.i2p` site.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};
use torrente_bt::transport::BoxStream;
use torrente_core::api::{Api, RssFeed, RssRule, ScheduleAction, ScheduleRule, Scheduler, State};
use torrente_core::config::{Config, SearchSourceConfig};
use torrente_core::paths::Paths;
use torrente_core::service::{stopped, Service, ServiceOptions, WebOverride};
use torrente_core::web::HostConnector;
use torrente_sam::SamConfig;

/// Serves `path -> body` for every `.i2p` host and counts the requests.
#[derive(Default)]
struct Site {
    pages: Mutex<HashMap<String, Vec<u8>>>,
    hits: Mutex<Vec<String>>,
}

#[async_trait]
impl HostConnector for Site {
    async fn connect_host(&self, host: &str) -> io::Result<BoxStream> {
        let (client, mut server) = duplex(1 << 20);
        let pages = self.pages.lock().unwrap().clone();
        self.hits.lock().unwrap().push(host.to_owned());
        let host = host.to_owned();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 8192];
            let n = server.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let resp = match pages.get(&format!("{host}{path}")) {
                Some(b) => {
                    let mut r = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", b.len())
                        .into_bytes();
                    r.extend_from_slice(b);
                    r
                }
                None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
            };
            let _ = server.write_all(&resp).await;
        });
        Ok(Box::new(client))
    }
}

fn feed(items: &[(&str, &str)]) -> Vec<u8> {
    let mut s =
        String::from(r#"<?xml version="1.0"?><rss version="2.0"><channel><title>t</title>"#);
    for (title, link) in items {
        s += &format!(
            r#"<item><title>{title}</title><guid>{title}</guid><enclosure url="{link}" type="application/x-bittorrent"/></item>"#
        );
    }
    s += "</channel></rss>";
    s.into_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn rss_search_and_schedule() {
    let d = tempfile::tempdir().unwrap();
    let share = d.path().join("share");
    std::fs::create_dir_all(&share).unwrap();
    std::fs::write(share.join("wanted.bin"), vec![7u8; 50_000]).unwrap();
    let torrent = torrente_bt::create::create_torrent(&share, &Default::default()).unwrap();

    let site = Arc::new(Site::default());
    site.pages.lock().unwrap().insert(
        "feeds.i2p/rss".into(),
        feed(&[("Old wanted thing", "http://feeds.i2p/old.torrent")]),
    );
    site.pages
        .lock()
        .unwrap()
        .insert("feeds.i2p/new.torrent".into(), torrent);

    let mut cfg = Config::default();
    cfg.search.sources = vec![SearchSourceConfig {
        name: "Feeds".into(),
        kind: "rss".into(),
        url: "http://feeds.i2p/rss".into(),
        enabled: true,
    }];
    let svc = Service::start(
        Paths::under(d.path()),
        cfg,
        ServiceOptions {
            // Nothing listens there: BitTorrent stays behind the kill switch.
            sam_override: Some(SamConfig {
                tcp_port: 1,
                ..SamConfig::default()
            }),
            web: Some(WebOverride(site.clone())),
            ..ServiceOptions::default()
        },
    )
    .await
    .unwrap();

    // Internet feeds are refused.
    assert!(svc
        .rss_set_feed(RssFeed {
            url: "https://example.com/rss".into(),
            ..RssFeed::default()
        })
        .await
        .is_err());

    // First check: the backlog is learnt, nothing is downloaded.
    svc.rss_set_feed(RssFeed {
        url: "http://feeds.i2p/rss".into(),
        interval_minutes: 60,
        rules: vec![RssRule {
            name: "wanted".into(),
            include: "wanted".into(),
            exclude: "sample".into(),
            ..RssRule::default()
        }],
        ..RssFeed::default()
    })
    .await
    .unwrap();
    let status = |svc: Arc<Service>| async move { svc.rss().await.unwrap() };
    for _ in 0..200 {
        if status(svc.clone()).await[0].checked_secs_ago.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let st = status(svc.clone()).await;
    assert_eq!(st[0].error, None);
    assert_eq!(st[0].items.len(), 1);
    assert!(
        svc.list().await.unwrap().is_empty(),
        "backlog not downloaded"
    );

    // New items: the matching one is fetched over "I2P" and added; the excluded one is not.
    site.pages.lock().unwrap().insert(
        "feeds.i2p/rss".into(),
        feed(&[
            ("New wanted thing", "http://feeds.i2p/new.torrent"),
            ("New wanted sample", "http://feeds.i2p/sample.torrent"),
            ("Old wanted thing", "http://feeds.i2p/old.torrent"),
        ]),
    );
    svc.rss_check(None).await.unwrap();
    let s2 = svc.clone();
    for _ in 0..200 {
        if !s2.list().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let list = svc.list().await.unwrap();
    assert_eq!(list.len(), 1);
    let st = status(svc.clone()).await;
    let got: Vec<(&str, bool)> = st[0]
        .items
        .iter()
        .map(|e| (e.item.title.as_str(), e.downloaded))
        .collect();
    assert!(got.contains(&("New wanted thing", true)));
    assert!(got.contains(&("New wanted sample", false)));
    let hits = site.hits.lock().unwrap().clone();
    assert!(hits.iter().all(|h| h.ends_with(".i2p")), "{hits:?}");

    // Search filters the feed locally.
    let out = svc.search("wanted THING").await.unwrap();
    let titles: Vec<&str> = out.results.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(svc.search("   ").await.is_err());

    // A whole-day pause rule pauses the torrent; disabling the schedule resumes it.
    let rule = ScheduleRule {
        days: vec![],
        start: "00:00".into(),
        end: "00:00".into(),
        action: ScheduleAction::Pause,
        download_kbps: 0,
        upload_kbps: 0,
    };
    assert!(svc
        .set_schedule(Scheduler {
            enabled: true,
            rules: vec![ScheduleRule {
                start: "25:00".into(),
                ..rule.clone()
            }],
        })
        .await
        .is_err());
    svc.set_schedule(Scheduler {
        enabled: true,
        rules: vec![rule.clone()],
    })
    .await
    .unwrap();
    assert_eq!(
        svc.status().await.unwrap().schedule.as_deref(),
        Some("paused")
    );
    assert_eq!(svc.schedule().await.unwrap().active, Some(0));
    let state = |svc: Arc<Service>| async move { svc.list().await.unwrap()[0].state };
    for _ in 0..100 {
        if state(svc.clone()).await == State::Paused {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state(svc.clone()).await, State::Paused);
    svc.set_schedule(Scheduler {
        enabled: false,
        rules: vec![rule],
    })
    .await
    .unwrap();
    for _ in 0..100 {
        if state(svc.clone()).await != State::Paused {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_ne!(state(svc.clone()).await, State::Paused);
    assert_eq!(svc.status().await.unwrap().schedule, None);

    // Removing the feed forgets it.
    svc.rss_remove_feed("http://feeds.i2p/rss").await.unwrap();
    assert!(svc.rss().await.unwrap().is_empty());

    svc.shutdown().await.unwrap();
    stopped(&svc).await;
}
