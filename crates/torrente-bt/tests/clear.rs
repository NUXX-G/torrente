//! End-to-end tests of the normal network: real TCP on the loopback interface (local
//! addresses are allowed only in these tests).

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sha1::{Digest, Sha1};
use tokio::io::BufReader;
use tokio::net::TcpListener;
use torrente_bt::bencode::Value;
use torrente_bt::transport::memory::MemoryNetwork;
use torrente_bt::{
    AddOptions, ClearOptions, ClearTransport, Engine, EngineSettings, Metainfo, Network, PeerAddr,
    PeerSource, Source, TorrentState, Transport,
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
        .map(|i| (i as u8).wrapping_mul(29).wrapping_add(seed))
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
                    .map(|s| (&s.state, s.network, s.progress, s.peers, s.known_peers))
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn clear() -> Arc<ClearTransport> {
    ClearTransport::new(ClearOptions {
        allow_local: true,
        ..ClearOptions::default()
    })
    .await
    .unwrap()
}

/// HTTP tracker on 127.0.0.1 that hands out `peers` (compact IPv4) and checks the announce
/// looks like a normal-network one.
async fn http_tracker(peers: Vec<SocketAddr>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://127.0.0.1:{}/announce",
        l.local_addr().unwrap().port()
    );
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else { break };
            let peers = peers.clone();
            tokio::spawn(async move {
                let mut r = BufReader::new(s);
                let req = torrente_http::read_request(&mut r, torrente_http::Limits::default())
                    .await
                    .unwrap();
                assert!(!req.path.contains("&ip="), "no ip= on the normal network");
                assert!(!req.path.contains("port=6881&") || peers.is_empty());
                let body = Value::dict([
                    ("interval", Value::Int(1800)),
                    (
                        "peers",
                        Value::Bytes(torrente_bt::tracker::encode_compact_v4(&peers)),
                    ),
                ])
                .encode();
                torrente_http::write_response(r.get_mut(), 200, &[], &body)
                    .await
                    .unwrap();
            });
        }
    });
    url
}

fn settings() -> EngineSettings {
    EngineSettings {
        clear_connect_timeout: Duration::from_secs(5),
        ..EngineSettings::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_over_the_normal_network_via_tracker() {
    let i2p = MemoryNetwork::new();
    let files = vec![("a.bin", data(300_000, 1)), ("b.bin", data(120_000, 2))];

    let seed_clear = clear().await;
    let seed_port = seed_clear.listen_port().unwrap();
    let tracker = http_tracker(vec![SocketAddr::from(([127, 0, 0, 1], seed_port))]).await;
    let meta =
        Arc::new(Metainfo::from_bytes(&make_torrent(&files, 64 * 1024, Some(&tracker))).unwrap());

    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    let seeder = Engine::new(i2p.node(1), settings());
    seeder.set_clear_transport(Some(seed_clear.clone()));
    let mut opts = AddOptions::new(seed_dir.path().into());
    opts.network = Network::Clear;
    seeder.add(Source::Metainfo(meta.clone()), opts).unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;

    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(i2p.node(2), settings());
    leecher.set_clear_transport(Some(clear().await));
    let mut opts = AddOptions::new(leech_dir.path().into());
    opts.network = Network::Clear;
    let id = leecher.add(Source::Metainfo(meta.clone()), opts).unwrap();
    wait_for(&leecher, |s| s.progress >= 1.0, 60).await;
    for (n, d) in &files {
        assert_eq!(
            &std::fs::read(leech_dir.path().join("set").join(n)).unwrap(),
            d
        );
    }
    let detail = leecher.detail(id).await.unwrap();
    assert!(detail.trackers.iter().any(|t| t.url == tracker));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moves_from_i2p_to_the_normal_network() {
    let i2p = MemoryNetwork::new();
    let files = vec![("x.bin", data(200_000, 3))];
    let seed_clear = clear().await;
    let seed_port = seed_clear.listen_port().unwrap();
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 32 * 1024, None)).unwrap());

    let seed_dir = tempfile::tempdir().unwrap();
    write_files(seed_dir.path(), &files);
    let seeder = Engine::new(i2p.node(3), settings());
    seeder.set_clear_transport(Some(seed_clear.clone()));
    let mut opts = AddOptions::new(seed_dir.path().into());
    opts.network = Network::Clear;
    seeder.add(Source::Metainfo(meta.clone()), opts).unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;

    // The leecher starts on I2P, where nobody has it.
    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(i2p.node(4), settings());
    let id = leecher
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(leech_dir.path().into()),
        )
        .unwrap();
    wait_for(&leecher, |s| s.lonely.is_some(), 10).await;

    // An IP peer is ignored while the torrent is on I2P.
    let seed_addr = PeerAddr::Ip(SocketAddr::from(([127, 0, 0, 1], seed_port)));
    leecher
        .add_peers(id, vec![seed_addr.clone()], PeerSource::Manual)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(leecher.list()[0].known_peers, 0);

    // No normal-network transport yet: moved, but held by that network's kill switch.
    leecher.set_network(id, Network::Clear).await.unwrap();
    wait_for(&leecher, |s| s.network == Network::Clear, 5).await;
    leecher
        .add_peers(id, vec![seed_addr.clone()], PeerSource::Manual)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(leecher.list()[0].peers, 0, "kill switch holds it");

    leecher.set_clear_transport(Some(clear().await));
    leecher
        .add_peers(id, vec![seed_addr], PeerSource::Manual)
        .await
        .unwrap();
    wait_for(&leecher, |s| s.progress >= 1.0, 60).await;
    assert_eq!(
        std::fs::read(leech_dir.path().join("set/x.bin")).unwrap(),
        files[0].1
    );
    let r = leecher.resume_data(id).await.unwrap();
    assert_eq!(r.network, Network::Clear, "the choice is remembered");

    // Removing the transport stops all normal-network traffic.
    leecher.set_clear_transport(None);
    assert!(!*leecher.clear_online().borrow());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i2p_torrents_ignore_normal_network_connections() {
    let i2p = MemoryNetwork::new();
    let files = vec![("y.bin", data(50_000, 4))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 16 * 1024, None)).unwrap());
    let dir = tempfile::tempdir().unwrap();
    write_files(dir.path(), &files);
    let t = clear().await;
    let port = t.listen_port().unwrap();
    let engine = Engine::new(i2p.node(5), settings());
    engine.set_clear_transport(Some(t));
    engine
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(dir.path().into()),
        )
        .unwrap();
    wait_for(&engine, |s| s.state == TorrentState::Seeding, 20).await;

    // A normal-network peer dials in: the handshake is never answered.
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let hs = torrente_bt::wire::Handshake::new(meta.info_hash, *b"-XX0000-abcdefghijkl");
    torrente_bt::wire::write_handshake(&mut s, &hs)
        .await
        .unwrap();
    let r = tokio::time::timeout(
        Duration::from_secs(3),
        torrente_bt::wire::read_handshake(&mut s),
    )
    .await;
    assert!(!matches!(r, Ok(Ok(_))), "no answer from an I2P torrent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn encryption_required_refuses_plain_peers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let i2p = MemoryNetwork::new();
    let files = vec![("z.bin", data(90_000, 5))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 16 * 1024, None)).unwrap());
    let dir = tempfile::tempdir().unwrap();
    write_files(dir.path(), &files);
    let strict = EngineSettings {
        clear_encryption: torrente_bt::mse::Policy::Require,
        ..settings()
    };
    let t = clear().await;
    let port = t.listen_port().unwrap();
    let seeder = Engine::new(i2p.node(6), strict.clone());
    seeder.set_clear_transport(Some(t));
    let mut opts = AddOptions::new(dir.path().into());
    opts.network = Network::Clear;
    seeder.add(Source::Metainfo(meta.clone()), opts).unwrap();
    wait_for(&seeder, |s| s.state == TorrentState::Seeding, 20).await;

    // A plain BitTorrent handshake gets no answer.
    let mut raw = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let hs = torrente_bt::wire::Handshake {
        reserved: [0; 8],
        info_hash: meta.info_hash,
        peer_id: [b'R'; 20],
    };
    raw.write_all(&hs.encode()).await.unwrap();
    let mut buf = [0u8; 68];
    let r = tokio::time::timeout(Duration::from_secs(5), raw.read(&mut buf)).await;
    assert!(
        matches!(r, Ok(Ok(0)) | Ok(Err(_))),
        "closed without a reply: {r:?}"
    );

    // An engine that prefers encryption gets the data, encrypted.
    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(i2p.node(7), settings());
    leecher.set_clear_transport(Some(clear().await));
    let mut opts = AddOptions::new(leech_dir.path().into());
    opts.network = Network::Clear;
    let id = leecher.add(Source::Metainfo(meta.clone()), opts).unwrap();
    leecher
        .add_peers(
            id,
            vec![PeerAddr::Ip(SocketAddr::from(([127, 0, 0, 1], port)))],
            PeerSource::Manual,
        )
        .await
        .unwrap();
    wait_for(&leecher, |s| s.progress >= 1.0, 60).await;
    assert_eq!(
        std::fs::read(leech_dir.path().join("set/z.bin")).unwrap(),
        files[0].1
    );
}

/// From the normal network nobody can tell whether a torrent is open on I2P: an encrypted
/// handshake for it fails exactly like one for an unknown torrent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i2p_torrents_cannot_be_probed_from_the_normal_network() {
    let i2p = MemoryNetwork::new();
    let files = vec![("p.bin", data(40_000, 6))];
    let meta = Arc::new(Metainfo::from_bytes(&make_torrent(&files, 16 * 1024, None)).unwrap());
    let dir = tempfile::tempdir().unwrap();
    write_files(dir.path(), &files);
    let t = clear().await;
    let port = t.listen_port().unwrap();
    let engine = Engine::new(i2p.node(8), settings());
    engine.set_clear_transport(Some(t));
    let id = engine
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(dir.path().into()),
        )
        .unwrap();
    wait_for(&engine, |s| s.state == TorrentState::Seeding, 20).await;

    let probe = |hash| async move {
        let s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(10),
            torrente_bt::mse::initiate(Box::new(s), &hash, torrente_bt::mse::Policy::Require),
        )
        .await
        .map(|r| r.is_ok())
        .unwrap_or(false)
    };
    assert!(
        !probe(meta.info_hash).await,
        "a torrent on I2P is invisible"
    );
    assert!(!probe(torrente_bt::InfoHash([3; 20])).await);

    engine.set_network(id, Network::Clear).await.unwrap();
    wait_for(&engine, |s| s.network == Network::Clear, 5).await;
    assert!(
        probe(meta.info_hash).await,
        "answers once on the normal network"
    );
}
