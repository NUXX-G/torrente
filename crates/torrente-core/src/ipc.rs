//! Local control channel between `torrente <subcommand>` and a running instance (daemon or
//! TUI). Unix domain socket (mode 0600 in a 0700 directory) on Linux/macOS, a named pipe that
//! rejects remote clients on Windows. Every request also carries a random token stored in
//! `daemon.json` (readable only by the user), so another local account cannot drive it.
//!
//! One JSON request per connection: `{"token": "...", "req": {...}}\n` → one JSON reply line.
//! Nothing here touches the network.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::api::{
    AddRequest, Api, ApiError, ApiResult, Detail, FeedStatus, Priority, PrivacyChange,
    QuarantineAction, QuarantineItem, RemoteChange, RssFeed, ScheduleStatus, Scheduler,
    SearchOutcome, Status, TorrentInfo,
};
use crate::fsutil::write_private;
use crate::paths::Paths;

/// Largest request accepted (a base64 .torrent inside an `add`).
const MAX_REQUEST: u64 = 48 * 1024 * 1024;
const MAX_REPLY: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Status,
    List,
    Detail {
        id: String,
    },
    Add {
        req: AddRequest,
    },
    Pause {
        id: String,
    },
    Resume {
        id: String,
    },
    Remove {
        id: String,
        delete_data: bool,
    },
    Recheck {
        id: String,
    },
    Announce {
        id: String,
    },
    SetFilePriority {
        id: String,
        file: usize,
        priority: Priority,
    },
    SetSequential {
        id: String,
        on: bool,
    },
    SetNetwork {
        id: String,
        net: crate::api::Net,
    },
    ClearnetConfig,
    SetClearnet {
        cfg: crate::config::Clearnet,
    },
    ChooseFiles {
        id: String,
        wanted: Vec<bool>,
    },
    SetPrivacy {
        change: PrivacyChange,
    },
    Quarantine,
    QuarantineAct {
        id: String,
        action: QuarantineAction,
    },
    Search {
        query: String,
    },
    Rss,
    RssSetFeed {
        feed: RssFeed,
    },
    RssRemoveFeed {
        url: String,
    },
    RssCheck {
        url: Option<String>,
    },
    Schedule,
    SetSchedule {
        config: Scheduler,
    },
    SetRemote {
        change: RemoteChange,
    },
    SetGlobalLimits {
        down: u64,
        up: u64,
    },
    SetTorrentLimits {
        id: String,
        down: u64,
        up: u64,
    },
    MoveInQueue {
        id: String,
        up: bool,
    },
    Shutdown,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    token: String,
    req: Request,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reply {
    Ok(serde_json::Value),
    Err(String),
}

/// Contents of `daemon.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Endpoint {
    pub endpoint: String,
    pub token: String,
    pub pid: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("no running Torrente instance was found")]
    NotRunning,
    #[error("another Torrente instance is already running (pid {0})")]
    AlreadyRunning(u32),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid message: {0}")]
    Protocol(String),
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn ok<T: Serialize>(v: T) -> Reply {
    match serde_json::to_value(v) {
        Ok(v) => Reply::Ok(v),
        Err(e) => Reply::Err(e.to_string()),
    }
}

async fn dispatch(api: &dyn Api, req: Request) -> Reply {
    let r = match req {
        Request::Status => api.status().await.map(ok),
        Request::List => api.list().await.map(ok),
        Request::Detail { id } => api.detail(&id).await.map(ok),
        Request::Add { req } => api.add(req).await.map(ok),
        Request::Pause { id } => api.pause(&id).await.map(ok),
        Request::Resume { id } => api.resume(&id).await.map(ok),
        Request::Remove { id, delete_data } => api.remove(&id, delete_data).await.map(ok),
        Request::Recheck { id } => api.recheck(&id).await.map(ok),
        Request::Announce { id } => api.announce(&id).await.map(ok),
        Request::SetFilePriority { id, file, priority } => {
            api.set_file_priority(&id, file, priority).await.map(ok)
        }
        Request::SetSequential { id, on } => api.set_sequential(&id, on).await.map(ok),
        Request::ChooseFiles { id, wanted } => api.choose_files(&id, wanted).await.map(ok),
        Request::SetNetwork { id, net } => api.set_network(&id, net).await.map(ok),
        Request::ClearnetConfig => api.clearnet_config().await.map(ok),
        Request::SetClearnet { cfg } => api.set_clearnet(cfg).await.map(ok),
        Request::SetGlobalLimits { down, up } => api.set_global_limits(down, up).await.map(ok),
        Request::SetTorrentLimits { id, down, up } => {
            api.set_torrent_limits(&id, down, up).await.map(ok)
        }
        Request::MoveInQueue { id, up } => api.move_in_queue(&id, up).await.map(ok),
        Request::SetPrivacy { change } => api.set_privacy(change).await.map(ok),
        Request::Quarantine => api.quarantine().await.map(ok),
        Request::QuarantineAct { id, action } => api.quarantine_act(&id, action).await.map(ok),
        Request::Search { query } => api.search(&query).await.map(ok),
        Request::Rss => api.rss().await.map(ok),
        Request::RssSetFeed { feed } => api.rss_set_feed(feed).await.map(ok),
        Request::RssRemoveFeed { url } => api.rss_remove_feed(&url).await.map(ok),
        Request::RssCheck { url } => api.rss_check(url).await.map(ok),
        Request::Schedule => api.schedule().await.map(ok),
        Request::SetSchedule { config } => api.set_schedule(config).await.map(ok),
        Request::SetRemote { change } => api.set_remote(change).await.map(ok),
        Request::Shutdown => api.shutdown().await.map(ok),
    };
    r.unwrap_or_else(|e| Reply::Err(e.0))
}

async fn read_line_limited<R: AsyncRead + Unpin>(r: R, max: u64) -> Result<Vec<u8>, IpcError> {
    let mut line = Vec::new();
    let mut r = BufReader::new(r.take(max + 1));
    r.read_until(b'\n', &mut line).await?;
    if line.len() as u64 > max {
        return Err(IpcError::Protocol("message too large".into()));
    }
    if line.last() != Some(&b'\n') {
        return Err(IpcError::Protocol("truncated message".into()));
    }
    Ok(line)
}

async fn handle<S: AsyncRead + AsyncWrite + Unpin>(
    mut s: S,
    api: Arc<dyn Api>,
    token: Arc<String>,
) {
    let reply = match read_line_limited(&mut s, MAX_REQUEST).await {
        Ok(line) => match serde_json::from_slice::<Envelope>(&line) {
            Ok(env) if ct_eq(env.token.as_bytes(), token.as_bytes()) => {
                dispatch(api.as_ref(), env.req).await
            }
            Ok(_) => Reply::Err("unauthorised".into()),
            Err(_) => Reply::Err("invalid request".into()),
        },
        Err(e) => Reply::Err(e.to_string()),
    };
    if let Ok(mut out) = serde_json::to_vec(&reply) {
        out.push(b'\n');
        let _ = s.write_all(&out).await;
        let _ = s.shutdown().await;
    }
}

fn new_token() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

/// A running IPC server. Dropping it stops accepting and removes `daemon.json`.
pub struct IpcServer {
    info_file: PathBuf,
    #[cfg(unix)]
    socket: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.info_file);
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Fails with `AlreadyRunning` if another instance answers.
pub async fn ensure_single_instance(paths: &Paths) -> Result<(), IpcError> {
    if let Ok(client) = IpcClient::connect(paths) {
        if client.status().await.is_ok() {
            return Err(IpcError::AlreadyRunning(client.endpoint.pid));
        }
    }
    Ok(())
}

/// Starts serving `api` and writes `daemon.json`.
pub async fn serve(api: Arc<dyn Api>, paths: &Paths) -> Result<IpcServer, IpcError> {
    ensure_single_instance(paths).await?;
    let token = Arc::new(new_token());
    let info_file = paths.ipc_file();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let socket = info_file.with_extension("sock");
        if let Some(dir) = socket.parent() {
            crate::fsutil::create_private_dir(dir)?;
        }
        let _ = std::fs::remove_file(&socket);
        let listener = tokio::net::UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        let endpoint = Endpoint {
            endpoint: socket.to_string_lossy().into_owned(),
            token: token.to_string(),
            pid: std::process::id(),
        };
        write_endpoint(&info_file, &endpoint)?;
        let task = tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                tokio::spawn(handle(s, api.clone(), token.clone()));
            }
        });
        Ok(IpcServer {
            info_file,
            socket,
            task,
        })
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let name = format!(
            r"\\.\pipe\torrente-{}",
            hex::encode(rand::random::<[u8; 12]>())
        );
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&name)?;
        let endpoint = Endpoint {
            endpoint: name.clone(),
            token: token.to_string(),
            pid: std::process::id(),
        };
        write_endpoint(&info_file, &endpoint)?;
        let task = tokio::spawn(async move {
            loop {
                if server.connect().await.is_err() {
                    break;
                }
                let next = match ServerOptions::new()
                    .reject_remote_clients(true)
                    .create(&name)
                {
                    Ok(n) => n,
                    Err(_) => break,
                };
                let conn = std::mem::replace(&mut server, next);
                tokio::spawn(handle(conn, api.clone(), token.clone()));
            }
        });
        Ok(IpcServer { info_file, task })
    }
}

fn write_endpoint(path: &Path, e: &Endpoint) -> Result<(), IpcError> {
    let data = serde_json::to_vec_pretty(e).map_err(|e| IpcError::Protocol(e.to_string()))?;
    write_private(path, &data)?;
    Ok(())
}

/// Client side: implements [`Api`] by talking to a running instance.
pub struct IpcClient {
    endpoint: Endpoint,
}

impl IpcClient {
    pub fn connect(paths: &Paths) -> Result<IpcClient, IpcError> {
        let data = std::fs::read(paths.ipc_file()).map_err(|_| IpcError::NotRunning)?;
        let endpoint: Endpoint = serde_json::from_slice(&data).map_err(|_| IpcError::NotRunning)?;
        Ok(IpcClient { endpoint })
    }

    pub fn pid(&self) -> u32 {
        self.endpoint.pid
    }

    async fn call(&self, req: Request) -> ApiResult<serde_json::Value> {
        let mut msg = serde_json::to_vec(&Envelope {
            token: self.endpoint.token.clone(),
            req,
        })
        .map_err(ApiError::new)?;
        msg.push(b'\n');
        let line = self.roundtrip(&msg).await.map_err(|e| match e {
            IpcError::Io(_) => ApiError::new(IpcError::NotRunning),
            e => ApiError::new(e),
        })?;
        match serde_json::from_slice::<Reply>(&line).map_err(ApiError::new)? {
            Reply::Ok(v) => Ok(v),
            Reply::Err(e) => Err(ApiError(e)),
        }
    }

    async fn roundtrip(&self, msg: &[u8]) -> Result<Vec<u8>, IpcError> {
        #[cfg(unix)]
        let mut s = tokio::net::UnixStream::connect(&self.endpoint.endpoint).await?;
        #[cfg(windows)]
        let mut s = {
            use tokio::net::windows::named_pipe::ClientOptions;
            // ERROR_PIPE_BUSY (231): all instances busy, retry shortly.
            let mut tries = 0;
            loop {
                match ClientOptions::new().open(&self.endpoint.endpoint) {
                    Ok(c) => break c,
                    Err(e) if e.raw_os_error() == Some(231) && tries < 50 => {
                        tries += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        };
        s.write_all(msg).await?;
        read_line_limited(&mut s, MAX_REPLY).await
    }

    async fn call_as<T: for<'de> Deserialize<'de>>(&self, req: Request) -> ApiResult<T> {
        serde_json::from_value(self.call(req).await?).map_err(ApiError::new)
    }
}

#[async_trait]
impl Api for IpcClient {
    async fn status(&self) -> ApiResult<Status> {
        self.call_as(Request::Status).await
    }
    async fn list(&self) -> ApiResult<Vec<TorrentInfo>> {
        self.call_as(Request::List).await
    }
    async fn detail(&self, id: &str) -> ApiResult<Detail> {
        self.call_as(Request::Detail { id: id.into() }).await
    }
    async fn add(&self, req: AddRequest) -> ApiResult<String> {
        self.call_as(Request::Add { req }).await
    }
    async fn pause(&self, id: &str) -> ApiResult<()> {
        self.call_as(Request::Pause { id: id.into() }).await
    }
    async fn resume(&self, id: &str) -> ApiResult<()> {
        self.call_as(Request::Resume { id: id.into() }).await
    }
    async fn remove(&self, id: &str, delete_data: bool) -> ApiResult<()> {
        self.call_as(Request::Remove {
            id: id.into(),
            delete_data,
        })
        .await
    }
    async fn recheck(&self, id: &str) -> ApiResult<()> {
        self.call_as(Request::Recheck { id: id.into() }).await
    }
    async fn announce(&self, id: &str) -> ApiResult<()> {
        self.call_as(Request::Announce { id: id.into() }).await
    }
    async fn set_file_priority(&self, id: &str, file: usize, priority: Priority) -> ApiResult<()> {
        self.call_as(Request::SetFilePriority {
            id: id.into(),
            file,
            priority,
        })
        .await
    }
    async fn set_network(&self, id: &str, net: crate::api::Net) -> ApiResult<()> {
        self.call_as(Request::SetNetwork { id: id.into(), net })
            .await
    }
    async fn clearnet_config(&self) -> ApiResult<crate::config::Clearnet> {
        self.call_as(Request::ClearnetConfig).await
    }
    async fn set_clearnet(&self, cfg: crate::config::Clearnet) -> ApiResult<()> {
        self.call_as(Request::SetClearnet { cfg }).await
    }
    async fn choose_files(&self, id: &str, wanted: Vec<bool>) -> ApiResult<()> {
        self.call_as(Request::ChooseFiles {
            id: id.into(),
            wanted,
        })
        .await
    }
    async fn set_sequential(&self, id: &str, on: bool) -> ApiResult<()> {
        self.call_as(Request::SetSequential { id: id.into(), on })
            .await
    }
    async fn set_global_limits(&self, down: u64, up: u64) -> ApiResult<()> {
        self.call_as(Request::SetGlobalLimits { down, up }).await
    }
    async fn set_privacy(&self, change: PrivacyChange) -> ApiResult<()> {
        self.call_as(Request::SetPrivacy { change }).await
    }
    async fn quarantine(&self) -> ApiResult<Vec<QuarantineItem>> {
        self.call_as(Request::Quarantine).await
    }
    async fn quarantine_act(&self, id: &str, action: QuarantineAction) -> ApiResult<()> {
        self.call_as(Request::QuarantineAct {
            id: id.into(),
            action,
        })
        .await
    }
    async fn search(&self, query: &str) -> ApiResult<SearchOutcome> {
        self.call_as(Request::Search {
            query: query.into(),
        })
        .await
    }
    async fn rss(&self) -> ApiResult<Vec<FeedStatus>> {
        self.call_as(Request::Rss).await
    }
    async fn rss_set_feed(&self, feed: RssFeed) -> ApiResult<()> {
        self.call_as(Request::RssSetFeed { feed }).await
    }
    async fn rss_remove_feed(&self, url: &str) -> ApiResult<()> {
        self.call_as(Request::RssRemoveFeed { url: url.into() })
            .await
    }
    async fn rss_check(&self, url: Option<String>) -> ApiResult<()> {
        self.call_as(Request::RssCheck { url }).await
    }
    async fn schedule(&self) -> ApiResult<ScheduleStatus> {
        self.call_as(Request::Schedule).await
    }
    async fn set_schedule(&self, config: Scheduler) -> ApiResult<()> {
        self.call_as(Request::SetSchedule { config }).await
    }
    async fn set_remote(&self, change: RemoteChange) -> ApiResult<()> {
        self.call_as(Request::SetRemote { change }).await
    }
    async fn set_torrent_limits(&self, id: &str, down: u64, up: u64) -> ApiResult<()> {
        self.call_as(Request::SetTorrentLimits {
            id: id.into(),
            down,
            up,
        })
        .await
    }
    async fn move_in_queue(&self, id: &str, up: bool) -> ApiResult<()> {
        self.call_as(Request::MoveInQueue { id: id.into(), up })
            .await
    }
    async fn shutdown(&self) -> ApiResult<()> {
        self.call_as(Request::Shutdown).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{AddSource, RouterState};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl Api for Fake {
        async fn status(&self) -> ApiResult<Status> {
            Ok(Status {
                version: "t".into(),
                router: RouterState::Ready,
                router_mode: "bundled".into(),
                router_error: None,
                kill_switch_engaged: false,
                tunnel_profile: "max".into(),
                hops: (3, 3),
                identity: "ephemeral".into(),
                address: None,
                down_rate: 1,
                up_rate: 2,
                down_limit: 0,
                up_limit: 0,
                torrents: 0,
                active: 0,
                peers: 7,
                latency_ms: Some(2400),
                state_encrypted: false,
                quarantine_held: 0,
                scan_engines: Vec::new(),
                tor: None,
                session_uptime_secs: None,
                schedule: None,
                remote: None,
                clearnet: Default::default(),
            })
        }
        async fn list(&self) -> ApiResult<Vec<TorrentInfo>> {
            Ok(Vec::new())
        }
        async fn detail(&self, _: &str) -> ApiResult<Detail> {
            Err(ApiError("unknown torrent".into()))
        }
        async fn add(&self, req: AddRequest) -> ApiResult<String> {
            match req.source {
                AddSource::Torrent(b) => Ok(format!("{}", b.len())),
                AddSource::Magnet(m) | AddSource::Link(m) => Ok(m),
            }
        }
        async fn pause(&self, id: &str) -> ApiResult<()> {
            self.calls.lock().unwrap().push(format!("pause {id}"));
            Ok(())
        }
        async fn resume(&self, _: &str) -> ApiResult<()> {
            Ok(())
        }
        async fn remove(&self, _: &str, _: bool) -> ApiResult<()> {
            Ok(())
        }
        async fn recheck(&self, _: &str) -> ApiResult<()> {
            Ok(())
        }
        async fn announce(&self, _: &str) -> ApiResult<()> {
            Ok(())
        }
        async fn set_file_priority(&self, _: &str, _: usize, _: Priority) -> ApiResult<()> {
            Ok(())
        }
        async fn set_sequential(&self, _: &str, _: bool) -> ApiResult<()> {
            Ok(())
        }
        async fn set_global_limits(&self, _: u64, _: u64) -> ApiResult<()> {
            Ok(())
        }
        async fn set_torrent_limits(&self, _: &str, _: u64, _: u64) -> ApiResult<()> {
            Ok(())
        }
        async fn move_in_queue(&self, _: &str, _: bool) -> ApiResult<()> {
            Ok(())
        }
        async fn shutdown(&self) -> ApiResult<()> {
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn roundtrip_and_auth() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        let fake = Arc::new(Fake::default());
        let server = serve(fake.clone(), &paths).await.unwrap();
        let client = IpcClient::connect(&paths).unwrap();
        assert_eq!(client.status().await.unwrap().up_rate, 2);
        client.pause("abc").await.unwrap();
        assert_eq!(fake.calls.lock().unwrap().as_slice(), ["pause abc"]);
        assert_eq!(client.detail("x").await.unwrap_err().0, "unknown torrent");
        let big = vec![7u8; 3 * 1024 * 1024];
        let n = client
            .add(AddRequest {
                source: AddSource::Torrent(big),
                save_dir: None,
                paused: false,
                sequential: None,
                choose_files: false,
                network: Default::default(),
            })
            .await
            .unwrap();
        assert_eq!(n, (3 * 1024 * 1024).to_string());
        // Several requests in parallel.
        let mut tasks = Vec::new();
        for _ in 0..20 {
            let c = IpcClient::connect(&paths).unwrap();
            tasks.push(tokio::spawn(async move { c.list().await }));
        }
        for t in tasks {
            assert!(t.await.unwrap().is_ok());
        }
        // Wrong token is refused.
        let mut bad = IpcClient::connect(&paths).unwrap();
        bad.endpoint.token = "0".repeat(64);
        assert_eq!(bad.status().await.unwrap_err().0, "unauthorised");
        // A second server refuses to start.
        assert!(matches!(
            serve(fake.clone(), &paths).await,
            Err(IpcError::AlreadyRunning(_))
        ));
        drop(server);
        assert!(!paths.ipc_file().exists());
        assert!(IpcClient::connect(&paths).is_err());
    }
}
