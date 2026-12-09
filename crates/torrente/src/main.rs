//! `torrente`: private BitTorrent client that runs exclusively over I2P.
#![forbid(unsafe_code)]

mod cli;
mod doctor;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use torrente_core::api::Api;
use torrente_core::crypto::{prepare_state, CryptoError, PasswordPrompt};
use torrente_core::ipc::{self, IpcClient};
use torrente_core::service::{self, Service, ServiceOptions};
use torrente_core::{Config, Paths};

#[derive(Parser, Debug)]
#[command(
    name = "torrente",
    version,
    about = "BitTorrent over I2P only. Opens the interface when run without a command."
)]
pub struct Cli {
    /// Use a running I2P router's SAM bridge (host:port) instead of the bundled i2pd.
    #[arg(long, global = true, value_name = "HOST:PORT")]
    sam: Option<SocketAddr>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Run without interface, in this terminal, until Ctrl+C or `torrente stop`.
    Daemon,
    /// Add magnet links, .torrent files or .torrent addresses on .i2p. Torrents start on
    /// I2P unless --clear is given.
    Add {
        #[arg(required = true)]
        sources: Vec<String>,
        /// Folder for the downloaded data.
        #[arg(long, short)]
        dir: Option<std::path::PathBuf>,
        /// Add paused.
        #[arg(long)]
        paused: bool,
        /// Start on the normal network instead of I2P (peers and trackers see your IP, or
        /// your proxy's, or a Tor exit's: see [clearnet] in the configuration).
        #[arg(long)]
        clear: bool,
        /// Download only these files (numbers as in `torrente files`, e.g. 1,3-5).
        #[arg(long, value_name = "LIST")]
        only: Option<String>,
        /// Download pieces in order (to play while downloading).
        #[arg(long)]
        sequential: bool,
    },
    /// List torrents.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Pause torrents (id, id prefix, part of the name, or "all").
    Pause { targets: Vec<String> },
    /// Resume torrents (id, id prefix, part of the name, or "all").
    Resume { targets: Vec<String> },
    /// The files of a torrent, numbered.
    Files { target: String },
    /// Move a torrent to a network: i2p, or clear (the normal network).
    Net { target: String, network: String },
    /// Remove a torrent from the list.
    Remove {
        target: String,
        /// Also delete the downloaded files.
        #[arg(long)]
        delete_data: bool,
    },
    /// Router, kill switch and transfer status.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Stop the running instance (daemon or interface).
    Stop,
    /// Torrents in quarantine and their antimalware verdicts; release, keep or delete them.
    Quarantine {
        #[command(subcommand)]
        action: Option<QuarantineCmd>,
        #[arg(long)]
        json: bool,
    },
    /// Online antimalware lookups (hashes only, over Tor): enable, disable, show.
    Scan {
        #[command(subcommand)]
        action: ScanCmd,
    },
    /// Store or delete an online service's API key (kept in the system keyring).
    Apikey {
        #[command(subcommand)]
        action: ApikeyCmd,
    },
    /// Search the configured .i2p sources (postman's feed by default).
    Search {
        #[arg(required = true)]
        query: Vec<String>,
        /// Add result number N (as listed) instead of printing the results.
        #[arg(long)]
        add: Option<usize>,
        /// Folder for the downloaded data (with --add).
        #[arg(long, short)]
        dir: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// RSS feeds (.i2p only) and their download rules.
    Rss {
        #[command(subcommand)]
        action: Option<RssCmd>,
        #[arg(long)]
        json: bool,
    },
    /// Time-based speed limits and pauses.
    Schedule {
        #[command(subcommand)]
        action: Option<ScheduleCmd>,
        #[arg(long)]
        json: bool,
    },
    /// Remote control over I2P (off by default): show, set-password, enable, disable…
    Remote {
        #[command(subcommand)]
        action: Option<RemoteCmd>,
    },
    /// Run the first-start assistant again (router, download folder, tunnel profile).
    Setup,
    /// Diagnose the installation and the I2P connection.
    Doctor,
    /// Check for a new version and install it (never automatic). Downloads over Tor (or the
    /// configured .i2p mirror) and verifies the minisign signature and SHA-256 first.
    Update {
        /// Only tell whether a new version exists.
        #[arg(long)]
        check: bool,
        /// Do not ask before installing.
        #[arg(long, short)]
        yes: bool,
        /// Replace the binary even if a package manager installed it.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum QuarantineCmd {
    /// Move to its destination despite the verdict (asks for confirmation).
    Release {
        target: String,
        /// Do not ask: I have read the verdict and accept the risk.
        #[arg(long)]
        yes: bool,
    },
    /// Keep it in quarantine and stop the alert.
    Keep { target: String },
    /// Remove the torrent and delete its files.
    Delete { target: String },
}

#[derive(Subcommand, Debug)]
pub enum RssCmd {
    /// Add a feed (or replace the one with this address) with one download rule.
    Add {
        url: String,
        /// Download items whose title contains these words (all of them). Empty = none
        /// downloaded automatically: the feed is only shown.
        #[arg(long)]
        include: Option<String>,
        /// Skip items whose title contains these words.
        #[arg(long, default_value = "")]
        exclude: String,
        /// --include and --exclude are regular expressions.
        #[arg(long)]
        regex: bool,
        #[arg(long, short)]
        dir: Option<std::path::PathBuf>,
        #[arg(long)]
        sequential: bool,
        /// Minutes between checks (at least 10; a random ±25 % is added).
        #[arg(long, default_value_t = 30)]
        interval: u32,
    },
    /// Remove a feed.
    Remove { url: String },
    /// Check one feed, or all of them, now.
    Check { url: Option<String> },
    /// Stop checking a feed.
    Disable { url: String },
    /// Check a feed again.
    Enable { url: String },
}

#[derive(Subcommand, Debug)]
pub enum ScheduleCmd {
    /// Turn the schedule on.
    On,
    /// Turn the schedule off (normal limits, paused torrents resumed).
    Off,
    /// Add a rule. Times are local, HH:MM; an end before the start runs overnight.
    Add {
        start: String,
        end: String,
        /// Days: 1 (Monday) … 7 (Sunday), e.g. "1-5" or "6,7". Default: every day.
        #[arg(long)]
        days: Option<String>,
        /// Pause everything instead of limiting.
        #[arg(long)]
        pause: bool,
        /// Download limit in KiB/s (0 = unlimited).
        #[arg(long, default_value_t = 0)]
        down: u32,
        /// Upload limit in KiB/s (0 = unlimited).
        #[arg(long, default_value_t = 0)]
        up: u32,
    },
    /// Remove rule number N (as listed).
    Remove { number: usize },
    /// Remove every rule.
    Clear,
}

#[derive(Subcommand, Debug)]
pub enum RemoteCmd {
    /// Address and settings.
    Show,
    /// Choose the password (Argon2id; asked twice, never echoed). Logs everyone out.
    SetPassword,
    /// Serve the remote control as an I2P service (needs a password).
    Enable,
    /// Stop serving it.
    Disable,
    /// Keep the same .b32.i2p address across restarts ("on") or a new one each time ("off").
    KeepAddress {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Throw away the current address and create a new one.
    NewAddress,
}

#[derive(Subcommand, Debug)]
pub enum ScanCmd {
    /// Show the engines and their state.
    Show,
    /// Enable an online service (virustotal, malwarebazaar, hybrid-analysis, metadefender).
    /// Shows what is sent and to whom first.
    Enable { service: String },
    /// Disable an online service.
    Disable { service: String },
}

#[derive(Subcommand, Debug)]
pub enum ApikeyCmd {
    /// Store the key (typed without echo).
    Set { service: String },
    /// Delete the stored key.
    Delete { service: String },
}

fn load() -> Result<(Paths, Config)> {
    let paths = Paths::discover().context("cannot determine the user directories")?;
    let cfg = Config::load_or_create(&paths.config_file())
        .with_context(|| format!("configuration {}", paths.config_file().display()))?;
    Ok((paths, cfg))
}

/// File logging only when enabled in the configuration (off by default).
fn init_logs(paths: &Paths, cfg: &Config) {
    if !cfg.privacy.logs {
        return;
    }
    let level = if cfg.privacy.debug_logs {
        "debug"
    } else {
        "info"
    };
    let path = paths.log_file();
    if let Some(dir) = path.parent() {
        let _ = torrente_core::fsutil::create_private_dir(dir);
    }
    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(format!("torrente={level},torrente_core={level},torrente_bt={level},torrente_sam={level},torrente_i2pd={level},torrente_scan={level},torrente_tor={level}")))
            .with_ansi(false)
            .with_writer(Arc::new(file))
            .try_init();
    }
}

/// Asks for the state password on the terminal (never echoed).
fn ask_password(why: PasswordPrompt) -> Option<String> {
    let first = match why {
        PasswordPrompt::Unlock => "State password: ",
        PasswordPrompt::New => {
            eprintln!(
                "State encryption is on: choose a password. It cannot be recovered; without it \
                 the torrent list and the persistent identity are lost."
            );
            "New state password: "
        }
        PasswordPrompt::Disable => "State encryption was turned off. Password to decrypt it: ",
    };
    let pw = rpassword::prompt_password(first).ok()?;
    if why == PasswordPrompt::New {
        let again = rpassword::prompt_password("Repeat the password: ").ok()?;
        if again != pw {
            eprintln!("The passwords do not match.");
            torrente_core::crypto::forget(again);
            torrente_core::crypto::forget(pw);
            return None;
        }
        torrente_core::crypto::forget(again);
    }
    (!pw.is_empty()).then_some(pw)
}

fn service_options(cli: &Cli) -> ServiceOptions {
    ServiceOptions {
        sam_override: cli.sam.map(|a| torrente_sam::SamConfig {
            host: a.ip(),
            tcp_port: a.port(),
            udp_port: a.port().wrapping_sub(1),
            ..torrente_sam::SamConfig::default()
        }),
        ..ServiceOptions::default()
    }
}

async fn start_service(
    cli: &Cli,
    paths: &Paths,
    cfg: &Config,
) -> Result<(Arc<Service>, ipc::IpcServer)> {
    ipc::ensure_single_instance(paths).await?;
    let mut opts = service_options(cli);
    // Unlock (or turn on/off) state encryption before anything reads the state.
    let (p, encrypt) = (paths.clone(), cfg.privacy.encrypt_state);
    let sealer = tokio::task::spawn_blocking(move || {
        let mut tries = 0;
        loop {
            match prepare_state(&p, encrypt, ask_password) {
                Err(CryptoError::WrongPassword) if tries < 2 => {
                    tries += 1;
                    eprintln!("Wrong password.");
                }
                r => break r,
            }
        }
    })
    .await??;
    opts.sealer = sealer.map(|s| s as Arc<dyn service::SealerDebug>);
    let svc = Service::start(paths.clone(), cfg.clone(), opts).await?;
    // Remote control: served only when enabled, with a password, over its own I2P address.
    let weak = Arc::downgrade(&svc);
    let hash: torrente_remote::HashSource =
        Arc::new(move || weak.upgrade()?.config().remote.password_hash);
    svc.set_remote_handler(Arc::new(torrente_remote::Remote::new(
        svc.clone(),
        hash,
        cfg.remote.max_attempts,
    )));
    let server = ipc::serve(svc.clone(), paths).await?;
    Ok((svc, server))
}

/// The first-start assistant; saves the configuration when the user finishes it.
async fn setup(paths: &Paths, cfg: Config) -> Result<Option<Config>> {
    let mut rc = torrente_i2pd::RouterConfig::new(paths.router_dir());
    rc.binary = cfg.router.binary.clone();
    let probe: torrente_tui::wizard::Probe = Arc::new(move || {
        let rc = rc.clone();
        Box::pin(async move {
            let existing = torrente_sam::SamConfig {
                tcp_port: torrente_tui::wizard::STANDARD_SAM_PORT,
                ..torrente_sam::SamConfig::default()
            };
            torrente_tui::wizard::RouterProbe {
                bundled: torrente_i2pd::find_binary(&rc).map_err(|e| e.to_string()),
                existing: torrente_i2pd::sam_available(&existing).await,
            }
        })
    });
    let opts = torrente_tui::TuiOptions::from_config(&cfg, true);
    let Some(new) = torrente_tui::wizard::run(cfg, &opts, probe).await? else {
        eprintln!("Setup cancelled: nothing was saved.");
        return Ok(None);
    };
    new.validate()?;
    new.save(&paths.config_file())
        .with_context(|| format!("saving {}", paths.config_file().display()))?;
    Ok(Some(new))
}

/// Waits for anything that ends the process from outside: Ctrl+C, the terminal window or
/// the session closing, a system shutdown. Torrente then stops properly, so nothing it
/// started (the router, the normal network's port) stays behind.
async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        let mut hup = signal(SignalKind::hangup()).expect("SIGHUP handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
            _ = hup.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        let (Ok(mut close), Ok(mut logoff), Ok(mut shutdown), Ok(mut brk)) = (
            windows::ctrl_close(),
            windows::ctrl_logoff(),
            windows::ctrl_shutdown(),
            windows::ctrl_break(),
        ) else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = close.recv() => {}
            _ = logoff.recv() => {}
            _ = shutdown.recv() => {}
            _ = brk.recv() => {}
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    // The executable a previous `torrente update` moved aside (Windows).
    if let Ok(exe) = std::env::current_exe() {
        torrente_core::update::cleanup(&exe);
    }
    match &cli.command {
        None => {
            let (paths, mut cfg) = load()?;
            init_logs(&paths, &cfg);
            // Attach to a running daemon, or run the service inside this process.
            if let Ok(client) = IpcClient::connect(&paths) {
                if client.status().await.is_ok() {
                    let opts = torrente_tui::TuiOptions::from_config(&cfg, false);
                    torrente_tui::run(Arc::new(client), opts).await?;
                    return Ok(());
                }
            }
            if !cfg.general.first_run_done {
                match setup(&paths, cfg).await? {
                    Some(c) => cfg = c,
                    None => return Ok(()),
                }
            }
            let (svc, server) = start_service(&cli, &paths, &cfg).await?;
            let opts = torrente_tui::TuiOptions::from_config(&cfg, true);
            // Closing the terminal window ends the interface too: stop properly then.
            let res = tokio::select! {
                r = torrente_tui::run(svc.clone(), opts) => r,
                _ = wait_for_signal() => Ok(()),
            };
            eprintln!("Stopping Torrente…");
            svc.shutdown().await.ok();
            drop(server);
            res?;
        }
        Some(Command::Daemon) => {
            let (paths, cfg) = load()?;
            init_logs(&paths, &cfg);
            let (svc, server) = start_service(&cli, &paths, &cfg).await?;
            eprintln!(
                "Torrente is running in this terminal. Stop it with Ctrl+C or `torrente stop`: \
                 nothing keeps running after that."
            );
            tokio::select! {
                _ = wait_for_signal() => {}
                _ = service::stopped(&svc) => {}
            }
            eprintln!("Stopping Torrente…");
            svc.shutdown().await.ok();
            drop(server);
        }
        Some(Command::Setup) => {
            let (paths, cfg) = load()?;
            let running = match IpcClient::connect(&paths) {
                Ok(c) => c.status().await.is_ok(),
                Err(_) => false,
            };
            if running {
                bail!("Torrente is running: stop it first, then run `torrente setup`");
            }
            if setup(&paths, cfg).await?.is_some() {
                println!("Saved. Start Torrente with `torrente`.");
            }
        }
        Some(Command::Doctor) => {
            let paths = Paths::discover().context("cannot determine the user directories")?;
            let loaded = Config::load_or_create(&paths.config_file()).map_err(|e| e.to_string());
            if !doctor::run(&paths, loaded, cli.sam).await {
                std::process::exit(1);
            }
        }
        Some(Command::Update { check, yes, force }) => {
            let (paths, cfg) = load()?;
            cli::update(&paths, &cfg, *check, *yes, *force).await?;
        }
        Some(Command::Scan { action }) => {
            let (paths, cfg) = load()?;
            cli::scan(&paths, cfg, action).await?;
        }
        Some(Command::Apikey { action }) => cli::apikey(action)?,
        Some(Command::Remote { action }) => {
            let (paths, cfg) = load()?;
            cli::remote(&paths, cfg, action.as_ref()).await?;
        }
        Some(cmd) => {
            let (paths, _) = load()?;
            let client = IpcClient::connect(&paths).map_err(|_| cli::not_running())?;
            client.status().await.map_err(|_| cli::not_running())?;
            cli::command(&client, cmd).await?;
        }
    }
    Ok(())
}

fn main() {
    let cli = Cli::parse();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    if let Err(e) = rt.block_on(run(cli)) {
        eprintln!("torrente: {e:#}");
        std::process::exit(1);
    }
    // Do not wait for lingering background tasks (router already stopped).
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
}
