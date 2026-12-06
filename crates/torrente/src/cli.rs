//! Command-line subcommands (talk to a running instance over the local IPC channel).

use std::net::SocketAddr;

use anyhow::{anyhow, bail, Result};
use torrente_core::api::{AddRequest, AddSource, Api, TorrentInfo};
use torrente_core::{Config, Paths};

use crate::{ApikeyCmd, Command, QuarantineCmd, ScanCmd};
use torrente_core::api::{QuarantineAction, QuarantineItem};
use torrente_core::scanning;
use torrente_scan::online::Service;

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
        Command::Quarantine { action, json } => quarantine(api, action.as_ref(), *json).await?,
        Command::Daemon
        | Command::Doctor
        | Command::Update
        | Command::Scan { .. }
        | Command::Apikey { .. } => unreachable!(),
    }
    Ok(())
}

fn pick<'a>(items: &'a [QuarantineItem], target: &str) -> Result<&'a QuarantineItem> {
    let t = target.to_lowercase();
    let hits: Vec<&QuarantineItem> = items
        .iter()
        .filter(|i| i.id == t || i.id.starts_with(&t) || i.name.to_lowercase().contains(&t))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => bail!("nothing in quarantine matches {target:?}"),
        _ => bail!("{target:?} matches several torrents: use more of the id"),
    }
}

fn confirm(question: &str) -> bool {
    use std::io::Write;
    print!("{question} Type yes to continue: ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok() && line.trim().eq_ignore_ascii_case("yes")
}

async fn quarantine(api: &dyn Api, action: Option<&QuarantineCmd>, json: bool) -> Result<()> {
    let items = api.quarantine().await?;
    let Some(action) = action else {
        if json {
            println!("{}", serde_json::to_string_pretty(&items)?);
            return Ok(());
        }
        if items.is_empty() {
            println!("Quarantine is empty.");
        }
        for i in &items {
            println!(
                "{}  {}  [{}]  → {}",
                &i.id[..8],
                i.name,
                i.status,
                i.destination
            );
            if let Some(n) = &i.note {
                println!("    note: {n}");
            }
            for f in &i.files {
                println!(
                    "    {:<10} {}  {}{}",
                    f.verdict.to_uppercase(),
                    f.path,
                    human(f.size),
                    f.detail
                        .as_deref()
                        .map(|d| format!("  — {d}"))
                        .unwrap_or_default()
                );
                for (e, v, d) in &f.engines {
                    if v != "clean" {
                        println!(
                            "               {e}: {v}{}",
                            d.as_deref().map(|d| format!(" ({d})")).unwrap_or_default()
                        );
                    }
                }
            }
        }
        return Ok(());
    };
    let (target, act) = match action {
        QuarantineCmd::Release { target, yes } => {
            let item = pick(&items, target)?;
            let bad: Vec<_> = item.files.iter().filter(|f| f.verdict != "clean").collect();
            for f in &bad {
                println!("{}: {}", f.path, f.verdict.to_uppercase());
            }
            if !yes && !confirm("Release it from quarantine despite the verdict?") {
                bail!("not released");
            }
            (&item.id, QuarantineAction::Release)
        }
        QuarantineCmd::Keep { target } => (&pick(&items, target)?.id, QuarantineAction::Keep),
        QuarantineCmd::Delete { target } => (&pick(&items, target)?.id, QuarantineAction::Delete),
    };
    api.quarantine_act(target, act).await?;
    println!("Done.");
    Ok(())
}

fn service(name: &str) -> Result<Service> {
    Service::from_id(&name.to_lowercase().replace('-', "_")).ok_or_else(|| {
        anyhow!(
            "unknown service {name:?}: virustotal, malwarebazaar, hybrid-analysis or metadefender"
        )
    })
}

fn engine_mut(cfg: &mut Config, s: Service) -> &mut torrente_core::config::EngineConfig {
    match s {
        Service::VirusTotal => &mut cfg.scan.virustotal,
        Service::MalwareBazaar => &mut cfg.scan.malwarebazaar,
        Service::HybridAnalysis => &mut cfg.scan.hybrid_analysis,
        Service::MetaDefender => &mut cfg.scan.metadefender,
    }
}

pub async fn scan(paths: &Paths, mut cfg: Config, action: &ScanCmd) -> Result<()> {
    let restart = "Restart Torrente (if it is running) for the change to take effect.";
    match action {
        ScanCmd::Show => {
            println!("File-type checks   always on (no network)");
            let clam = if !cfg.scan.clamav {
                "disabled".to_owned()
            } else {
                match torrente_scan::clamav::ClamAv::detect().await {
                    Some(c) => format!("on ({:?})", c.access()),
                    None => format!("not found — {}", torrente_scan::clamav::install_hint()),
                }
            };
            println!("ClamAV             {clam}");
            println!(
                "Online lookups go {}",
                if cfg.scan.direct_connection {
                    "DIRECT (your IP is visible to the services)"
                } else {
                    "through Tor"
                }
            );
            for s in Service::ALL {
                let e = scanning::engine_config(&cfg, s);
                let state = match (
                    e.enabled && e.disclosure_accepted,
                    scanning::api_key(s).is_some(),
                ) {
                    (false, _) => "off",
                    (true, true) => "on",
                    (true, false) => "on, but no API key",
                };
                println!(
                    "{:<18} {state}  ({} per minute)",
                    s.id(),
                    e.requests_per_minute
                );
            }
        }
        ScanCmd::Enable { service: name } => {
            let s = service(name)?;
            println!("{}\n", scanning::disclosure(s, cfg.scan.direct_connection));
            if !confirm(&format!("Enable {}?", s.name())) {
                bail!("not enabled");
            }
            let e = engine_mut(&mut cfg, s);
            e.enabled = true;
            e.disclosure_accepted = true;
            cfg.save(&paths.config_file())?;
            println!("{} enabled.", s.name());
            if scanning::api_key(s).is_none() {
                println!("Add its API key with: torrente apikey set {}", s.id());
            }
            println!("{restart}");
        }
        ScanCmd::Disable { service: name } => {
            let s = service(name)?;
            engine_mut(&mut cfg, s).enabled = false;
            cfg.save(&paths.config_file())?;
            println!("{} disabled. {restart}", s.name());
        }
    }
    Ok(())
}

pub fn apikey(action: &ApikeyCmd) -> Result<()> {
    match action {
        ApikeyCmd::Set { service: name } => {
            let s = service(name)?;
            println!("Get a key at {}", s.key_url());
            let key = rpassword::prompt_password(format!("{} API key: ", s.name()))?;
            scanning::set_api_key(s, &key).map_err(|e| anyhow!(e))?;
            println!("Stored in the system keyring.");
        }
        ApikeyCmd::Delete { service: name } => {
            let s = service(name)?;
            scanning::delete_api_key(s).map_err(|e| anyhow!(e))?;
            println!("Deleted.");
        }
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
    if cfg.scan.clamav {
        match torrente_scan::clamav::ClamAv::detect().await {
            Some(c) => println!("[ok  ] ClamAV: {:?}", c.access()),
            None => println!(
                "[warn] ClamAV not found: only file-type checks run on downloads.
       {}",
                torrente_scan::clamav::install_hint()
            ),
        }
    } else {
        println!("[info] ClamAV disabled in the configuration");
    }
    let online = scanning::online_services(cfg);
    if online.is_empty() {
        println!("[info] online hash lookups: none (enable with `torrente scan enable <service>`)");
    } else {
        for s in online {
            let key = scanning::api_key(s).is_some();
            println!(
                "[{}] {} lookups {}{}",
                if key { "ok  " } else { "FAIL" },
                s.name(),
                if cfg.scan.direct_connection {
                    "DIRECT (your IP is visible)"
                } else {
                    "via Tor"
                },
                if key {
                    ""
                } else {
                    ": no API key (torrente apikey set …)"
                }
            );
        }
    }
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
