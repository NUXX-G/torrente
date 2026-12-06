//! Which antimalware engines run, and how online lookups reach the internet.
//!
//! - ClamAV when enabled and found (trusted local socket, configured loopback TCP, or
//!   clamscan);
//! - each online service only when enabled **and** its disclosure was accepted (the user saw
//!   what is sent and to whom); its API key lives in the OS keyring;
//! - lookups go through Tor unless `scan.direct_connection` is set. A Tor failure is an
//!   ERROR verdict, never a switch to a direct connection.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use torrente_scan::online::{Connector, Direct, Online, Service, Stream};
use torrente_scan::ScanEngine;
use torrente_tor::Tor;

use crate::config::{Config, EngineConfig};

const KEYRING_SERVICE: &str = "torrente";

/// Connections through Tor (arti).
pub struct TorConnector(pub Tor);

#[async_trait]
impl Connector for TorConnector {
    async fn connect(&self, host: &str, port: u16) -> io::Result<Box<dyn Stream>> {
        self.0
            .connect(host, port)
            .await
            .map(|s| Box::new(s) as Box<dyn Stream>)
            .map_err(io::Error::other)
    }
    fn label(&self) -> &'static str {
        "tor"
    }
}

fn entry(s: Service) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, s.id()).map_err(|e| e.to_string())
}

/// The API key stored for `s`, if any.
pub fn api_key(s: Service) -> Option<String> {
    entry(s).ok()?.get_password().ok()
}

pub fn set_api_key(s: Service, key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() || key.len() > 512 || key.chars().any(|c| c.is_control()) {
        return Err("that does not look like an API key".into());
    }
    entry(s)?.set_password(key).map_err(|e| e.to_string())
}

pub fn delete_api_key(s: Service) -> Result<(), String> {
    match entry(s)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn engine_config(cfg: &Config, s: Service) -> &EngineConfig {
    match s {
        Service::VirusTotal => &cfg.scan.virustotal,
        Service::MalwareBazaar => &cfg.scan.malwarebazaar,
        Service::HybridAnalysis => &cfg.scan.hybrid_analysis,
        Service::MetaDefender => &cfg.scan.metadefender,
    }
}

/// Online services that will run (enabled and disclosed).
pub fn online_services(cfg: &Config) -> Vec<Service> {
    Service::ALL
        .into_iter()
        .filter(|s| {
            let e = engine_config(cfg, *s);
            e.enabled && e.disclosure_accepted
        })
        .collect()
}

/// What the user must read before enabling `s` (SPEC §8: what is sent and to whom).
pub fn disclosure(s: Service, direct: bool) -> String {
    let route = if direct {
        "directly from your connection: the service sees your IP address and which file you have"
    } else {
        "through Tor: the service sees a Tor exit, not your IP address"
    };
    format!(
        "{name} will receive the SHA-256 hash of every downloaded file (never the file, never \
         its name), together with your API key, at {host}, {route}. The service may keep the \
         lookup. Get a free key at {url}.",
        name = s.name(),
        host = s.host(),
        url = s.key_url(),
    )
}

/// ClamAV (if enabled and present) plus the online services that will run.
pub async fn engines(cfg: &Config, tor: &Tor) -> Vec<Arc<dyn ScanEngine>> {
    use torrente_scan::clamav::{ClamAccess, ClamAv};
    let mut out: Vec<Arc<dyn ScanEngine>> = Vec::new();
    if cfg.scan.clamav {
        let configured = cfg
            .scan
            .clamd_tcp
            .as_deref()
            .and_then(|a| a.parse::<std::net::SocketAddr>().ok())
            .filter(|a| a.ip().is_loopback());
        let clam = match configured {
            Some(a) => Some(ClamAv::new(ClamAccess::Tcp(a))),
            None => ClamAv::detect().await,
        };
        match clam {
            Some(c) => out.push(Arc::new(c)),
            None => tracing::info!(
                "ClamAV not found; only file-type checks will run. {}",
                torrente_scan::clamav::install_hint()
            ),
        }
    }
    let online = online_services(cfg);
    if !online.is_empty() {
        let conn: Arc<dyn Connector> = if cfg.scan.direct_connection {
            tracing::warn!("online lookups use a direct connection: your IP is visible to them");
            Arc::new(Direct)
        } else {
            Arc::new(TorConnector(tor.clone()))
        };
        for s in online {
            let rpm = engine_config(cfg, s).requests_per_minute;
            out.push(Arc::new(Online::new(
                s,
                Arc::new(move || api_key(s)),
                conn.clone(),
                rpm,
            )));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_disclosed_services_run() {
        let mut cfg = Config::default();
        assert!(online_services(&cfg).is_empty());
        cfg.scan.virustotal.enabled = true;
        assert!(
            online_services(&cfg).is_empty(),
            "not without the disclosure"
        );
        cfg.scan.virustotal.disclosure_accepted = true;
        assert_eq!(online_services(&cfg), vec![Service::VirusTotal]);
        let d = disclosure(Service::VirusTotal, false);
        assert!(d.contains("SHA-256") && d.contains("www.virustotal.com") && d.contains("Tor"));
        assert!(disclosure(Service::VirusTotal, true).contains("IP address"));
    }
}

/// Live check of the Tor + TLS + HTTP path (contacts the Tor network and VirusTotal with a
/// made-up hash and key). `cargo test -p torrente-core -- --ignored tor_lookup`.
#[cfg(test)]
mod live {
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn tor_lookup_reaches_virustotal() {
        let dir = tempfile::tempdir().unwrap();
        let tor = Tor::new(dir.path().join("tor"));
        let conn = TorConnector(tor);
        let req = Service::VirusTotal.request(&"0".repeat(64), "not-a-real-key");
        let r = torrente_scan::online::https(&conn, &req).await.unwrap();
        // A made-up key is rejected (401), or the front end refuses this Tor exit (403):
        // either way the real service answered over TLS through Tor.
        assert!(
            matches!(r.status, 401 | 403),
            "{}: {}",
            r.status,
            String::from_utf8_lossy(&r.body)
        );
    }
}
