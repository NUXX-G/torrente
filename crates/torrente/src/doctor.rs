//! `torrente doctor`: diagnoses common problems and proposes a fix for each. Read-only: it
//! never changes the configuration and never connects outside this computer.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use torrente_core::config::{RouterKind, TunnelProfile};
use torrente_core::scanning;
use torrente_core::{Config, Paths};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Info,
    Warn,
    Fail,
}

#[derive(Default)]
struct Report {
    fails: usize,
    warns: usize,
}

impl Report {
    fn line(&mut self, level: Level, text: impl AsRef<str>, fix: Option<String>) {
        let tag = match level {
            Level::Ok => "ok  ",
            Level::Info => "info",
            Level::Warn => {
                self.warns += 1;
                "warn"
            }
            Level::Fail => {
                self.fails += 1;
                "FAIL"
            }
        };
        println!("[{tag}] {}", text.as_ref());
        if let Some(f) = fix {
            for (i, l) in f.lines().enumerate() {
                println!("       {} {l}", if i == 0 { "→" } else { " " });
            }
        }
    }
    fn ok(&mut self, t: impl AsRef<str>) {
        self.line(Level::Ok, t, None)
    }
    fn info(&mut self, t: impl AsRef<str>) {
        self.line(Level::Info, t, None)
    }
    fn warn(&mut self, t: impl AsRef<str>, fix: impl Into<String>) {
        self.line(Level::Warn, t, Some(fix.into()))
    }
    fn fail(&mut self, t: impl AsRef<str>, fix: impl Into<String>) {
        self.line(Level::Fail, t, Some(fix.into()))
    }
}

/// Private folders/files: no access for other users (Unix modes; Windows profile ACLs).
fn private(r: &mut Report, what: &str, path: &Path, dir: bool) {
    let Ok(meta) = std::fs::metadata(path) else {
        if dir {
            r.info(format!(
                "{what} {} (created on first start)",
                path.display()
            ));
        }
        return;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            r.warn(
                format!(
                    "{what} {} is readable by other users ({mode:o})",
                    path.display()
                ),
                format!(
                    "chmod {} '{}'",
                    if dir { "700" } else { "600" },
                    path.display()
                ),
            );
            return;
        }
    }
    let _ = meta;
    r.ok(format!("{what} {}", path.display()));
}

/// Folder accepts new files; when it does not exist yet, its nearest existing parent must
/// (doctor creates nothing but a short-lived probe file).
fn writable(r: &mut Report, what: &str, dir: &Path) {
    let Some(base) = dir.ancestors().find(|a| a.is_dir()) else {
        r.fail(
            format!("{what} {}: no part of that path exists", dir.display()),
            "choose another folder in `torrente setup` or config.toml ([paths])",
        );
        return;
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let probe = base.join(format!(".torrente-doctor-{}-{nanos:x}", std::process::id()));
    // create_new: fails if anything (a symlink included) already sits at that name, so the
    // probe can never be redirected to overwrite another file.
    let res = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|f| {
            drop(f);
            std::fs::remove_file(&probe)
        });
    let note = if base == dir {
        ""
    } else {
        " (created on first use)"
    };
    match res {
        Ok(()) => r.ok(format!("{what} {} is writable{note}", dir.display())),
        Err(e) => r.fail(
            format!("{what} {}: cannot write in {}: {e}", dir.display(), base.display()),
            "choose another folder in `torrente setup` or config.toml ([paths]), or fix its permissions",
        ),
    }
}

/// Something listens on 127.0.0.1:`port` (SAM or not).
async fn port_in_use(port: u16) -> bool {
    tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .is_ok_and(|r| r.is_ok())
}

/// Returns false when something is broken (the process then exits with status 1).
pub async fn run(paths: &Paths, loaded: Result<Config, String>, sam: Option<SocketAddr>) -> bool {
    let mut r = Report::default();
    println!("Torrente {} — diagnosis\n", env!("CARGO_PKG_VERSION"));

    // Configuration.
    let cfg = match loaded {
        Ok(c) => match c.validate() {
            Ok(()) => {
                r.ok(format!("configuration {}", paths.config_file().display()));
                c
            }
            Err(e) => {
                r.fail(
                    format!("configuration: {e}"),
                    "fix that value in config.toml (or rename the file to get the defaults back)",
                );
                c
            }
        },
        Err(e) => {
            r.fail(
                format!("configuration {}: {e}", paths.config_file().display()),
                "fix the file, or rename it: Torrente writes the defaults on the next start. \
                 Checks below use the defaults.",
            );
            Config::default()
        }
    };

    // Files and folders.
    private(&mut r, "config folder", &paths.config_dir, true);
    private(&mut r, "data folder", &paths.data_dir, true);
    private(&mut r, "config file", &paths.config_file(), false);
    private(&mut r, "state database", &paths.state_db(), false);
    writable(&mut r, "download folder", &cfg.download_dir());
    writable(&mut r, "quarantine folder", &cfg.quarantine_dir(paths));

    // Is Torrente running?
    let running = match torrente_core::ipc::IpcClient::connect(paths) {
        Ok(c) => {
            use torrente_core::api::Api;
            c.status().await.ok()
        }
        Err(_) => None,
    };
    match &running {
        Some(s) if s.kill_switch_engaged => r.warn(
            format!(
                "Torrente is running, but the kill switch is BLOCKING traffic (router {:?})",
                s.router
            ),
            s.router_error.clone().unwrap_or_else(|| {
                "wait for I2P to connect; if it does not, see the router checks below".into()
            }),
        ),
        Some(s) => r.ok(format!(
            "Torrente is running: router {:?}, {} torrents, kill switch armed",
            s.router, s.torrents
        )),
        None => r.info("Torrente is not running"),
    }

    // Router and SAM.
    let mut rc = torrente_i2pd::RouterConfig::new(paths.router_dir());
    rc.binary = cfg.router.binary.clone();
    rc.sam_port = cfg.router.sam_port;
    rc.sam_udp_port = cfg.router.sam_udp_port;
    let sam_cfg = match sam {
        Some(a) => torrente_sam::SamConfig {
            host: a.ip(),
            tcp_port: a.port(),
            ..torrente_sam::SamConfig::default()
        },
        None => rc.sam_config(),
    };
    let sam_up = torrente_i2pd::sam_available(&sam_cfg).await;
    let standard = torrente_sam::SamConfig {
        tcp_port: torrente_tui::wizard::STANDARD_SAM_PORT,
        ..torrente_sam::SamConfig::default()
    };
    let other_router =
        sam_cfg.tcp_port != standard.tcp_port && torrente_i2pd::sam_available(&standard).await;
    if sam.is_none() && cfg.router.kind == RouterKind::Bundled {
        match torrente_i2pd::find_binary(&rc) {
            Ok(p) => r.ok(format!("bundled i2pd: {}", p.display())),
            Err(e) => r.fail(
                format!("bundled i2pd: {e}"),
                format!(
                    "{}\nWithout a router I2P stays stopped; torrents can still be moved to the \
                     normal network.{}",
                    install_hint(),
                    if other_router {
                        ".\nA router with SAM already runs on port 7656: `torrente setup` can use it."
                    } else {
                        ""
                    }
                ),
            ),
        }
    }
    let where_ = format!("{}:{}", sam_cfg.host, sam_cfg.tcp_port);
    if sam_up {
        r.ok(format!("SAM bridge answers on {where_}"));
    } else if port_in_use(sam_cfg.tcp_port).await && sam_cfg.host.is_loopback() {
        r.fail(
            format!(
                "port {} is used by a program that is not an I2P SAM bridge",
                sam_cfg.tcp_port
            ),
            "close that program or choose other ports (router.sam_port / router.sam_udp_port)",
        );
    } else if running.is_some() || cfg.router.kind == RouterKind::External || sam.is_some() {
        r.fail(
            format!("no SAM bridge on {where_}"),
            torrente_i2pd::sam_help(sam_cfg.tcp_port),
        );
    } else {
        r.info(format!(
            "SAM port {} is free (the bundled router starts with Torrente)",
            sam_cfg.tcp_port
        ));
    }

    // Privacy settings.
    let (hops, tunnels) = cfg.privacy.tunnel_shape();
    let shape = format!("{hops} hops, {tunnels} tunnels");
    match cfg.privacy.tunnel_profile {
        TunnelProfile::Fast => r.warn(
            format!("tunnel profile Fast ({shape}): faster, clearly less anonymous"),
            "use Max or Balanced unless speed matters more than anonymity (key t in the interface)",
        ),
        TunnelProfile::Custom if hops <= 1 => r.warn(
            format!("custom tunnels with {hops} hop(s): little or no anonymity"),
            "raise privacy.custom_tunnels hops to 2 or 3",
        ),
        p => r.ok(format!("tunnel profile {p:?} ({shape})")),
    }
    r.info(format!(
        "identity {:?}; state encryption {}",
        cfg.privacy.identity,
        if cfg.privacy.encrypt_state {
            "on"
        } else {
            "off"
        }
    ));
    if cfg.privacy.logs {
        r.warn(
            format!(
                "logs are on{} ({})",
                if cfg.privacy.debug_logs {
                    ", with debug detail"
                } else {
                    ""
                },
                paths.log_file().display()
            ),
            "turn privacy.logs off when you no longer need them, and delete the file",
        );
    } else {
        r.ok("no logs are written");
    }
    r.ok(format!(
        "{} I2P trackers configured; torrents on I2P use no internet tracker or peer",
        cfg.bittorrent.trackers.len()
    ));

    // The normal network (only for torrents the user moves there).
    clearnet(&mut r, &cfg, running.as_ref()).await;

    // Antimalware.
    if cfg.scan.clamav {
        match torrente_scan::clamav::ClamAv::detect().await {
            Some(c) => r.ok(format!("ClamAV: {:?}", c.access())),
            None => r.warn(
                "ClamAV not found: downloads only get file-type checks",
                torrente_scan::clamav::install_hint(),
            ),
        }
    } else {
        r.info("ClamAV disabled in the configuration");
    }
    let online = scanning::online_services(&cfg);
    if online.is_empty() {
        r.info("online hash lookups: none (optional: `torrente scan enable <service>`)");
    }
    for s in online {
        if scanning::api_key(s).is_none() {
            r.fail(
                format!("{} lookups are on but have no API key", s.name()),
                format!("torrente apikey set {}", s.id()),
            );
        } else if cfg.scan.direct_connection {
            r.warn(
                format!("{} lookups go DIRECT: the service sees your IP", s.name()),
                "set scan.direct_connection = false to send them through Tor",
            );
        } else {
            r.ok(format!("{} lookups via Tor", s.name()));
        }
    }

    // Remote control and updates.
    match (&cfg.remote.enabled, &cfg.remote.password_hash) {
        (false, _) => r.info("remote control off"),
        (true, None) => r.fail(
            "remote control is on but has no password",
            "torrente remote set-password",
        ),
        (true, Some(_)) => match running.as_ref().and_then(|s| s.remote.clone()) {
            Some(a) => r.ok(format!("remote control at http://{a}/ (I2P only)")),
            None => r.info("remote control on (I2P only; address shown once I2P is connected)"),
        },
    }
    match &cfg.update.i2p_mirror {
        Some(m) => r.info(format!("updates: manual, from the I2P mirror {m}")),
        None => r.info("updates: manual only (`torrente update`, over Tor)"),
    }

    println!();
    match (r.fails, r.warns) {
        (0, 0) => println!("Everything looks fine."),
        (0, w) => println!("No problems; {w} warning(s) above."),
        (f, w) => println!("{f} problem(s) and {w} warning(s): see the → lines for what to do."),
    }
    r.fails == 0
}

/// How to get i2pd on this system.
fn install_hint() -> &'static str {
    if cfg!(windows) {
        "install i2pd: `winget install PurpleI2P.i2pd` (or put i2pd.exe next to torrente.exe).\n\
         Windows Security may block it as a potentially unwanted app because it is a network \
         router: if you trust it, allow it in Windows Security > Virus & threat protection > \
         Protection history, then install again"
    } else {
        "put the i2pd executable next to torrente, set router.binary in config.toml, or install \
         i2pd from your package manager / https://i2pd.website"
    }
}

/// Checks of the normal network's route. Only local probes: a proxy elsewhere is not
/// contacted.
async fn clearnet(r: &mut Report, cfg: &Config, running: Option<&torrente_core::api::Status>) {
    use torrente_core::config::{ClearnetEncryption, ClearnetRoute};
    let c = &cfg.clearnet;
    if c.offer_after_secs == 0 {
        r.info("normal network: never offered (torrents move only with `n` or `torrente net`)");
    } else {
        r.ok(format!(
            "normal network: offered after {} s without peers on I2P, never used without asking",
            c.offer_after_secs
        ));
    }
    let bind = match c.bind_ip() {
        Ok(b) => b,
        Err(e) => {
            r.fail(
                format!("clearnet.bind_address: {e}"),
                "set it to your VPN's local address, or remove it",
            );
            return;
        }
    };
    match c.route {
        ClearnetRoute::Direct => match bind {
            Some(ip) => {
                if std::net::UdpSocket::bind((ip, 0)).is_ok() {
                    r.ok(format!(
                        "normal network: direct, only through {ip} (stops if it goes away)"
                    ));
                } else {
                    r.warn(
                        format!(
                            "normal network: {ip} is not on this computer now: its traffic is \
                             stopped (kill switch)"
                        ),
                        "connect the VPN that owns this address, or change clearnet.bind_address",
                    );
                }
            }
            None => {
                let used = running.is_some_and(|s| s.clearnet.torrents > 0);
                let what = "normal network: direct route, peers and trackers see your real IP \
                            (unless a VPN carries all your traffic)";
                let fix = "use a VPN and set clearnet.bind_address to its address, or set \
                           clearnet.route = \"proxy\" or \"tor\" (Settings screen: c)";
                if used {
                    r.warn(what, fix);
                } else {
                    r.info(format!("{what}; no torrent uses it now. To hide it: {fix}"));
                }
            }
        },
        ClearnetRoute::Proxy => match c.proxy_spec() {
            Ok(Some(p)) => {
                let local = p.addr.starts_with("127.") || p.addr.starts_with("localhost:");
                if local {
                    let up = tokio::time::timeout(
                        Duration::from_secs(2),
                        tokio::net::TcpStream::connect(&p.addr),
                    )
                    .await
                    .is_ok_and(|s| s.is_ok());
                    if up {
                        r.ok(format!("normal network: through the proxy {}", p.addr));
                    } else {
                        r.warn(
                            format!(
                                "normal network: the proxy {} does not answer: its traffic is \
                                 stopped (kill switch)",
                                p.addr
                            ),
                            "start the proxy, or change clearnet.proxy",
                        );
                    }
                } else {
                    r.ok(format!(
                        "normal network: through the proxy {} (not contacted here)",
                        p.addr
                    ));
                }
            }
            Ok(None) => r.fail(
                "clearnet.route = \"proxy\" but clearnet.proxy is empty",
                "set clearnet.proxy (host:port), or press x on the Settings screen",
            ),
            Err(e) => r.fail(format!("clearnet.proxy: {e}"), "fix clearnet.proxy"),
        },
        ClearnetRoute::Tor => {
            r.ok("normal network: through Tor (slow; no incoming connections, DHT or UDP trackers)")
        }
    }
    match c.encryption {
        ClearnetEncryption::Prefer => {
            r.ok("normal network: encrypted connections preferred (plain only if the peer can't)")
        }
        ClearnetEncryption::Require => r.ok("normal network: encrypted connections only"),
    }
    if c.allow_local_peers {
        r.warn(
            "clearnet.allow_local_peers is on: peers and trackers on your local network are allowed",
            "turn it off unless you test with a local swarm",
        );
    }
    if let Some(s) = running {
        let n = &s.clearnet;
        if n.active {
            r.info(format!(
                "normal network open now for {} torrent(s){}",
                n.torrents,
                n.listen_port
                    .map(|p| format!(", listening on port {p}"))
                    .unwrap_or_default()
            ));
        } else {
            r.info("normal network closed now (no torrent uses it): no port is open for it");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_folders_without_creating_them() {
        let d = tempfile::tempdir().unwrap();
        let missing = d.path().join("a").join("b");
        let mut r = Report::default();
        writable(&mut r, "download folder", &missing);
        assert_eq!(r.fails, 0);
        assert!(
            !d.path().join("a").exists(),
            "doctor must not create folders"
        );
        assert_eq!(
            std::fs::read_dir(d.path()).unwrap().count(),
            0,
            "probe removed"
        );
    }
}
