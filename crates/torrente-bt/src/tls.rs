//! TLS for `https://` trackers on the normal network (certificates checked against the
//! Mozilla roots; nothing is cached or reused between connections).

use std::io;
use std::sync::{Arc, OnceLock};

use crate::transport::BoxStream;

/// ring has no post-quantum key exchange (hence the deprecation); aws-lc-rs would add a
/// C/NASM build on every platform. See DECISIONS.md.
#[allow(deprecated)]
fn config() -> Arc<rustls::ClientConfig> {
    static CFG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("rustls protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

/// Wraps `stream` in TLS for `host`.
pub async fn connect(host: &str, stream: BoxStream) -> io::Result<BoxStream> {
    let name = rustls::pki_types::ServerName::try_from(host.to_owned())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let tls = tokio_rustls::TlsConnector::from(config())
        .connect(name, stream)
        .await?;
    Ok(Box::new(tls))
}
