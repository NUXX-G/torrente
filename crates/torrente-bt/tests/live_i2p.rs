//! Real I2P tests (need a local router): a download between two SAM sessions, and
//! announces to the default public I2P trackers.
//!
//! `TORRENTE_LIVE_SAM=127.0.0.1:7656 cargo test -p torrente-bt --test live_i2p -- --nocapture`

use std::sync::Arc;
use std::time::Duration;

use sha1::{Digest, Sha1};
use torrente_bt::bencode::Value;
use torrente_bt::tracker::{http_announce, AnnounceRequest, Event};
use torrente_bt::{
    random_peer_id, AddOptions, Engine, EngineSettings, InfoHash, Metainfo, PeerSource,
    SamTransport, Source, TorrentState, Transport,
};
use torrente_sam::{SamConfig, Session, SessionOptions, TunnelSettings};

fn live() -> Option<SamConfig> {
    let addr: std::net::SocketAddr = std::env::var("TORRENTE_LIVE_SAM").ok()?.parse().ok()?;
    Some(SamConfig {
        host: addr.ip(),
        tcp_port: addr.port(),
        ..SamConfig::default()
    })
}

async fn session(cfg: &SamConfig) -> Session {
    let opts = SessionOptions {
        tunnels: TunnelSettings {
            inbound_length: 1,
            outbound_length: 1,
            inbound_quantity: 3,
            outbound_quantity: 3,
        },
        ..SessionOptions::default()
    };
    Session::create(cfg.clone(), opts)
        .await
        .expect("SAM session")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_over_real_i2p() {
    let Some(cfg) = live() else {
        eprintln!("TORRENTE_LIVE_SAM not set: skipping");
        return;
    };
    let data: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
    let pieces: Vec<u8> = data
        .chunks(64 * 1024)
        .flat_map(|c| Sha1::digest(c).to_vec())
        .collect();
    let torrent = Value::dict([(
        "info",
        Value::dict([
            ("name", Value::bytes("live.bin")),
            ("length", Value::Int(data.len() as i64)),
            ("piece length", Value::Int(64 * 1024)),
            ("pieces", Value::Bytes(pieces)),
        ]),
    )])
    .encode();
    let meta = Arc::new(Metainfo::from_bytes(&torrent).unwrap());

    let a = SamTransport::new(session(&cfg).await, 4);
    let b = SamTransport::new(session(&cfg).await, 4);
    let seed_dir = tempfile::tempdir().unwrap();
    std::fs::write(seed_dir.path().join("live.bin"), &data).unwrap();
    let seeder = Engine::new(a.clone(), EngineSettings::default());
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(seed_dir.path().into()),
        )
        .unwrap();

    let leech_dir = tempfile::tempdir().unwrap();
    let leecher = Engine::new(b.clone(), EngineSettings::default());
    let id = leecher
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(leech_dir.path().into()),
        )
        .unwrap();
    leecher
        .add_peers(id, vec![a.local()], PeerSource::Manual)
        .await
        .unwrap();
    let start = std::time::Instant::now();
    loop {
        let s = leecher.list()[0].clone();
        if s.state == TorrentState::Seeding {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(600), "timeout: {s:?}");
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    eprintln!(
        "downloaded {} bytes over I2P in {:?}",
        data.len(),
        start.elapsed()
    );
    assert_eq!(
        std::fs::read(leech_dir.path().join("live.bin")).unwrap(),
        data
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn default_trackers_answer() {
    let Some(cfg) = live() else { return };
    if std::env::var("TORRENTE_LIVE_TRACKERS").is_err() {
        eprintln!("TORRENTE_LIVE_TRACKERS not set: skipping public tracker check");
        return;
    }
    let t = SamTransport::new(session(&cfg).await, 1);
    for url in [
        "http://tracker2.postman.i2p/announce.php",
        "http://opentracker.dg2.i2p/a",
        "http://tracker2.postman.i2p/announce",
    ] {
        // A random info-hash: nothing real is announced.
        let req = AnnounceRequest {
            info_hash: InfoHash(rand::random()),
            peer_id: random_peer_id(),
            uploaded: 0,
            downloaded: 0,
            left: 1,
            event: Event::Started,
            num_want: 10,
            port: torrente_bt::tracker::I2P_FAKE_PORT,
            key: 0,
        };
        let r = http_announce(t.as_ref(), url, &req, Duration::from_secs(180)).await;
        eprintln!(
            "{url}: {:?}",
            r.as_ref().map(|r| (r.interval, r.peers.len()))
        );
        if r.is_ok() {
            let stop = AnnounceRequest {
                event: Event::Stopped,
                ..req
            };
            let _ = http_announce(t.as_ref(), url, &stop, Duration::from_secs(60)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn udp_tracker_announce() {
    let Some(cfg) = live() else { return };
    if std::env::var("TORRENTE_LIVE_DATAGRAMS").is_err()
        || std::env::var("TORRENTE_LIVE_TRACKERS").is_err()
    {
        eprintln!("datagram/tracker live tests not enabled: skipping");
        return;
    }
    let opts = SessionOptions {
        style: torrente_sam::SessionStyle::Primary,
        ..SessionOptions::default()
    };
    let s = Session::create(cfg.clone(), opts)
        .await
        .expect("primary session");
    let udp = match torrente_bt::udp_tracker::UdpTracker::new(s, 7070).await {
        Ok(u) => u,
        Err(e) => {
            eprintln!("router does not support DATAGRAM2/3 subsessions: {e}");
            return;
        }
    };
    let req = AnnounceRequest {
        info_hash: InfoHash(rand::random()),
        peer_id: random_peer_id(),
        uploaded: 0,
        downloaded: 0,
        left: 1,
        event: Event::Started,
        num_want: 10,
        port: torrente_bt::tracker::I2P_FAKE_PORT,
        key: 0,
    };
    let r = udp.announce("udp://opentracker.dg2.i2p:6969/", &req).await;
    eprintln!(
        "UDP announce: {:?}",
        r.as_ref().map(|r| (r.interval, r.peers.len()))
    );
}

/// Two DHT nodes over real I2P datagrams: ping, announce, and lookup.
#[tokio::test(flavor = "multi_thread")]
async fn dht_over_real_i2p() {
    use torrente_bt::dht::{Dht, NodeAddr, SamDhtNet};
    let Some(cfg) = live() else { return };
    if std::env::var("TORRENTE_LIVE_DATAGRAMS").is_err() {
        eprintln!("datagram live tests not enabled: skipping");
        return;
    }
    let primary = || SessionOptions {
        style: torrente_sam::SessionStyle::Primary,
        tunnels: TunnelSettings {
            inbound_length: 1,
            outbound_length: 1,
            inbound_quantity: 3,
            outbound_quantity: 3,
        },
        ..SessionOptions::default()
    };
    let sa = Session::create(cfg.clone(), primary())
        .await
        .expect("primary A");
    let sb = Session::create(cfg.clone(), primary())
        .await
        .expect("primary B");
    let a = Dht::new(SamDhtNet::new(&sa, 7200).await.expect("dht A"), 7200);
    let b = Dht::new(SamDhtNet::new(&sb, 7300).await.expect("dht B"), 7300);
    let b_addr = NodeAddr {
        hash: sb.destination().hash(),
        dest: Some(Arc::new(sb.destination().clone())),
        port: 7300,
    };
    // Lease sets take a while to publish: retry the first ping.
    let t0 = std::time::Instant::now();
    let mut ok = false;
    for _ in 0..12 {
        if a.ping(&b_addr).await {
            ok = true;
            break;
        }
    }
    assert!(ok, "no DHT ping reply over I2P");
    eprintln!("DHT ping answered after {:?}", t0.elapsed());
    let ih = InfoHash(rand::random());
    let r = a.get_peers(ih, true).await;
    assert!(r.announced > 0, "{r:?}");
    tokio::time::sleep(Duration::from_secs(10)).await;
    let found = b.get_peers(ih, false).await;
    assert!(
        found
            .peers
            .iter()
            .any(|p| p.hash() == sa.destination().hash()),
        "{found:?}"
    );
    eprintln!("DHT announce + lookup over I2P in {:?}", t0.elapsed());
}
