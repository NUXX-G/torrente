//! Command-line subcommands (talk to a running instance over the local IPC channel).

use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use torrente_core::api::{
    clean, AddRequest, AddSource, Api, ClearnetStatus, Net, State, TorrentInfo,
};
use torrente_core::{Config, Paths};

use crate::{ApikeyCmd, Command, QuarantineCmd, RemoteCmd, RssCmd, ScanCmd, ScheduleCmd};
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

/// "1,3-5" → [0, 2, 3, 4] (numbers start at 1, as `torrente files` shows them).
fn parse_list(s: &str) -> Result<Vec<usize>> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let a: usize = a
            .trim()
            .parse()
            .map_err(|_| anyhow!("bad file number {part:?}"))?;
        let b: usize = b
            .trim()
            .parse()
            .map_err(|_| anyhow!("bad file number {part:?}"))?;
        if a == 0 || b < a || b - a > 100_000 {
            bail!("bad file range {part:?} (files are numbered from 1)");
        }
        out.extend(a - 1..b);
    }
    if out.is_empty() {
        bail!("--only needs at least one file number");
    }
    Ok(out)
}

/// Waits for the list of files (magnets fetch it first) and starts the chosen ones.
async fn choose(api: &dyn Api, id: &str, only: &[usize]) -> Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
    let files = loop {
        let d = api.detail(id).await?;
        if !d.files.is_empty() {
            break d.files;
        }
        if std::time::Instant::now() > deadline {
            bail!("the list of files did not arrive; choose them later in the interface");
        }
        eprintln!("waiting for the list of files…");
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    };
    if let Some(bad) = only.iter().find(|&&i| i >= files.len()) {
        bail!(
            "file {} does not exist (the torrent has {}); it waits for the choice",
            bad + 1,
            files.len()
        );
    }
    let wanted: Vec<bool> = (0..files.len()).map(|i| only.contains(&i)).collect();
    api.choose_files(id, wanted).await?;
    for &i in only {
        println!("  {}  {}", i + 1, files[i].path.display());
    }
    Ok(())
}

/// What the normal network's route shows of the user.
fn route_note(c: &ClearnetStatus) -> String {
    match c.route.as_str() {
        "proxy" => format!(
            "Route: proxy {} (peers see the proxy's address).",
            c.proxy.as_deref().unwrap_or("?")
        ),
        "tor" => "Route: Tor (your IP stays hidden; slow, no incoming connections).".into(),
        _ => match &c.bind_address {
            Some(b) => format!("Route: direct, only through {b} (traffic stops if it goes away)."),
            None => "Route: direct. Peers and trackers see your real IP: use a VPN, or set \
                     [clearnet] route = \"proxy\" or \"tor\"."
                .into(),
        },
    }
}

/// "2 min" style for the time without peers.
fn mins(secs: u64) -> String {
    if secs < 120 {
        format!("{secs} s")
    } else {
        format!("{} min", secs / 60)
    }
}

pub async fn command(api: &dyn Api, cmd: &Command) -> Result<()> {
    match cmd {
        Command::Add {
            sources,
            dir,
            paused,
            sequential,
            clear,
            only,
        } => {
            let only = only.as_deref().map(parse_list).transpose()?;
            if only.is_some() && sources.len() > 1 {
                bail!("--only applies to one torrent at a time");
            }
            for s in sources {
                let source = if s.starts_with("magnet:") {
                    AddSource::Magnet(s.clone())
                } else if s.starts_with("http://") || s.starts_with("https://") {
                    // Fetched by the service over I2P; internet addresses are refused there.
                    AddSource::Link(s.clone())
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
                        choose_files: only.is_some(),
                        network: if *clear { Net::Clear } else { Net::I2p },
                    })
                    .await?;
                println!("added {id}");
                if let Some(only) = &only {
                    choose(api, &id, only).await?;
                }
            }
        }
        Command::Files { target } => {
            let list = api.list().await?;
            let ids = resolve(&list, target)?;
            if ids.len() > 1 {
                bail!("one torrent at a time");
            }
            let d = api.detail(&ids[0]).await?;
            if d.files.is_empty() {
                println!("The list of files is not known yet (fetching the metadata).");
            }
            for (i, f) in d.files.iter().enumerate() {
                println!(
                    "{:>4}  {:>10}  {:<6} {}",
                    i + 1,
                    human(f.size),
                    format!("{:?}", f.priority).to_lowercase(),
                    f.path.display()
                );
            }
            if d.info.awaiting_files {
                println!(
                    "\nThis torrent waits for the choice of its files: choose them in the \
                     interface (Enter on it), or `torrente resume` to download everything."
                );
            }
        }
        Command::Net { target, network } => {
            let net: Net = network.parse().map_err(|e: String| anyhow!(e))?;
            let list = api.list().await?;
            for id in resolve(&list, target)? {
                api.set_network(&id, net).await?;
                println!(
                    "{} now on {}",
                    &id[..8],
                    match net {
                        Net::I2p => "I2P",
                        Net::Clear => "the normal network",
                    }
                );
            }
            if net == Net::Clear {
                let c = api.status().await?.clearnet;
                println!("{}", route_note(&c));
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
                    "{:<10} {:<12} {:>7} {:>10} {:>12} {:>12} {:>6} {:<6}  NAME",
                    "ID", "STATE", "DONE", "SIZE", "DOWN", "UP", "PEERS", "NET"
                );
                let offer = api
                    .status()
                    .await
                    .map_or(60, |s| s.clearnet.offer_after_secs);
                let mut lonely = Vec::new();
                for t in list {
                    println!(
                        "{:<10} {:<12} {:>6.1}% {:>10} {:>12} {:>12} {:>6} {:<6}  {}",
                        &t.id[..8],
                        match t.state {
                            _ if t.awaiting_files => "choose files".to_owned(),
                            State::FetchingMetadata => "metadata".to_owned(),
                            s => format!("{s:?}").to_lowercase(),
                        },
                        t.progress * 100.0,
                        human(t.size),
                        rate(t.down_rate),
                        rate(t.up_rate),
                        t.peers,
                        match t.network {
                            Net::I2p => "i2p",
                            Net::Clear => "clear",
                        },
                        t.name
                    );
                    if t.network == Net::I2p
                        && offer > 0
                        && t.no_peers_secs.is_some_and(|s| s >= offer)
                    {
                        lonely.push((t.id.clone(), t.no_peers_secs.unwrap_or(0)));
                    }
                }
                for (id, secs) in lonely {
                    println!(
                        "\nNobody found on I2P for {} for {}. I2P is small: `torrente net {} clear` \
                         moves it to the normal network.",
                        &id[..8],
                        mins(secs),
                        &id[..8]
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
                let c = &s.clearnet;
                let route = match (c.route.as_str(), &c.bind_address) {
                    ("direct", Some(b)) => format!("direct via {b}"),
                    ("direct", None) => "direct, IP visible".to_owned(),
                    (r, _) => r.to_owned(),
                };
                println!(
                    "Normal network {}",
                    if !c.active {
                        format!("closed ({route}; {} torrents use it)", c.torrents)
                    } else if !c.online {
                        format!("BLOCKING its traffic ({route}: route down)")
                    } else {
                        match c.listen_port {
                            Some(p) => format!("open ({route}, port {p})"),
                            None => format!("open ({route}, no incoming connections)"),
                        }
                    }
                );
                if let Some(e) = &c.error {
                    println!("               {e}");
                }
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
        Command::Search {
            query,
            add,
            dir,
            json,
        } => search(api, &query.join(" "), *add, dir.as_deref(), *json).await?,
        Command::Rss { action, json } => rss(api, action.as_ref(), *json).await?,
        Command::Schedule { action, json } => schedule(api, action.as_ref(), *json).await?,
        Command::Daemon
        | Command::Doctor
        | Command::Update { .. }
        | Command::Scan { .. }
        | Command::Remote { .. }
        | Command::Setup
        | Command::Apikey { .. } => unreachable!(),
    }
    Ok(())
}

async fn search(
    api: &dyn Api,
    query: &str,
    add: Option<usize>,
    dir: Option<&std::path::Path>,
    json: bool,
) -> Result<()> {
    let out = api.search(query).await?;
    for (source, e) in &out.errors {
        eprintln!("{}: {}", clean(source), clean(e));
    }
    if let Some(n) = add {
        let r = n
            .checked_sub(1)
            .and_then(|i| out.results.get(i))
            .ok_or_else(|| anyhow!("there is no result number {n}"))?;
        let id = api
            .add(AddRequest {
                source: AddSource::Link(r.link.clone()),
                save_dir: dir.map(|d| std::path::absolute(d).unwrap_or(d.into())),
                paused: false,
                sequential: None,
                choose_files: false,
                network: Default::default(),
            })
            .await?;
        println!("added {id}: {}", clean(&r.title));
        return Ok(());
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    if out.results.is_empty() {
        println!("No results.");
    }
    for (i, r) in out.results.iter().enumerate() {
        let size = r.size.map(human).unwrap_or_else(|| "?".into());
        println!(
            "{:>3}. {}  [{}] {}  ({})",
            i + 1,
            clean(&r.title),
            clean(r.category.as_deref().unwrap_or("-")),
            size,
            clean(&r.source)
        );
    }
    if !out.results.is_empty() {
        println!("\nAdd one with: torrente search {query} --add N");
    }
    Ok(())
}

async fn rss(api: &dyn Api, action: Option<&RssCmd>, json: bool) -> Result<()> {
    use torrente_core::api::{RssFeed, RssRule};
    let feeds = api.rss().await?;
    let find = |url: &str| -> Result<RssFeed> {
        feeds
            .iter()
            .find(|f| f.feed.url == url)
            .map(|f| f.feed.clone())
            .ok_or_else(|| anyhow!("no feed {url}"))
    };
    match action {
        None if json => println!("{}", serde_json::to_string_pretty(&feeds)?),
        None => {
            if feeds.is_empty() {
                println!("No feeds. Add one with: torrente rss add http://<site>.i2p/rss --include \"words\"");
            }
            for f in &feeds {
                let state = if f.feed.enabled { "" } else { " (disabled)" };
                println!(
                    "{}{state}  every {} min",
                    f.feed.url, f.feed.interval_minutes
                );
                for r in &f.feed.rules {
                    let kind = if r.regex { "regex" } else { "words" };
                    println!(
                        "  rule: include {kind} {:?}  exclude {:?}{}",
                        r.include,
                        r.exclude,
                        r.download_dir
                            .as_ref()
                            .map(|d| format!("  → {}", d.display()))
                            .unwrap_or_default()
                    );
                }
                match (&f.error, f.checked_secs_ago) {
                    (Some(e), _) => println!("  error: {}", clean(e)),
                    (None, Some(s)) => println!("  checked {s} s ago, {} items", f.items.len()),
                    (None, None) => println!("  not checked yet"),
                }
                for e in f.items.iter().take(10) {
                    let mark = if e.downloaded { "↓" } else { " " };
                    println!("   {mark} {}", clean(&e.item.title));
                }
            }
        }
        Some(RssCmd::Add {
            url,
            include,
            exclude,
            regex,
            dir,
            sequential,
            interval,
        }) => {
            let rules = match include {
                Some(i) => vec![RssRule {
                    name: i.clone(),
                    include: i.clone(),
                    exclude: exclude.clone(),
                    regex: *regex,
                    download_dir: dir
                        .as_ref()
                        .map(|d| std::path::absolute(d).unwrap_or(d.clone())),
                    sequential: *sequential,
                }],
                None => Vec::new(),
            };
            api.rss_set_feed(RssFeed {
                url: url.clone(),
                enabled: true,
                interval_minutes: *interval,
                rules,
            })
            .await?;
            println!(
                "Feed saved; it is checked now. Only items published from now on are downloaded."
            );
        }
        Some(RssCmd::Remove { url }) => {
            api.rss_remove_feed(url).await?;
            println!("Feed removed.");
        }
        Some(RssCmd::Check { url }) => {
            api.rss_check(url.clone()).await?;
            println!("Checking; see the result with `torrente rss`.");
        }
        Some(RssCmd::Disable { url }) | Some(RssCmd::Enable { url }) => {
            let mut f = find(url)?;
            f.enabled = matches!(action, Some(RssCmd::Enable { .. }));
            api.rss_set_feed(f).await?;
            println!("Done.");
        }
    }
    Ok(())
}

/// "1-5", "6,7", "1,3-4" → days 1..=7.
fn parse_days(s: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b): (u8, u8) = (a.trim().parse()?, b.trim().parse()?);
        if !(1..=7).contains(&a) || !(1..=7).contains(&b) || a > b {
            bail!("days go from 1 (Monday) to 7 (Sunday): {part:?}");
        }
        out.extend(a..=b);
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

async fn schedule(api: &dyn Api, action: Option<&ScheduleCmd>, json: bool) -> Result<()> {
    use torrente_core::api::{ScheduleAction, ScheduleRule};
    let st = api.schedule().await?;
    let mut cfg = st.config.clone();
    match action {
        None if json => println!("{}", serde_json::to_string_pretty(&st)?),
        None => {
            println!("Schedule {}", if cfg.enabled { "on" } else { "off" });
            if cfg.rules.is_empty() {
                println!("No rules. Example: torrente schedule add 01:00 08:00 --down 0 --up 0");
            }
            const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            for (i, r) in cfg.rules.iter().enumerate() {
                let days = if r.days.is_empty() {
                    "every day".to_owned()
                } else {
                    r.days
                        .iter()
                        .filter_map(|d| DAYS.get(usize::from(*d).wrapping_sub(1)))
                        .copied()
                        .collect::<Vec<_>>()
                        .join(",")
                };
                let what = match r.action {
                    ScheduleAction::Pause => "pause everything".to_owned(),
                    ScheduleAction::Limit => {
                        let k = |v: u32| {
                            if v == 0 {
                                "∞".to_owned()
                            } else {
                                format!("{v}")
                            }
                        };
                        format!("limit ↓{} ↑{} KiB/s", k(r.download_kbps), k(r.upload_kbps))
                    }
                };
                let now = if st.active == Some(i) {
                    "  ← now"
                } else {
                    ""
                };
                println!("{:>3}. {}–{} {days}: {what}{now}", i + 1, r.start, r.end);
            }
            return Ok(());
        }
        Some(ScheduleCmd::On) => cfg.enabled = true,
        Some(ScheduleCmd::Off) => cfg.enabled = false,
        Some(ScheduleCmd::Add {
            start,
            end,
            days,
            pause,
            down,
            up,
        }) => {
            cfg.rules.push(ScheduleRule {
                days: days
                    .as_deref()
                    .map(parse_days)
                    .transpose()?
                    .unwrap_or_default(),
                start: start.clone(),
                end: end.clone(),
                action: if *pause {
                    ScheduleAction::Pause
                } else {
                    ScheduleAction::Limit
                },
                download_kbps: *down,
                upload_kbps: *up,
            });
            cfg.enabled = true;
        }
        Some(ScheduleCmd::Remove { number }) => {
            if *number == 0 || *number > cfg.rules.len() {
                bail!("there is no rule number {number}");
            }
            cfg.rules.remove(number - 1);
        }
        Some(ScheduleCmd::Clear) => cfg.rules.clear(),
    }
    api.set_schedule(cfg).await?;
    println!("Schedule saved.");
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

/// `torrente remote`: talks to the running instance, or edits the configuration.
pub async fn remote(paths: &Paths, mut cfg: Config, action: Option<&RemoteCmd>) -> Result<()> {
    use torrente_core::api::RemoteChange;
    let running = match torrente_core::ipc::IpcClient::connect(paths) {
        Ok(c) if c.status().await.is_ok() => Some(c),
        _ => None,
    };
    let change = match action {
        None | Some(RemoteCmd::Show) => {
            let address = match &running {
                Some(c) => c.status().await.ok().and_then(|s| s.remote),
                None => None,
            };
            println!(
                "Remote control  {}",
                if cfg.remote.enabled {
                    "enabled"
                } else {
                    "disabled"
                }
            );
            println!(
                "Password        {}",
                if cfg.remote.password_hash.is_some() {
                    "set (Argon2id)"
                } else {
                    "not set — torrente remote set-password"
                }
            );
            println!(
                "Address         {}",
                if cfg.remote.persistent_address {
                    "kept across restarts"
                } else {
                    "new on every start"
                }
            );
            match (address, cfg.remote.enabled, &running) {
                (Some(a), _, _) => {
                    println!("\nOpen http://{a}/ in an I2P browser (phone or desktop).")
                }
                (None, true, Some(_)) => {
                    println!("\nStarting: the address appears once I2P is connected.")
                }
                (None, true, None) => println!("\nStart Torrente to serve it."),
                _ => {}
            }
            println!(
                "Failed logins: {} per client, {} in total, per 15 minutes.",
                cfg.remote.max_attempts.clamp(1, 100),
                cfg.remote.max_attempts.clamp(1, 100) * 4
            );
            return Ok(());
        }
        Some(RemoteCmd::SetPassword) => {
            println!(
                "At least {} characters. Several random words are easy to type on a phone and \
                 hard to guess.",
                torrente_remote::auth::MIN_PASSWORD_CHARS
            );
            let pw = rpassword::prompt_password("New remote password: ")?;
            if let Some(why) = torrente_remote::auth::weak(&pw) {
                bail!("{why}");
            }
            let again = rpassword::prompt_password("Repeat it: ")?;
            if again != pw {
                bail!("the passwords do not match");
            }
            let hash = tokio::task::spawn_blocking(move || torrente_remote::auth::hash(&pw))
                .await?
                .map_err(|e| anyhow!(e))?;
            RemoteChange {
                password_hash: Some(hash),
                ..RemoteChange::default()
            }
        }
        Some(RemoteCmd::Enable) => {
            if cfg.remote.password_hash.is_none() {
                bail!("set a password first: torrente remote set-password");
            }
            println!(
                "The remote control is served only inside I2P, at an address of its own (never \
                 on your IP or local network). Whoever knows that address AND the password can \
                 control Torrente."
            );
            RemoteChange {
                enabled: Some(true),
                ..RemoteChange::default()
            }
        }
        Some(RemoteCmd::Disable) => RemoteChange {
            enabled: Some(false),
            ..RemoteChange::default()
        },
        Some(RemoteCmd::KeepAddress { state }) => RemoteChange {
            persistent_address: Some(state == "on"),
            ..RemoteChange::default()
        },
        Some(RemoteCmd::NewAddress) => RemoteChange {
            regenerate_address: true,
            ..RemoteChange::default()
        },
    };
    match running {
        Some(c) => c.set_remote(change).await?,
        None => {
            if change.regenerate_address {
                bail!("start Torrente (`torrente daemon`) and run this again");
            }
            if let Some(e) = change.enabled {
                cfg.remote.enabled = e;
            }
            if let Some(h) = change.password_hash {
                cfg.remote.password_hash = Some(h);
            }
            if let Some(p) = change.persistent_address {
                cfg.remote.persistent_address = p;
            }
            cfg.save(&paths.config_file())?;
        }
    }
    println!("Saved.");
    Ok(())
}

/// `torrente update`: only when the user runs it; Tor (or the `.i2p` mirror), signature
/// and checksum verified before anything is replaced.
pub async fn update(
    paths: &Paths,
    cfg: &Config,
    check_only: bool,
    yes: bool,
    force: bool,
) -> Result<()> {
    use torrente_core::update::{self, Check, Fetcher, Version};
    if update::REPOSITORY.contains('<') {
        bail!(
            "this build has no release repository configured; update it the way you installed it"
        );
    }
    let exe = std::env::current_exe().context("cannot find the running executable")?;
    let exe = exe.canonicalize().unwrap_or(exe);
    if !check_only && !force {
        if let Some(m) = update::managed_by(&exe) {
            bail!("Torrente was installed with {m}: update it that way (or pass --force)");
        }
    }
    let web;
    let fetcher: Box<dyn Fetcher> = match &cfg.update.i2p_mirror {
        Some(mirror) => {
            let sam = torrente_sam::SamConfig {
                tcp_port: cfg.router.sam_port,
                udp_port: cfg.router.sam_udp_port,
                ..torrente_sam::SamConfig::default()
            };
            if !torrente_i2pd::sam_available(&sam).await {
                bail!(
                    "the update mirror is on I2P and no router answers on port {}: start                      Torrente first (or remove update.i2p_mirror to use Tor)",
                    sam.tcp_port
                );
            }
            let w = Arc::new(torrente_core::web::SamWeb::new());
            w.enable(sam, torrente_core::service::tunnel_settings(cfg));
            web = Some(w.clone());
            Box::new(update::MirrorFetcher {
                web: w,
                base: mirror.clone(),
            })
        }
        None => {
            web = None;
            Box::new(update::TorFetcher {
                tor: torrente_tor::Tor::new(paths.tor_dir()),
                repository: update::REPOSITORY.to_owned(),
            })
        }
    };
    let current = Version::current();
    println!(
        "Torrente {current}. Checking for updates via {}…",
        fetcher.describe()
    );
    println!("(This can take a minute: the connection is anonymous.)");
    let result: Result<()> = async {
        match update::check(fetcher.as_ref(), update::RELEASE_PUBLIC_KEY, current)
            .await
            .map_err(|e| anyhow!(e))?
        {
            Check::UpToDate(latest) => {
                println!("Up to date (latest signed release: {latest}).");
                Ok(())
            }
            Check::Available {
                version,
                asset,
                sha256,
            } => {
                println!("Version {version} is available (signature verified).");
                if check_only {
                    println!("Run `torrente update` to install it.");
                    return Ok(());
                }
                if !yes && !confirm(&format!("Download and install {version}?")) {
                    println!("Nothing changed.");
                    return Ok(());
                }
                println!("Downloading {asset}…");
                let bytes = update::download(fetcher.as_ref(), &asset, &sha256)
                    .await
                    .map_err(|e| anyhow!(e))?;
                println!("SHA-256 matches the signed list. Installing…");
                update::replace_executable(&exe, &bytes)
                    .with_context(|| format!("replacing {}", exe.display()))?;
                println!("Updated to {version}. Restart Torrente (if it is running) to use it.");
                Ok(())
            }
        }
    }
    .await;
    if let Some(w) = web {
        w.disable().await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use torrente_core::api::State;

    #[test]
    fn file_lists() {
        assert_eq!(parse_list("1,3-5").unwrap(), vec![0, 2, 3, 4]);
        assert_eq!(parse_list(" 2 ").unwrap(), vec![1]);
        assert!(parse_list("0").is_err());
        assert!(parse_list("4-2").is_err());
        assert!(parse_list("").is_err());
        assert!(parse_list("a").is_err());
        assert!("clear".parse::<Net>().is_ok() && "tor".parse::<Net>().is_err());
    }

    #[test]
    fn schedule_days() {
        assert_eq!(parse_days("1-5").unwrap(), vec![1, 2, 3, 4, 5]);
        assert_eq!(parse_days("7,6, 6").unwrap(), vec![6, 7]);
        assert!(parse_days("0").is_err());
        assert!(parse_days("5-2").is_err());
        assert!(parse_days("mon").is_err());
    }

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
            awaiting_files: false,
            no_peers_secs: None,
            network: Default::default(),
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
