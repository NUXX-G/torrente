//! End-to-end tests of the engine on an in-memory I2P-like network.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sha1::{Digest, Sha1};
use tokio::io::BufReader;
use torrente_bt::bencode::Value;
use torrente_bt::transport::memory::{MemoryNetwork, MemoryTransport};
use torrente_bt::transport::Transport;
use torrente_bt::{
    AddOptions, Engine, EngineEvent, EngineSettings, FilePriority, Metainfo, PeerSource, Source,
    TorrentState,
};

fn make_torrent(files: &[(&str, Vec<u8>)], piece_len: usize, tracker: Option<&str>) -> Vec<u8> {
    let all: Vec<u8> = files.iter().flat_map(|(_, d)| d.clone()).collect();
    let pieces: Vec<u8> = all
        .chunks(piece_len)
        .flat_map(|c| Sha1::digest(c).to_vec())
        .collect();
    let info = Value::dict([
        ("name", Value::bytes("set")),
        ("piece length", Value::Int(piece_len as i64)),
        ("pieces", Value::Bytes(pieces)),
        (
            "files",
            Value::List(
                files
                    .iter()
                    .map(|(n, d)| {
                        Value::dict([
                            ("length", Value::Int(d.len() as i64)),
                            ("path", Value::List(vec![Value::bytes(*n)])),
                        ])
                    })
                    .collect(),
            ),
        ),
    ]);
    let mut root = vec![("info", info)];
    if let Some(t) = tracker {
        root.push(("announce", Value::bytes(t)));
    }
    Value::dict(root).encode()
}

fn data(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

fn write_files(dir: &Path, files: &[(&str, Vec<u8>)]) {
    std::fs::create_dir_all(dir.join("set")).unwrap();
    for (n, d) in files {
        std::fs::write(dir.join("set").join(n), d).unwrap();
    }
}

async fn wait_for(
    engine: &Engine,
    pred: impl Fn(&torrente_bt::TorrentSnapshot) -> bool,
    secs: u64,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if engine.list().iter().any(&pred) {
            return;
        }
        if tokio::time::Instant::now() > deadline {
            panic!(
                "timeout; state: {:?}",
                engine
                    .list()
                    .iter()
                    .map(|s| (&s.state, s.progress, s.peers, s.known_peers))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn settings() -> EngineSettings {
    EngineSettings {
        preallocate: true,
        ..EngineSettings::default()
    }
}

/// A minimal HTTP tracker living on the memory network.
fn spawn_tracker(node: Arc<MemoryTransport>, peers: Vec<[u8; 32]>) {
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = node.accept().await else {
                break;
            };
            let peers = peers.clone();
            tokio::spawn(async move {
                let mut r = BufReader::new(stream);
                let req = torrente_http::read_request(&mut r, torrente_http::Limits::default())
                    .await
                    .unwrap();
                assert!(req.path.contains("compact=1"));
                assert!(req.path.contains("&ip="));
                assert!(req.path.contains("port=6881"));
                let body = Value::dict([
                    ("interval", Value::Int(1800)),
                    ("peers", Value::Bytes(peers.concat())),
                ])
                .encode();
                torrente_http::write_response(r.get_mut(), 200, &[], &body)
                    .await
                    .unwrap();
            });
        }
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_from_seeder_via_tracker() {
    let net = MemoryNetwork::new();
    let seed_t = net.node(1);
    let leech_t = net.node(2);
    let tracker = net.node(3);
    net.register_host("tracker.test.i2p", &tracker);
    spawn_tracker(tracker.clone(), vec![seed_t.local().hash()]);

    let files = vec![("a.bin", data(300_000, 1)), ("b.bin", data(123_457, 2))];
    let torrent = make_torrent(&files, 32 * 1024, Some("http://tracker.test.i2p/announce"));
    let meta = Arc::new(Metainfo::from_bytes(&torrent).unwrap());

    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    let seeder = Engine::new(seed_t.clone(), settings());
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;

    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(leech_t.clone(), settings());
    let mut events = leecher.subscribe();
    leecher
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(leech_dir.path().into()),
        )
        .unwrap();
    wait_for(&leecher, |s| s.state == TorrentState::Seeding, 60).await;

    for (n, d) in &files {
        assert_eq!(
            &std::fs::read(leech_dir.path().join("set").join(n)).unwrap(),
            d
        );
    }
    let mut completed_files = 0;
    let mut completed = false;
    while let Ok(ev) = events.try_recv() {
        match ev {
            EngineEvent::FileCompleted { .. } => completed_files += 1,
            EngineEvent::TorrentCompleted { .. } => completed = true,
            _ => {}
        }
    }
    assert_eq!(completed_files, 2);
    assert!(completed);
    let d = leecher.detail(meta.info_hash).await.unwrap();
    assert!(
        d.trackers[0].status.starts_with("ok"),
        "{:?}",
        d.trackers[0].status
    );
    // The seeder uploaded what the leecher downloaded.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let up = seeder.list()[0].uploaded;
    assert!(up >= meta.total_length, "uploaded {up}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn skipped_files_and_sequential() {
    let net = MemoryNetwork::new();
    let seed_t = net.node(10);
    let leech_t = net.node(11);
    let files = vec![
        ("one.bin", data(200_000, 3)),
        ("two.bin", data(200_000, 4)),
        ("three.bin", data(200_000, 5)),
    ];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 64 * 1024, None)).unwrap());
    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    let seeder = Engine::new(seed_t.clone(), settings());
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;

    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(leech_t.clone(), settings());
    let mut opts = AddOptions::new(leech_dir.path().into());
    opts.sequential = true;
    opts.file_priorities = Some(vec![
        FilePriority::Normal,
        FilePriority::Skip,
        FilePriority::High,
    ]);
    let id = leecher.add(Source::Metainfo(meta.clone()), opts).unwrap();
    leecher
        .add_peers(id, vec![seed_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    wait_for(&leecher, |s| s.state == TorrentState::Completed, 60).await;
    assert_eq!(
        std::fs::read(leech_dir.path().join("set/one.bin")).unwrap(),
        files[0].1
    );
    assert_eq!(
        std::fs::read(leech_dir.path().join("set/three.bin")).unwrap(),
        files[2].1
    );
    let detail = leecher.detail(id).await.unwrap();
    assert!(
        detail.files[1].done < detail.files[1].size,
        "skipped file not downloaded"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waits_for_the_choice_of_files() {
    let net = MemoryNetwork::new();
    let seed_t = net.node(12);
    let leech_t = net.node(13);
    let files = vec![("a.bin", data(150_000, 6)), ("b.bin", data(150_000, 7))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 64 * 1024, None)).unwrap());
    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    let seeder = Engine::new(seed_t.clone(), settings());
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;

    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(leech_t.clone(), settings());
    let mut opts = AddOptions::new(leech_dir.path().into());
    opts.choose_files = true;
    let id = leecher.add(Source::Metainfo(meta.clone()), opts).unwrap();
    wait_for(&leecher, |s| s.awaiting_files, 10).await;
    leecher
        .add_peers(id, vec![seed_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let s = leecher.list().into_iter().find(|s| s.id == id).unwrap();
    assert_eq!(s.downloaded, 0, "nothing is downloaded before the choice");
    assert!(
        s.lonely.is_none(),
        "a waiting torrent is not looking for peers"
    );

    leecher
        .choose_files(id, vec![FilePriority::Skip, FilePriority::Normal])
        .await
        .unwrap();
    leecher
        .add_peers(id, vec![seed_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    wait_for(&leecher, |s| s.state == TorrentState::Completed, 60).await;
    assert_eq!(
        std::fs::read(leech_dir.path().join("set/b.bin")).unwrap(),
        files[1].1
    );
    let s = leecher.list().into_iter().find(|s| s.id == id).unwrap();
    assert!(!s.awaiting_files);
}

/// Padding files (BEP 47) are hidden from the user: choices and priorities count only the
/// files the user sees.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn padding_files_do_not_shift_the_choice() {
    let net = MemoryNetwork::new();
    let seed_t = net.node(15);
    let leech_t = net.node(16);
    let piece = 64 * 1024;
    let a = data(100_000, 3);
    let pad = vec![0u8; 2 * piece - a.len()];
    let b = data(90_000, 4);
    let all: Vec<u8> = [a.clone(), pad.clone(), b.clone()].concat();
    let pieces: Vec<u8> = all
        .chunks(piece)
        .flat_map(|c| Sha1::digest(c).to_vec())
        .collect();
    let file = |name: &str, len: usize, attr: Option<&str>| {
        let mut d = vec![
            ("length", Value::Int(len as i64)),
            ("path", Value::List(vec![Value::bytes(name)])),
        ];
        if let Some(a) = attr {
            d.push(("attr", Value::bytes(a)));
        }
        Value::dict(d)
    };
    let info = Value::dict([
        ("name", Value::bytes("set")),
        ("piece length", Value::Int(piece as i64)),
        ("pieces", Value::Bytes(pieces)),
        (
            "files",
            Value::List(vec![
                file("a.bin", a.len(), None),
                file(".pad", pad.len(), Some("p")),
                file("b.bin", b.len(), None),
            ]),
        ),
    ]);
    let meta = Arc::new(Metainfo::from_bytes(&Value::dict([("info", info)]).encode()).unwrap());
    let seed_dir = tempfile::tempdir().unwrap();
    write_files(
        seed_dir.path(),
        &[("a.bin", a.clone()), ("b.bin", b.clone())],
    );
    let seeder = Engine::new(seed_t.clone(), settings());
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;

    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(leech_t.clone(), settings());
    let mut opts = AddOptions::new(leech_dir.path().into());
    opts.choose_files = true;
    let id = leecher.add(Source::Metainfo(meta.clone()), opts).unwrap();
    wait_for(&leecher, |s| s.awaiting_files, 10).await;
    let d = leecher.detail(id).await.unwrap();
    assert_eq!(d.files.len(), 2, "the padding file is not shown");
    // Second visible file only.
    leecher
        .choose_files(id, vec![FilePriority::Skip, FilePriority::Normal])
        .await
        .unwrap();
    leecher
        .add_peers(id, vec![seed_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    wait_for(&leecher, |s| s.state == TorrentState::Completed, 60).await;
    assert_eq!(
        std::fs::read(leech_dir.path().join("set/b.bin")).unwrap(),
        b
    );
    assert!(!leech_dir.path().join("set/a.bin").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn counts_time_without_peers() {
    let net = MemoryNetwork::new();
    let t = net.node(14);
    let files = vec![("x.bin", data(70_000, 8))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 64 * 1024, None)).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new(t.clone(), settings());
    let id = engine
        .add(Source::Metainfo(meta), AddOptions::new(dir.path().into()))
        .unwrap();
    wait_for(
        &engine,
        |s| s.lonely.is_some_and(|d| d >= Duration::from_secs(2)),
        15,
    )
    .await;
    engine.pause(id).await.unwrap();
    wait_for(&engine, |s| s.lonely.is_none(), 5).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kill_switch_stops_and_resumes() {
    let net = MemoryNetwork::new();
    let seed_t = net.node(20);
    let leech_t = net.node(21);
    let files = vec![("big.bin", data(2_000_000, 7))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 64 * 1024, None)).unwrap());
    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    let seeder = Engine::new(seed_t.clone(), settings());
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();
    // Throttle the seeder so the download is still running when the switch trips.
    seeder.set_global_limits(0, 300_000);
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;

    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(leech_t.clone(), settings());
    let id = leecher
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(leech_dir.path().into()),
        )
        .unwrap();
    leecher
        .add_peers(id, vec![seed_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    wait_for(&leecher, |s| s.progress > 0.1 && s.peers > 0, 30).await;

    // Router down: everything stops, no peers, state Blocked.
    leech_t.set_online(false);
    wait_for(
        &leecher,
        |s| s.state == TorrentState::Blocked && s.peers == 0,
        10,
    )
    .await;
    let frozen = leecher.list()[0].have_bytes;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = leecher.list()[0].clone();
    assert_eq!(after.peers, 0);
    assert!(
        after.have_bytes <= frozen + 128 * 1024,
        "no traffic while blocked"
    );

    // Back online: the download resumes and finishes.
    leech_t.set_online(true);
    leecher
        .add_peers(id, vec![seed_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    wait_for(&leecher, |s| s.state == TorrentState::Seeding, 90).await;
    assert_eq!(
        std::fs::read(leech_dir.path().join("set/big.bin")).unwrap(),
        files[0].1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn magnet_fetches_metadata_from_peers() {
    let net = MemoryNetwork::new();
    let seed_t = net.node(30);
    let leech_t = net.node(31);
    let files = vec![("m.bin", data(150_000, 9))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 16 * 1024, None)).unwrap());
    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    let seeder = Engine::new(seed_t.clone(), settings());
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;

    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(leech_t.clone(), settings());
    let magnet = torrente_bt::Magnet {
        info_hash: meta.info_hash,
        name: None,
        trackers: vec!["udp://tracker.openbittorrent.com:80".into()],
        peers: vec![seed_t.destination().to_b64()],
    };
    let mut events = leecher.subscribe();
    let id = leecher
        .add(
            Source::Magnet(magnet),
            AddOptions::new(leech_dir.path().into()),
        )
        .unwrap();
    wait_for(&leecher, |s| s.state == TorrentState::Seeding, 60).await;
    assert_eq!(
        std::fs::read(leech_dir.path().join("set/m.bin")).unwrap(),
        files[0].1
    );
    let mut got_meta = false;
    while let Ok(ev) = events.try_recv() {
        if let EngineEvent::MetadataReceived { torrent, .. } = ev {
            assert_eq!(Metainfo::from_bytes(&torrent).unwrap().info_hash, id);
            got_meta = true;
        }
    }
    assert!(got_meta);
    // The internet tracker in the magnet was ignored.
    let d = leecher.detail(id).await.unwrap();
    assert!(d.trackers.iter().all(|t| t.url.contains(".i2p")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_remove_and_duplicates() {
    let net = MemoryNetwork::new();
    let t = net.node(40);
    let files = vec![("p.bin", data(10_000, 1))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 16 * 1024, None)).unwrap());
    let dir = tempfile::tempdir().unwrap();
    write_files(dir.path(), &files);
    let e = Engine::new(t, settings());
    let id = e
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(dir.path().into()),
        )
        .unwrap();
    assert!(e
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(dir.path().into())
        )
        .is_err());
    wait_for(&e, |s| s.state == TorrentState::Seeding, 20).await;
    e.pause(id).await.unwrap();
    wait_for(&e, |s| s.state == TorrentState::Paused, 5).await;
    e.resume(id).await.unwrap();
    wait_for(&e, |s| s.state == TorrentState::Seeding, 5).await;
    e.remove(id, true).await.unwrap();
    assert!(e.list().is_empty());
    assert!(!dir.path().join("set/p.bin").exists(), "data deleted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_limits_active_downloads() {
    let net = MemoryNetwork::new();
    let t = net.node(50);
    let e = Engine::new(
        t,
        EngineSettings {
            max_active_downloads: 1,
            ..settings()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    for seed in [1u8, 2] {
        let files = vec![("q.bin", data(50_000, seed))];
        let mut raw = make_torrent(&files, 16 * 1024, None);
        // Different names → different info-hashes.
        let pos = raw.windows(3).position(|w| w == b"set").unwrap();
        raw[pos + 2] = b'0' + seed;
        let meta = Arc::new(Metainfo::from_bytes(&raw).unwrap());
        e.add(Source::Metainfo(meta), AddOptions::new(dir.path().into()))
            .unwrap();
    }
    wait_for(&e, |s| s.state == TorrentState::Queued, 10).await;
    let states: Vec<TorrentState> = e.list().into_iter().map(|s| s.state).collect();
    assert_eq!(states[0], TorrentState::Downloading, "{states:?}");
    assert_eq!(states[1], TorrentState::Queued, "{states:?}");
    // Pausing the first one frees the slot for the second.
    let first = e.ids()[0];
    e.pause(first).await.unwrap();
    wait_for(
        &e,
        |s| s.state == TorrentState::Downloading && s.id != first,
        10,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ratio_limit_pauses_seed() {
    let net = MemoryNetwork::new();
    let seed_t = net.node(60);
    let leech_t = net.node(61);
    let files = vec![("r.bin", data(200_000, 3))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 16 * 1024, None)).unwrap());
    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    let seeder = Engine::new(
        seed_t.clone(),
        EngineSettings {
            ratio_limit: Some(0.5),
            ..settings()
        },
    );
    let mut events = seeder.subscribe();
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;
    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(leech_t, settings());
    let id = leecher
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(leech_dir.path().into()),
        )
        .unwrap();
    leecher
        .add_peers(id, vec![seed_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Paused, 60).await;
    assert!(seeder.list()[0].ratio >= 0.5);
    let mut limit = false;
    while let Ok(ev) = events.try_recv() {
        limit |= matches!(ev, EngineEvent::LimitReached { .. });
    }
    assert!(limit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upload_limit_is_respected() {
    let net = MemoryNetwork::new();
    let seed_t = net.node(70);
    let leech_t = net.node(71);
    let files = vec![("l.bin", data(3_000_000, 4))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 64 * 1024, None)).unwrap());
    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    let seeder = Engine::new(seed_t.clone(), settings());
    seeder.set_global_limits(0, 200_000);
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;
    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(leech_t, settings());
    let id = leecher
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(leech_dir.path().into()),
        )
        .unwrap();
    leecher
        .add_peers(id, vec![seed_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    wait_for(&leecher, |s| s.have_bytes > 0, 20).await;
    let start = tokio::time::Instant::now();
    let b0 = leecher.list()[0].have_bytes;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let rate = (leecher.list()[0].have_bytes - b0) as f64 / start.elapsed().as_secs_f64();
    // Pieces land whole (64 KiB), so allow some slack above the 200 KB/s limit.
    assert!(rate < 200_000.0 * 1.5, "rate {rate}");
    assert!(rate > 50_000.0, "rate {rate}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recheck_detects_corruption() {
    let net = MemoryNetwork::new();
    let files = vec![("c.bin", data(160_000, 5))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 16 * 1024, None)).unwrap());
    let dir = tempfile::tempdir().unwrap();
    write_files(dir.path(), &files);
    let e = Engine::new(net.node(80), settings());
    let id = e
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(dir.path().into()),
        )
        .unwrap();
    wait_for(&e, |s| s.state == TorrentState::Seeding, 20).await;
    // Corrupt one byte in the third piece.
    let p = dir.path().join("set/c.bin");
    let mut d = std::fs::read(&p).unwrap();
    d[40_000] ^= 0xff;
    std::fs::write(&p, d).unwrap();
    e.recheck(id).await.unwrap();
    wait_for(&e, |s| s.state == TorrentState::Downloading, 20).await;
    let detail = e.detail(id).await.unwrap();
    let missing = (0..detail.num_pieces)
        .filter(|i| detail.have[*i as usize / 8] & (0x80 >> (i % 8)) == 0)
        .collect::<Vec<_>>();
    assert_eq!(missing, vec![2]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starts_offline_then_switches_transport() {
    let net = MemoryNetwork::new();
    let seed_t = net.node(90);
    let leech_t = net.node(91);
    let files = vec![("o.bin", data(100_000, 6))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 16 * 1024, None)).unwrap());
    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    // The seeder starts without a session and gets its transport later.
    let seeder = Engine::new(torrente_bt::OfflineTransport::new(), settings());
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Blocked, 20).await;
    seeder.set_transport(seed_t.clone());
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;
    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(leech_t, settings());
    let id = leecher
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(leech_dir.path().into()),
        )
        .unwrap();
    leecher
        .add_peers(id, vec![seed_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    // Incoming connections reach the seeder through the new transport.
    wait_for(&leecher, |s| s.state == TorrentState::Seeding, 60).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pex_introduces_peers() {
    let net = MemoryNetwork::new();
    let b_t = net.node(100);
    let a_t = net.node(101);
    let c_t = net.node(102);
    let files = vec![("x.bin", data(4_000_000, 8))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 64 * 1024, None)).unwrap());
    let fast_pex = || EngineSettings {
        pex_interval: Duration::from_secs(2),
        ..settings()
    };
    // B seeds slowly so the others are still downloading when PEX runs.
    let b_dir = tempfile::tempdir().unwrap();
    write_files(b_dir.path(), &files);
    let b = Engine::new(b_t.clone(), fast_pex());
    b.set_global_limits(0, 100_000);
    b.add(
        Source::Metainfo(meta.clone()),
        AddOptions::new(b_dir.path().into()),
    )
    .unwrap();
    wait_for(&b, |s| s.state == TorrentState::Seeding, 20).await;
    let mut leechers = Vec::new();
    for t in [&a_t, &c_t] {
        let dir = tempfile::tempdir().unwrap();
        let e = Engine::new(t.clone(), fast_pex());
        let id = e
            .add(
                Source::Metainfo(meta.clone()),
                AddOptions::new(dir.path().into()),
            )
            .unwrap();
        // Each leecher only knows B.
        e.add_peers(id, vec![b_t.local()], PeerSource::Manual)
            .await
            .unwrap();
        leechers.push((e, dir));
    }
    // A learns C (and C learns A) through B's PEX messages.
    let a = &leechers[0].0;
    wait_for(a, |s| s.peers >= 2, 30).await;
    let d = a.detail(meta.info_hash).await.unwrap();
    assert!(
        d.peers.iter().any(|p| p.source == PeerSource::Pex),
        "{:?}",
        d.peers.iter().map(|p| p.source).collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn private_torrents_ignore_pex() {
    // Same topology, but the torrent is private: no peer may be learned through PEX.
    let net = MemoryNetwork::new();
    let b_t = net.node(110);
    let a_t = net.node(111);
    let c_t = net.node(112);
    let files = vec![("p.bin", data(2_000_000, 9))];
    let b_dir = tempfile::tempdir().unwrap();
    write_files(b_dir.path(), &files);
    let raw = torrente_bt::create::create_torrent(
        &b_dir.path().join("set"),
        &torrente_bt::create::CreateOptions {
            private: true,
            piece_length: Some(64 * 1024),
            ..Default::default()
        },
    )
    .unwrap();
    let meta = Arc::new(Metainfo::from_bytes(&raw).unwrap());
    assert!(meta.private);
    let fast_pex = || EngineSettings {
        pex_interval: Duration::from_secs(2),
        ..settings()
    };
    let b = Engine::new(b_t.clone(), fast_pex());
    b.set_global_limits(0, 50_000);
    b.add(
        Source::Metainfo(meta.clone()),
        AddOptions::new(b_dir.path().into()),
    )
    .unwrap();
    wait_for(&b, |s| s.state == TorrentState::Seeding, 20).await;
    let mut leechers = Vec::new();
    for t in [&a_t, &c_t] {
        let dir = tempfile::tempdir().unwrap();
        let e = Engine::new(t.clone(), fast_pex());
        let id = e
            .add(
                Source::Metainfo(meta.clone()),
                AddOptions::new(dir.path().into()),
            )
            .unwrap();
        e.add_peers(id, vec![b_t.local()], PeerSource::Manual)
            .await
            .unwrap();
        leechers.push((e, dir));
    }
    tokio::time::sleep(Duration::from_secs(8)).await;
    for (e, _) in &leechers {
        let s = &e.list()[0];
        assert_eq!(
            s.peers, 1,
            "private torrent learned peers outside its tracker"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dht_finds_peers_without_trackers() {
    use torrente_bt::dht::{memory::Hub, Dht, NodeAddr};
    use torrente_bt::transport::memory::fake_destination;
    let net = MemoryNetwork::new();
    let hub = Hub::default();
    let dht_of = |seed: u64| {
        let d = Arc::new(fake_destination(seed));
        (Dht::new(hub.node(d.clone(), 7000), 7000), d)
    };
    // A bootstrap node that only runs the DHT.
    let (_boot, boot_dest) = dht_of(130);
    let boot = NodeAddr {
        hash: torrente_sam::Destination::hash(&boot_dest),
        dest: Some(boot_dest.clone()),
        port: 7000,
    };
    let files = vec![("d.bin", data(500_000, 10))];
    // No tracker in the torrent.
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 64 * 1024, None)).unwrap());

    let b_t = net.node(131);
    let (b_dht, _) = dht_of(131);
    assert!(b_dht.ping(&boot).await);
    let b_dir = tempfile::tempdir().unwrap();
    write_files(b_dir.path(), &files);
    let b = Engine::new(b_t, settings());
    b.set_dht(Some(b_dht));
    b.add(
        Source::Metainfo(meta.clone()),
        AddOptions::new(b_dir.path().into()),
    )
    .unwrap();
    wait_for(&b, |s| s.state == TorrentState::Seeding, 20).await;
    tokio::time::sleep(Duration::from_secs(2)).await; // B's first lookup announces it

    let a_t = net.node(132);
    let (a_dht, _) = dht_of(132);
    assert!(a_dht.ping(&boot).await);
    let a_dir = tempfile::tempdir().unwrap();
    let a = Engine::new(a_t, settings());
    a.set_dht(Some(a_dht));
    a.add(
        Source::Metainfo(meta.clone()),
        AddOptions::new(a_dir.path().into()),
    )
    .unwrap();
    wait_for(&a, |s| s.state == TorrentState::Seeding, 30).await;
    assert_eq!(
        std::fs::read(a_dir.path().join("set/d.bin")).unwrap(),
        files[0].1
    );

    // A bare magnet (no trackers, no peer hints) resolves through the DHT too.
    let c_t = net.node(133);
    let (c_dht, _) = dht_of(133);
    assert!(c_dht.ping(&boot).await);
    let c_dir = tempfile::tempdir().unwrap();
    let c = Engine::new(c_t, settings());
    c.set_dht(Some(c_dht));
    let magnet =
        torrente_bt::Magnet::parse(&format!("magnet:?xt=urn:btih:{}", meta.info_hash.to_hex()))
            .unwrap();
    c.add(Source::Magnet(magnet), AddOptions::new(c_dir.path().into()))
        .unwrap();
    wait_for(&c, |s| s.state == TorrentState::Seeding, 30).await;
    assert_eq!(
        std::fs::read(c_dir.path().join("set/d.bin")).unwrap(),
        files[0].1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moves_data_and_keeps_seeding() {
    let net = MemoryNetwork::new();
    let s_t = net.node(140);
    let l_t = net.node(141);
    let files = vec![("x.bin", data(300_000, 11)), ("b.bin", data(70_000, 12))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 32 * 1024, None)).unwrap());
    let quarantine = tempfile::tempdir().unwrap();
    write_files(quarantine.path(), &files);
    let seeder = Engine::new(s_t.clone(), settings());
    let id = seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(quarantine.path().into()),
        )
        .unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;
    let final_dir = tempfile::tempdir().unwrap();
    let dest = final_dir.path().join("library");
    seeder.move_storage(id, dest.clone()).await.unwrap();
    assert!(!quarantine.path().join("set").exists());
    assert_eq!(std::fs::read(dest.join("set/x.bin")).unwrap(), files[0].1);
    // Moving onto existing data is refused.
    std::fs::create_dir_all(quarantine.path().join("set")).unwrap();
    assert!(seeder
        .move_storage(id, quarantine.path().into())
        .await
        .is_err());
    // A leecher still gets everything, now read from the new folder.
    let l_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(l_t, settings());
    let lid = leecher
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(l_dir.path().into()),
        )
        .unwrap();
    leecher
        .add_peers(lid, vec![s_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    wait_for(&leecher, |s| s.state == TorrentState::Seeding, 30).await;
    assert_eq!(
        std::fs::read(l_dir.path().join("set/b.bin")).unwrap(),
        files[1].1
    );
}
