//! The remote-control I2P service: a STREAM session on its own destination, separate from
//! BitTorrent and from RSS/search, served only while the main session is up (kill switch),
//! remote control is enabled, a password is set and a handler is installed.

use std::sync::Arc;
use std::time::Duration;

use torrente_sam::{Session, SessionOptions, SessionStyle};

use super::{tunnel_settings, Service};
use crate::api::{ApiError, ApiResult, RouterState};
use crate::remote::{RemoteChange, RemoteHandler};

const REMOTE_KEY: &str = "remote.private_key";
/// Parallel pending accepts (some bridges drop connections when none is waiting).
const ACCEPTORS: usize = 2;

impl Service {
    /// Installs the web interface; the remote service starts when the settings allow it.
    pub fn set_remote_handler(&self, h: Arc<dyn RemoteHandler>) {
        *self.remote.handler.lock().expect("remote") = Some(h);
        self.remote.restart.send_modify(|g| *g += 1);
    }

    /// The `.b32.i2p` address while the remote service is up.
    pub fn remote_address(&self) -> Option<String> {
        self.remote.address.lock().expect("remote").clone()
    }

    fn remote_wanted(&self) -> Option<Arc<dyn RemoteHandler>> {
        let cfg = self.config();
        let ready = *self.router_state.borrow() == RouterState::Ready;
        let sam = self.live_sam.lock().expect("sam").is_some();
        (cfg.remote.enabled && cfg.remote.password_hash.is_some() && ready && sam)
            .then(|| self.remote.handler.lock().expect("remote").clone())
            .flatten()
    }

    pub(super) async fn remote_loop(self: Arc<Self>) {
        let mut shutdown = self.shutdown_tx.subscribe();
        let mut restart = self.remote.restart.subscribe();
        let mut router = self.router_state.subscribe();
        loop {
            if self.stopping() {
                return;
            }
            let Some(handler) = self.remote_wanted() else {
                tokio::select! {
                    _ = restart.changed() => {}
                    _ = router.changed() => {}
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = shutdown.changed() => return,
                }
                continue;
            };
            let Some(sam) = self.live_sam.lock().expect("sam").clone() else {
                continue;
            };
            let cfg = self.config();
            let private_key = if cfg.remote.persistent_address {
                self.state
                    .get(REMOTE_KEY)
                    .ok()
                    .flatten()
                    .and_then(|k| String::from_utf8(k).ok())
            } else {
                None
            };
            let opts = SessionOptions {
                style: SessionStyle::Stream,
                private_key,
                tunnels: tunnel_settings(&cfg),
                ..SessionOptions::default()
            };
            let created = tokio::select! {
                r = tokio::time::timeout(Duration::from_secs(180), Session::create(sam, opts)) => r,
                _ = shutdown.changed() => return,
            };
            let session = match created {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    tracing::warn!("remote control: I2P session: {e}");
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    continue;
                }
                Err(_) => continue,
            };
            if cfg.remote.persistent_address {
                let key = session.private_key().as_b64().as_bytes().to_vec();
                let _ = self.state.put(REMOTE_KEY, &key);
            }
            *self.remote.address.lock().expect("remote") = Some(session.destination().b32());
            let mut acceptors = tokio::task::JoinSet::new();
            for _ in 0..ACCEPTORS {
                let s = session.clone();
                let h = handler.clone();
                acceptors.spawn(async move {
                    while let Ok(acc) = s.accept().await {
                        let h = h.clone();
                        let client = acc.peer.hash();
                        tokio::spawn(async move { h.serve(Box::new(acc.stream), client).await });
                    }
                });
            }
            let mut st = session.state();
            restart.mark_unchanged();
            // Serve until the session dies, the main session drops (kill switch), the
            // settings change or the service stops.
            loop {
                tokio::select! {
                    _ = st.wait_for(|s| *s != torrente_sam::SessionState::Ready) => break,
                    _ = restart.changed() => break,
                    r = router.changed() => {
                        if r.is_err() || *router.borrow() != RouterState::Ready {
                            break;
                        }
                    }
                    _ = shutdown.changed() => break,
                }
            }
            acceptors.abort_all();
            session.close().await;
            *self.remote.address.lock().expect("remote") = None;
        }
    }

    pub(super) async fn change_remote(&self, change: RemoteChange) -> ApiResult<()> {
        if let Some(h) = &change.password_hash {
            if !h.starts_with("$argon2id$") {
                return Err(ApiError::new("the password hash must be Argon2id"));
            }
        }
        self.update_config(|c| {
            if let Some(e) = change.enabled {
                c.remote.enabled = e;
            }
            if let Some(h) = change.password_hash.clone() {
                c.remote.password_hash = Some(h);
            }
            if let Some(p) = change.persistent_address {
                c.remote.persistent_address = p;
            }
        })
        .await?;
        let cfg = self.config();
        if change.regenerate_address || !cfg.remote.persistent_address {
            let _ = self.state.delete(REMOTE_KEY);
        }
        if let Some(h) = self.remote.handler.lock().expect("remote").as_ref() {
            h.reset();
        }
        self.remote.restart.send_modify(|g| *g += 1);
        Ok(())
    }
}
