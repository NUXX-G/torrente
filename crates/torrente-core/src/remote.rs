//! Remote control plumbing: the service accepts I2P streams on a destination of its own and
//! hands them to a [`RemoteHandler`] (the web interface lives in `torrente-remote`).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use torrente_bt::transport::BoxStream;

/// Answers the connections of remote clients.
#[async_trait]
pub trait RemoteHandler: Send + Sync {
    /// One connection; `client` is the SHA-256 of the client's I2P destination.
    async fn serve(&self, stream: BoxStream, client: [u8; 32]);
    /// The configuration changed (new password, disabled…): drop every login.
    fn reset(&self) {}
}

/// A change to the remote-control settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteChange {
    pub enabled: Option<bool>,
    /// New Argon2id PHC string.
    pub password_hash: Option<String>,
    pub persistent_address: Option<bool>,
    /// Throw away the saved address and create a new one.
    pub regenerate_address: bool,
}
