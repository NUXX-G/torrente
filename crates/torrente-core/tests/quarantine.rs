//! Quarantine end to end: a leecher downloads into quarantine, files are analysed, and the
//! torrent is released to its destination or held for the user.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use torrente_bt::create::{create_torrent, CreateOptions};
use torrente_bt::transport::memory::MemoryNetwork;
use torrente_bt::transport::Transport;
use torrente_bt::{
    AddOptions, Engine, EngineSettings, FilePriority, Metainfo, PeerSource, Source, TorrentState,
};
use torrente_core::quarantine::{Action, Quarantine, Status};
use torrente_core::state::{Plain, State};
use torrente_scan::{Hashes, ScanEngine, Verdict};

/// Flags any file containing "EVIL".
struct Fake;

#[async_trait]
impl ScanEngine for Fake {
    fn id(&self) -> &'static str {
        "fake"
    }
    fn local(&self) -> bool {
        true
    }
    async fn scan(&self, path: &Path, _h: &Hashes) -> Verdict {
        match std::fs::read(path) {
            Ok(d) if d.windows(4).any(|w| w == b"EVIL") => Verdict::Malicious("Test.Evil".into()),
            Ok(_) => Verdict::Clean,
            Err(e) => Verdict::Error(e.to_string()),
        }
    }
}

struct Setup {
    _dirs: Vec<tempfile::TempDir>,
    leecher: Engine,
    q: Arc<Quarantine>,
    id: torrente_bt::InfoHash,
    final_dir: std::path::PathBuf,
    _seeder: Engine,
}

async fn setup(node: u64, files: &[(&str, Vec<u8>)], skip: &[usize]) -> Setup {
    let net = MemoryNetwork::new();
    let s_t = net.node(node);
    let l_t = net.node(node + 1);
    let sdir = tempfile::tempdir().unwrap();
    let set = sdir.path().join("set");
    std::fs::create_dir_all(&set).unwrap();
    for (n, d) in files {
        std::fs::write(set.join(n), d).unwrap();
    }
    let bytes = create_torrent(
        &set,
        &CreateOptions {
            piece_length: Some(16 * 1024),
            ..Default::default()
        },
    )
    .unwrap();
    let meta = Arc::new(Metainfo::from_bytes(&bytes).unwrap());
    let settings = EngineSettings::default();
    let seeder = Engine::new(s_t.clone(), settings.clone());
    seeder
        .add(
            Source::Metainfo(meta.clone()),
            AddOptions::new(sdir.path().into()),
        )
        .unwrap();

    let ldir = tempfile::tempdir().unwrap();
    let state = Arc::new(State::open(&ldir.path().join("state.redb"), Arc::new(Plain)).unwrap());
    let leecher = Engine::new(l_t, settings);
    let q = Quarantine::new(
        leecher.clone(),
        state,
        ldir.path().join("quarantine"),
        false,
        true,
    );
    q.set_engines(vec![Arc::new(Fake)]);
    q.spawn();
    let final_dir = ldir.path().join("library");
    let id = meta.info_hash;
    q.register(id, final_dir.clone());
    leecher
        .add(Source::Metainfo(meta), AddOptions::new(q.dir_for(&id)))
        .unwrap();
    for &i in skip {
        leecher
            .set_file_priority(id, i, FilePriority::Skip)
            .await
            .unwrap();
    }
    // Let the seeder finish checking before the leecher connects.
    for _ in 0..100 {
        if seeder
            .list()
            .iter()
            .any(|s| s.state == TorrentState::Seeding)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    leecher
        .add_peers(id, vec![s_t.local()], PeerSource::Manual)
        .await
        .unwrap();
    Setup {
        _dirs: vec![sdir, ldir],
        leecher,
        q,
        id,
        final_dir,
        _seeder: seeder,
    }
}

async fn wait_status(q: &Quarantine, id: &torrente_bt::InfoHash, want: Status) {
    for _ in 0..300 {
        if q.record(id).map(|r| r.status) == Some(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("status: {:?}", q.record(id).map(|r| (r.status, r.reports)));
}

async fn wait_state(e: &Engine, want: TorrentState) {
    for _ in 0..50 {
        if e.list().first().map(|s| s.state.clone()) == Some(want.clone()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("state: {:?}", e.list().first().map(|s| s.state.clone()));
}

fn blob(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(13) ^ seed)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clean_torrents_leave_quarantine() {
    let s = setup(
        150,
        &[
            ("film.mkv", blob(200_000, 1)),
            ("notes.txt", blob(3_000, 2)),
        ],
        &[],
    )
    .await;
    wait_status(&s.q, &s.id, Status::Released).await;
    let rec = s.q.record(&s.id).unwrap();
    assert_eq!(rec.reports.len(), 2);
    assert!(rec.reports.iter().all(|r| r.verdict == Verdict::Clean));
    assert_eq!(rec.reports[0].hashes.sha256.len(), 64);
    assert!(s.final_dir.join("set/film.mkv").is_file());
    assert!(
        !s.q.dir_for(&s.id).exists(),
        "quarantine folder left behind"
    );
    let detail = s.leecher.detail(s.id).await.unwrap();
    assert_eq!(detail.snapshot.save_dir, s.final_dir);
    assert!(s.q.list().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspicious_files_are_held_until_released() {
    let mut exe = b"MZ".to_vec();
    exe.resize(4_000, 0);
    let s = setup(
        152,
        &[("film.mkv", blob(200_000, 3)), ("film.mp4.exe", exe)],
        &[],
    )
    .await;
    wait_status(&s.q, &s.id, Status::Held).await;
    let rec = s.q.record(&s.id).unwrap();
    let exe = rec
        .reports
        .iter()
        .find(|r| r.path.ends_with("film.mp4.exe"))
        .unwrap();
    assert!(matches!(exe.verdict, Verdict::Suspicious(_)));
    // Held torrents stop sharing and stay in quarantine.
    wait_state(&s.leecher, TorrentState::Paused).await;
    assert!(s.q.dir_for(&s.id).join("set/film.mkv").is_file());
    assert_eq!(s.q.list().len(), 1);
    // Keep, then release with explicit confirmation.
    s.q.act(s.id, Action::Keep).await.unwrap();
    assert_eq!(s.q.record(&s.id).unwrap().status, Status::Kept);
    s.q.act(s.id, Action::Release).await.unwrap();
    assert_eq!(s.q.record(&s.id).unwrap().status, Status::Released);
    assert!(s.final_dir.join("set/film.mp4.exe").is_file());
    // Sharing again, from the destination.
    wait_state(&s.leecher, TorrentState::Seeding).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn malware_can_be_deleted() {
    let mut bad = blob(50_000, 4);
    bad.extend_from_slice(b"EVIL");
    let s = setup(
        154,
        &[("song.mp3", bad), ("cover.jpg", blob(9_000, 5))],
        &[],
    )
    .await;
    wait_status(&s.q, &s.id, Status::Held).await;
    let rec = s.q.record(&s.id).unwrap();
    assert!(rec
        .reports
        .iter()
        .any(|r| matches!(&r.verdict, Verdict::Malicious(m) if m.contains("Test.Evil"))));
    s.q.act(s.id, Action::Delete).await.unwrap();
    for _ in 0..50 {
        if s.q.record(&s.id).is_none() && !s.q.dir_for(&s.id).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(s.q.record(&s.id).is_none());
    assert!(!s.q.dir_for(&s.id).exists());
    assert!(!s.final_dir.exists());
    assert!(s.leecher.list().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_completed_after_release_are_still_analysed() {
    let mut bad = blob(60_000, 6);
    bad.extend_from_slice(b"EVIL");
    // b.bin is skipped: the torrent completes and leaves quarantine without it.
    let s = setup(156, &[("a.mkv", blob(100_000, 7)), ("b.bin", bad)], &[1]).await;
    wait_status(&s.q, &s.id, Status::Released).await;
    assert!(s.final_dir.join("set/a.mkv").is_file());
    // Un-skipped later: it downloads into the destination and is analysed there.
    s.leecher
        .set_file_priority(s.id, 1, FilePriority::Normal)
        .await
        .unwrap();
    wait_status(&s.q, &s.id, Status::Held).await;
    let rec = s.q.record(&s.id).unwrap();
    let b = rec
        .reports
        .iter()
        .find(|r| r.path.ends_with("b.bin") && !r.partial)
        .unwrap();
    assert!(matches!(b.verdict, Verdict::Malicious(_)));
    wait_state(&s.leecher, TorrentState::Paused).await;
}
