//! Glue between the configuration, the persistent state and the BitTorrent engine:
//! settings mapping, restoring torrents at start-up and saving resume data.

use std::sync::Arc;
use std::time::Duration;

use torrente_bt::{
    AddOptions, Engine, EngineEvent, EngineSettings, LimitAction, Magnet, Metainfo, ResumeData,
    Source,
};

use crate::config::{self, Config};
use crate::state::State;

/// Engine settings from the configuration.
pub fn engine_settings(cfg: &Config) -> EngineSettings {
    let bt = &cfg.bittorrent;
    EngineSettings {
        cache_bytes: (bt.write_cache_mib.clamp(1, 1024) as usize) * 1024 * 1024,
        preallocate: bt.preallocate,
        max_peers_per_torrent: bt.max_peers_per_torrent.max(1) as usize,
        max_peers_global: bt.max_peers_global.max(1) as usize,
        max_active_downloads: bt.max_active_downloads.max(1) as usize,
        max_active_uploads: bt.max_active_uploads.max(1) as usize,
        pex: bt.pex,
        pex_interval: torrente_bt::torrent::PEX_INTERVAL,
        dht_port: None,
        ratio_limit: bt.ratio_limit,
        seed_time_limit: bt
            .seed_time_limit_minutes
            .map(|m| Duration::from_secs(m * 60)),
        limit_action: match bt.on_limit {
            config::LimitAction::Pause => LimitAction::Pause,
            config::LimitAction::Remove => LimitAction::Remove,
        },
        default_trackers: bt.trackers.clone(),
        add_default_trackers: bt.add_default_trackers_to_magnets,
        clear_default_trackers: cfg.clearnet.trackers.clone(),
        clear_pex: cfg.clearnet.pex,
        clear_encryption: clear_policy(cfg.clearnet.encryption),
        clear_connect_timeout: Duration::from_secs(15),
    }
}

/// Global limits in bytes/s from the configuration (KB/s, 0 = unlimited).
pub fn global_limits(cfg: &Config) -> (u64, u64) {
    (
        cfg.bittorrent.download_limit_kbps as u64 * 1024,
        cfg.bittorrent.upload_limit_kbps as u64 * 1024,
    )
}

/// Re-adds every stored torrent to the engine. Returns how many were restored; records that
/// cannot be read are skipped (and reported in the returned error list).
pub fn restore(engine: &Engine, state: &State) -> (usize, Vec<String>) {
    let mut ok = 0;
    let mut errors = Vec::new();
    let records = match state.torrents() {
        Ok(r) => r,
        Err(e) => return (0, vec![e.to_string()]),
    };
    for rec in records {
        let r = match ResumeData::from_bytes(&rec) {
            Ok(r) => r,
            Err(e) => {
                errors.push(e.to_string());
                continue;
            }
        };
        let source = match (&r.torrent, &r.magnet) {
            (Some(t), _) => match Metainfo::from_bytes(t) {
                Ok(m) => Source::Metainfo(Arc::new(m)),
                Err(e) => {
                    errors.push(format!("{}: {e}", r.name));
                    continue;
                }
            },
            (None, Some(m)) => match Magnet::parse(m) {
                Ok(m) => Source::Magnet(m),
                Err(e) => {
                    errors.push(format!("{}: {e}", r.name));
                    continue;
                }
            },
            (None, None) => continue,
        };
        let mut opts = AddOptions::new(r.save_dir.clone());
        opts.paused = r.paused;
        opts.sequential = r.sequential;
        opts.resume = Some(r);
        match engine.add(source, opts) {
            Ok(_) => ok += 1,
            Err(e) => errors.push(e.to_string()),
        }
    }
    (ok, errors)
}

/// Saves the resume data of every torrent and deletes records of torrents that are no longer
/// in the engine, in one transaction.
pub async fn save_all(engine: &Engine, state: &Arc<State>) -> Result<usize, String> {
    let mut records = Vec::new();
    for id in engine.ids() {
        if let Ok(r) = engine.resume_data(id).await {
            records.push((id.0, r.to_bytes()));
        }
    }
    // A torrent removed while we were collecting must not be written back.
    let live: std::collections::HashSet<_> = engine.ids().into_iter().map(|i| i.0).collect();
    records.retain(|(ih, _)| live.contains(ih));
    let n = records.len();
    let st = state.clone();
    tokio::task::spawn_blocking(move || st.sync_torrents(&records))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(n)
}

/// Keeps the state in sync: saves soon after adds/metadata/completion, removes deleted
/// torrents, and saves everything periodically.
pub fn spawn_autosave(
    engine: Engine,
    state: Arc<State>,
    every: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut events = engine.subscribe();
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tokio::select! {
                ev = events.recv() => match ev {
                    Ok(EngineEvent::TorrentRemoved { id }) => {
                        let st = state.clone();
                        let _ = tokio::task::spawn_blocking(move || st.remove_torrent(&id.0)).await;
                    }
                    Ok(EngineEvent::TorrentAdded { id, .. })
                    | Ok(EngineEvent::MetadataReceived { id, .. })
                    | Ok(EngineEvent::TorrentCompleted { id, .. })
                    | Ok(EngineEvent::StorageMoved { id, .. }) => {
                        if let Ok(r) = engine.resume_data(id).await {
                            let st = state.clone();
                            let bytes = r.to_bytes();
                            let _ = tokio::task::spawn_blocking(move || st.put_torrent(&id.0, &bytes)).await;
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let _ = save_all(&engine, &state).await;
                    }
                    Err(_) => break,
                },
                _ = tick.tick() => {
                    let _ = save_all(&engine, &state).await;
                }
            }
        }
    })
}

/// The engine's encryption policy for the normal network.
pub fn clear_policy(e: crate::config::ClearnetEncryption) -> torrente_bt::mse::Policy {
    match e {
        crate::config::ClearnetEncryption::Prefer => torrente_bt::mse::Policy::Prefer,
        crate::config::ClearnetEncryption::Require => torrente_bt::mse::Policy::Require,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Plain;
    use torrente_bt::transport::memory::MemoryNetwork;
    use torrente_bt::TorrentState;

    fn torrent(dir: &std::path::Path) -> Vec<u8> {
        let src = dir.join("share");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("f.bin"), vec![5u8; 50_000]).unwrap();
        torrente_bt::create::create_torrent(&src, &Default::default()).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn restores_after_restart() {
        let d = tempfile::tempdir().unwrap();
        let bytes = torrent(d.path());
        let meta = Arc::new(Metainfo::from_bytes(&bytes).unwrap());
        let state = Arc::new(State::open(&d.path().join("s.redb"), Arc::new(Plain)).unwrap());
        let net = MemoryNetwork::new();
        {
            let e = Engine::new(net.node(1), EngineSettings::default());
            let id = e
                .add(
                    Source::Metainfo(meta.clone()),
                    AddOptions::new(d.path().into()),
                )
                .unwrap();
            // Wait for the recheck of the existing data.
            for _ in 0..100 {
                if e.list()[0].state == TorrentState::Seeding {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            e.set_sequential(id, true).await.unwrap();
            e.pause(id).await.unwrap();
            assert_eq!(save_all(&e, &state).await.unwrap(), 1);
            e.shutdown().await;
        }
        let e = Engine::new(net.node(2), EngineSettings::default());
        let (n, errs) = restore(&e, &state);
        assert_eq!((n, errs.len()), (1, 0));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let s = &e.list()[0];
        assert_eq!(s.state, TorrentState::Paused);
        assert!(s.sequential);
        assert_eq!(s.progress, 1.0, "have bitfield restored without recheck");
    }

    #[test]
    fn settings_mapping() {
        let mut c = Config::default();
        c.bittorrent.download_limit_kbps = 100;
        c.bittorrent.seed_time_limit_minutes = Some(2);
        let s = engine_settings(&c);
        assert_eq!(s.seed_time_limit, Some(Duration::from_secs(120)));
        assert_eq!(global_limits(&c).0, 102_400);
        assert_eq!(s.default_trackers.len(), config::DEFAULT_TRACKERS.len());
    }
}
