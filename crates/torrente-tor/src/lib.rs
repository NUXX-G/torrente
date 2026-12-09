//! Tor client (arti) for the only connections Torrente makes outside I2P: antimalware hash
//! lookups and `torrente update`. Started lazily, the first time a connection is needed,
//! with its state and cache under Torrente's own data folder.
//!
//! Host names are resolved by the Tor exit, never by the local resolver.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use arti_client::config::TorClientConfigBuilder;
use arti_client::TorClient;
use tokio::sync::{watch, Mutex};
use tor_rtcompat::PreferredRuntime;

/// A stream through Tor (tokio `AsyncRead + AsyncWrite`).
pub use arti_client::DataStream as TorStream;

const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(180);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TorStatus {
    /// Not started (nothing needed it yet).
    Off,
    Bootstrapping,
    Ready,
    Failed(String),
}

impl std::fmt::Display for TorStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TorStatus::Off => f.write_str("off"),
            TorStatus::Bootstrapping => f.write_str("bootstrapping"),
            TorStatus::Ready => f.write_str("ready"),
            TorStatus::Failed(e) => write!(f, "error: {e}"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TorError {
    #[error("Tor is not available: {0}")]
    Bootstrap(String),
    #[error("Tor connection failed: {0}")]
    Connect(String),
}

/// Shared handle; cheap to clone.
#[derive(Clone)]
pub struct Tor {
    inner: Arc<Inner>,
}

struct Inner {
    state_dir: PathBuf,
    cache_dir: PathBuf,
    client: Mutex<Option<Arc<TorClient<PreferredRuntime>>>>,
    status: watch::Sender<TorStatus>,
}

impl Tor {
    /// `dir` holds Tor's state and directory cache (created on first use).
    pub fn new(dir: PathBuf) -> Tor {
        Tor {
            inner: Arc::new(Inner {
                state_dir: dir.join("state"),
                cache_dir: dir.join("cache"),
                client: Mutex::new(None),
                status: watch::channel(TorStatus::Off).0,
            }),
        }
    }

    pub fn status(&self) -> TorStatus {
        self.inner.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<TorStatus> {
        self.inner.status.subscribe()
    }

    /// Bootstraps if needed. A failed bootstrap is retried on the next call.
    async fn client(&self) -> Result<Arc<TorClient<PreferredRuntime>>, TorError> {
        let mut slot = self.inner.client.lock().await;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        self.inner.status.send_replace(TorStatus::Bootstrapping);
        let cfg =
            TorClientConfigBuilder::from_directories(&self.inner.state_dir, &self.inner.cache_dir)
                .build()
                .map_err(|e| self.fail(e.to_string()))?;
        let res =
            tokio::time::timeout(BOOTSTRAP_TIMEOUT, TorClient::create_bootstrapped(cfg)).await;
        let client = match res {
            Err(_) => return Err(self.fail("bootstrap timed out".into())),
            Ok(Err(e)) => return Err(self.fail(e.to_string())),
            Ok(Ok(c)) => c,
        };
        self.inner.status.send_replace(TorStatus::Ready);
        *slot = Some(client.clone());
        Ok(client)
    }

    fn fail(&self, e: String) -> TorError {
        tracing::warn!(error = %e, "Tor bootstrap failed");
        self.inner.status.send_replace(TorStatus::Failed(e.clone()));
        TorError::Bootstrap(e)
    }

    /// Opens a stream to `host:port` through Tor. The name is resolved by the exit relay.
    pub async fn connect(&self, host: &str, port: u16) -> Result<TorStream, TorError> {
        let client = self.client().await?;
        match tokio::time::timeout(CONNECT_TIMEOUT, client.connect((host, port))).await {
            Err(_) => Err(TorError::Connect("timed out".into())),
            Ok(Err(e)) => Err(TorError::Connect(e.to_string())),
            Ok(Ok(s)) => Ok(s),
        }
    }

    /// Starts Tor now (instead of on the first connection).
    pub async fn bootstrap(&self) -> Result<(), TorError> {
        self.client().await.map(|_| ())
    }

    /// A connector whose streams never share circuits with any other connector's (or with
    /// [`Tor::connect`]'s), so unrelated traffic cannot be linked by a relay.
    pub fn isolated(&self) -> IsolatedTor {
        IsolatedTor {
            tor: self.clone(),
            token: arti_client::IsolationToken::new(),
        }
    }

    /// Drops the client (its circuits close). The next connection bootstraps again.
    pub async fn stop(&self) {
        *self.inner.client.lock().await = None;
        self.inner.status.send_replace(TorStatus::Off);
    }
}

/// Tor streams in their own isolation group (see [`Tor::isolated`]).
#[derive(Clone)]
pub struct IsolatedTor {
    tor: Tor,
    token: arti_client::IsolationToken,
}

impl IsolatedTor {
    pub fn tor(&self) -> &Tor {
        &self.tor
    }

    /// Opens a stream to `host:port` (resolved by the exit relay) in this group.
    pub async fn connect(&self, host: &str, port: u16) -> Result<TorStream, TorError> {
        let client = self.tor.client().await?;
        let mut prefs = arti_client::StreamPrefs::new();
        prefs.set_isolation(self.token);
        match tokio::time::timeout(
            CONNECT_TIMEOUT,
            client.connect_with_prefs((host, port), &prefs),
        )
        .await
        {
            Err(_) => Err(TorError::Connect("timed out".into())),
            Ok(Err(e)) => Err(TorError::Connect(e.to_string())),
            Ok(Ok(s)) => Ok(s),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_text() {
        assert_eq!(TorStatus::Off.to_string(), "off");
        assert_eq!(TorStatus::Failed("x".into()).to_string(), "error: x");
        let t = Tor::new(std::env::temp_dir().join("torrente-tor-test"));
        assert_eq!(t.status(), TorStatus::Off);
    }
}
