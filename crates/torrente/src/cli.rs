//! Command-line subcommands (talk to a running instance over the local IPC channel).

use std::net::SocketAddr;

use anyhow::{anyhow, bail, Result};
use torrente_core::api::{AddRequest, AddSource, Api, TorrentInfo};
use torrente_core::{Config, Paths};

use crate::Command;

pub fn not_running() -> anyhow::Error {
    anyhow!("Torrente is not running. Start it with `torrente` (interface) or `torrente daemon`.")
}

fn human(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn rate(n: u64) -> String {
    format!("{}/s", human(n))
}

/// Resolves "all", a full id, a unique id prefix (4+ hex chars) or a unique name fragment.
fn resolve(list: &[TorrentInfo], target: &str) -> Result<Vec<String>> {
    if target.eq_ignore_ascii_case("all") {
        return Ok(list.iter().map(|t| t.id.clone()).collect());
    }
    let t = target.to_lowercase();
    if t.len() >= 4 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        let m: Vec<_> = list.iter().filter(|x| x.id.starts_with(&t)).collect();
        if m.len() == 1 {
            return Ok(vec![m[0].id.clone()]);
        }
    }
    let m: Vec<_> = list
        .iter()
        .filter(|x| x.name.to_lowercase().contains(&t))
        .collect();
    match m.len() {
        0 => bail!("no torrent matches \"{target}\""),
        1 => Ok(vec![m[0].id.clone()]),
        n => bail!("\"{target}\" matches {n} torrents; use more of the name or the id"),
    }
}

pub async fn command(api: &dyn Api, cmd: &Command) -> Result<()> {
    match cmd {
        Command::Add {
            sources,
            dir,
            paused,
            sequential,
        } => {
            for s in sources {
                let source = if s.starts_with("magnet:") {
                    AddSource::Magnet(s.clone())
                } else {
                    let bytes = std::fs::read(s).map_err(|e| anyhow!("{s}: {e}"))?;
                    AddSource::Torrent(bytes)
                };
                let id = api
                    .add(AddRequest {
                        source,
                        save_dir: dir
                            .as_ref()
                            .map(|d| std::path::absolute(d).unwrap_or(d.clone())),
                        paused: *paused,
                        sequential: sequential.then_some(true),
                    })
                    .await?;
                println!("added {id}");
            }
        }
        Command::List { json } => {
            let list = api.list().await?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                println!("No torrents.");
            } else {
                println!(
                    "{:<10} {:<12} {:>7} {:>10} {:>12} {:>12} {:>6}  NAME",
                    "ID", "STATE", "DONE", "SIZE", "DOWN", "UP", "PEERS"
                );
                for t in list {
                    println!(
                        "{:<10} {:<12} {:>6.1}% {:>10} {:>12} {:>12} {:>6}  {}",
                        &t.id[..8],
                        format!("{:?}", t.state).to_lowercase(),
                        t.progress * 100.0,
                        human(t.size),
                        rate(t.down_rate),
                        rate(t.up_rate),
                        t.peers,
                        t.name
                    );
                }
            }
        }
        Command::Pause { targets } | Command::Resume { targets } => {
            let pause = matches!(cmd, Command::Pause { .. });
            if targets.is_empty() {
                bail!("say which torrents: an id, part of the name, or \"all\"");
            }
            let list = api.list().await?;
            for t in targets {
                for id in resolve(&list, t)? {
                    if pause {
                        api.pause(&id).await?;
                    } else {
                        api.resume(&id).await?;
                    }
                    println!("{} {}", if pause { "paused" } else { "resumed" }, &id[..8]);
                }
            }
        }
        Command::Remove {
            target,
            delete_data,
        } => {
            let list = api.list().await?;
            let ids = resolve(&list, target)?;
            if ids.len() > 1 {
                bail!("remove one torrent at a time");
            }
            api.remove(&ids[0], *delete_data).await?;
            println!(
                "removed {}{}",
                &ids[0][..8],
                if *delete_data { " and its files" } else { "" }
            );
        }
        Command::Status { json } => {
            let s = api.status().await?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                println!("Torrente {}", s.version);
                println!("I2P router     {:?} ({})", s.router, s.router_mode);
                println!(
                    "Kill switch    {}",
                    if s.kill_switch_engaged {
                        "BLOCKING all traffic (no I2P session)"
                    } else {
                        "armed"
                    }
                );
                println!(
                    "Tunnels        {} ({} hops, {} tunnels each way)",
                    s.tunnel_profile, s.hops.0, s.hops.1
                );
                println!("Identity       {}", s.identity);
                if let Some(a) = &s.address {
                    println!("Address        {a}");
                }
                println!(
                    "Transfer       down {}  up {}",
                    rate(s.down_rate),
                    rate(s.up_rate)
                );
                println!("Torrents       {} ({} active)", s.torrents, s.active);
                if let Some(e) = &s.router_error {
                    println!("\n{e}");
                }
            }
        }
        Command::Stop => {
            api.shutdown().await?;
            println!("Torrente stopped.");
        }
        Command::Daemon | Command::Doctor | Command::Update => unreachable!(),
    }
    Ok(())
}

/// Basic diagnosis (extended in a later phase).
pub async fn doctor(paths: &Paths, cfg: &Config, sam: Option<SocketAddr>) {
    let ok = |b: bool| if b { "ok  " } else { "FAIL" };
    println!("Torrente {} — diagnosis\n", env!("CARGO_PKG_VERSION"));
    println!(
        "[{}] configuration {}",
        ok(cfg.validate().is_ok()),
        paths.config_file().display()
    );
    println!("[info] data folder {}", paths.data_dir.display());
    let running = match torrente_core::ipc::IpcClient::connect(paths) {
        Ok(c) => c.status().await.ok(),
        Err(_) => None,
    };
    match &running {
        Some(s) => println!(
            "[info] Torrente is running: router {:?}, kill switch {}",
            s.router,
            if s.kill_switch_engaged {
                "BLOCKING"
            } else {
                "armed"
            }
        ),
        None => println!("[info] Torrente is not running"),
    }
    let mut rc = torrente_i2pd::RouterConfig::new(paths.router_dir());
    rc.binary = cfg.router.binary.clone();
    rc.sam_port = cfg.router.sam_port;
    let sam_cfg = match sam {
        Some(a) => torrente_sam::SamConfig {
            host: a.ip(),
            tcp_port: a.port(),
            ..torrente_sam::SamConfig::default()
        },
        None => rc.sam_config(),
    };
    if sam.is_none() {
        match torrente_i2pd::find_binary(&rc) {
            Ok(p) => println!("[ok  ] i2pd found: {}", p.display()),
            Err(e) => println!("[FAIL] {e}"),
        }
    }
    let up = torrente_i2pd::sam_available(&sam_cfg).await;
    println!(
        "[{}] SAM bridge on {}:{}",
        if up {
            "ok  "
        } else if running.is_none() {
            "info"
        } else {
            "FAIL"
        },
        sam_cfg.host,
        sam_cfg.tcp_port
    );
    if !up && running.is_some() {
        println!("\n{}", torrente_i2pd::sam_help(sam_cfg.tcp_port));
    }
    println!(
        "[info] tunnels: {:?} ({} hops); identity: {:?}; logs: {}",
        cfg.privacy.tunnel_profile,
        cfg.privacy.tunnel_shape().0,
        cfg.privacy.identity,
        if cfg.privacy.logs { "on" } else { "off" }
    );
    let trackers = cfg.bittorrent.trackers.len();
    println!("[ok  ] {trackers} I2P trackers configured, internet trackers are refused");
}

pub fn update() {
    println!(
        "Manual update checks arrive in a later version. Updates are never automatic; \
         when available, `torrente update` will download over Tor and verify a signature."
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use torrente_core::api::State;

    fn t(id: &str, name: &str) -> TorrentInfo {
        TorrentInfo {
            id: id.into(),
            name: name.into(),
            state: State::Paused,
            state_detail: None,
            size: 0,
            total_size: 0,
            have: 0,
            progress: 0.0,
            downloaded: 0,
            uploaded: 0,
            down_rate: 0,
            up_rate: 0,
            peers: 0,
            seeds: 0,
            known_peers: 0,
            eta_secs: None,
            ratio: 0.0,
            sequential: false,
            save_dir: Default::default(),
            private: false,
            added_at: 0,
            completed_at: None,
            down_limit: 0,
            up_limit: 0,
            files: 0,
            verdict: None,
        }
    }

    #[test]
    fn resolves_targets() {
        let list = vec![
            t("abcd1234ff", "Linux ISO"),
            t("abce9999ee", "Holiday photos"),
        ];
        assert_eq!(resolve(&list, "all").unwrap().len(), 2);
        assert_eq!(resolve(&list, "abcd").unwrap(), vec!["abcd1234ff"]);
        assert_eq!(resolve(&list, "photos").unwrap(), vec!["abce9999ee"]);
        assert!(resolve(&list, "abc").is_err(), "ambiguous");
        assert!(resolve(&list, "nothing").is_err());
    }
}
