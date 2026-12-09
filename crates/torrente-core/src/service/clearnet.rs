//! The normal network's lifecycle. Nothing of it exists while no torrent uses it: the
//! transport (and with it the listening port, the UDP tracker socket and the DHT node) is
//! created when the first torrent moves there and dropped shortly after the last one leaves
//! or pauses. A change of the `[clearnet]` settings rebuilds it.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::watch;
use torrente_bt::clear_dht::ClearDht;
use torrente_bt::transport::BoxStream;
use torrente_bt::udp_clear::ClearUdpTracker;
use torrente_bt::{ClearOptions, ClearTransport, Network, Route, TcpConnector, Transport};

use super::Service;
use crate::api::ClearnetStatus;
use crate::config::{Clearnet, ClearnetRoute};

/// How long the normal network stays up after the last torrent stops needing it (a quick
/// pause/resume does not reopen ports).
#[cfg(not(test))]
const LINGER: Duration = Duration::from_secs(30);
#[cfg(test)]
const LINGER: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct ClearRuntime {
    pub restart: watch::Sender<u64>,
    pub error: std::sync::Mutex<Option<String>>,
}

/// Tor as a normal-network route, in its own circuit isolation group.
struct TorRoute {
    tor: torrente_tor::IsolatedTor,
    online: watch::Receiver<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TorRoute {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TorRoute {
    fn new(tor: torrente_tor::IsolatedTor) -> TorRoute {
        let (tx, online) = watch::channel(false);
        let t = tor.clone();
        let task = tokio::spawn(async move {
            let mut st = t.tor().subscribe();
            if let Err(e) = t.tor().bootstrap().await {
                tracing::warn!("Tor for the normal network: {e}");
            }
            loop {
                let up = *st.borrow_and_update() == torrente_tor::TorStatus::Ready;
                tx.send_if_modified(|v| std::mem::replace(v, up) != up);
                if st.changed().await.is_err() {
                    let _ = tx.send(false);
                    break;
                }
            }
        });
        TorRoute { tor, online, task }
    }
}

#[async_trait]
impl TcpConnector for TorRoute {
    async fn connect(&self, host: &str, port: u16) -> std::io::Result<BoxStream> {
        let s = self.tor.connect(host, port).await.map_err(|e| {
            std::io::Error::new(std::io::ErrorKind::ConnectionRefused, e.to_string())
        })?;
        Ok(Box::new(s))
    }
    fn online(&self) -> watch::Receiver<bool> {
        self.online.clone()
    }
}

pub fn route_name(r: ClearnetRoute) -> &'static str {
    match r {
        ClearnetRoute::Direct => "direct",
        ClearnetRoute::Proxy => "proxy",
        ClearnetRoute::Tor => "tor",
    }
}

impl Service {
    /// Torrents on the normal network that want traffic right now.
    fn clearnet_needed(&self) -> bool {
        self.engine
            .list()
            .iter()
            .any(|s| s.network == Network::Clear && !s.user_paused)
    }

    pub(super) async fn clearnet_loop(self: Arc<Self>) {
        let mut shutdown = self.shutdown_tx.subscribe();
        let mut restart = self.clear.restart.subscribe();
        let mut idle_since: Option<Instant> = None;
        let mut retry_at = Instant::now();
        loop {
            if *shutdown.borrow() {
                break;
            }
            let needed = self.clearnet_needed();
            let running = self.engine.clear_transport().is_some();
            if needed {
                idle_since = None;
                if !running && Instant::now() >= retry_at {
                    match self.start_clearnet().await {
                        Ok(()) => *self.clear.error.lock().expect("clear") = None,
                        Err(e) => {
                            tracing::warn!("normal network: {e}");
                            *self.clear.error.lock().expect("clear") = Some(e);
                            retry_at = Instant::now() + Duration::from_secs(15);
                        }
                    }
                }
            } else if running {
                let since = *idle_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= LINGER {
                    self.stop_clearnet();
                    idle_since = None;
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                r = restart.changed() => {
                    if r.is_err() { break; }
                    self.stop_clearnet();
                    retry_at = Instant::now();
                }
                _ = shutdown.changed() => {}
            }
        }
        self.stop_clearnet();
    }

    /// Drops the normal network: every connection, the listening port, the UDP socket and
    /// the DHT node close.
    pub(super) fn stop_clearnet(&self) {
        if self.engine.clear_transport().is_some() {
            tracing::info!("normal network closed");
        }
        self.engine.set_clear_transport(None);
    }

    async fn start_clearnet(&self) -> Result<(), String> {
        let cfg = self.config().clearnet;
        let bind = cfg.bind_ip()?;
        let route = match cfg.route {
            ClearnetRoute::Direct => Route::Direct { bind },
            ClearnetRoute::Proxy => {
                let p = cfg.proxy_spec()?.ok_or("clearnet.proxy is not set")?;
                Route::Socks5 {
                    proxy: p.addr,
                    auth: p.auth,
                }
            }
            ClearnetRoute::Tor => Route::Connector(Arc::new(TorRoute::new(self.tor.isolated()))),
        };
        let direct = route.is_direct();
        let opts = ClearOptions {
            route,
            listen_port: (direct && cfg.incoming).then_some(cfg.listen_port),
            allow_local: cfg.allow_local_peers,
            connect_timeout: match cfg.route {
                ClearnetRoute::Tor => Duration::from_secs(60),
                _ => Duration::from_secs(15),
            },
        };
        let transport = ClearTransport::new(opts)
            .await
            .map_err(|e| format!("cannot open the normal network: {e}"))?;
        if direct {
            // UDP never goes through a proxy or Tor: only on the direct route.
            if cfg.udp_trackers {
                match ClearUdpTracker::new(bind, cfg.allow_local_peers, transport.online()).await {
                    Ok(u) => self.engine.set_clear_udp_tracker(Some(u)),
                    Err(e) => tracing::warn!("UDP trackers unavailable: {e}"),
                }
            }
            if cfg.dht {
                // The DHT library binds IPv4 only: with an IPv6 bind address it would escape
                // the binding, so it stays off.
                let v4 = match bind {
                    None => Some(None),
                    Some(IpAddr::V4(ip)) => Some(Some(ip)),
                    Some(IpAddr::V6(_)) => None,
                };
                if let Some(b) = v4 {
                    match ClearDht::new(b, transport.online()).await {
                        Ok(d) => self.engine.set_clear_dht(Some(Arc::new(d))),
                        Err(e) => tracing::warn!("DHT unavailable: {e}"),
                    }
                }
            }
        }
        tracing::info!(
            route = route_name(cfg.route),
            port = transport.listen_port(),
            "normal network open"
        );
        self.engine.set_clear_transport(Some(transport));
        Ok(())
    }

    pub(super) fn clearnet_status(&self) -> ClearnetStatus {
        let cfg: Clearnet = self.config().clearnet;
        let t = self.engine.clear_transport();
        ClearnetStatus {
            route: route_name(cfg.route).into(),
            active: t.is_some(),
            online: *self.engine.clear_online().borrow(),
            listen_port: t.as_ref().and_then(|t| t.listen_port()),
            bind_address: cfg.bind_address.clone().filter(|s| !s.trim().is_empty()),
            proxy: cfg.proxy_spec().ok().flatten().map(|p| p.addr),
            offer_after_secs: cfg.offer_after_secs,
            torrents: self
                .engine
                .list()
                .iter()
                .filter(|s| s.network == Network::Clear)
                .count(),
            error: self.clear.error.lock().expect("clear").clone(),
        }
    }
}
