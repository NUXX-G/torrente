//! HTTP over I2P for RSS feeds and search: `.i2p` sites only.
//!
//! Fetches use their own I2P destination, separate from the BitTorrent one and never
//! persistent: feed and search sites cannot link what you look for to the swarms you are in.
//! The destination is created on first use, closed when the main session drops (kill switch)
//! and re-created afterwards. Requests carry no User-Agent, cookies or referrer.

use std::io;
use std::time::Duration;

use async_trait::async_trait;
use torrente_bt::transport::BoxStream;
use torrente_http::{Limits, Request};
use torrente_sam::{is_i2p_host, SamConfig, Session, SessionOptions, SessionStyle, TunnelSettings};

/// Most redirects followed (each must stay on `.i2p`).
const MAX_REDIRECTS: usize = 3;
/// I2P is slow to open the first stream to a site.
const FETCH_TIMEOUT: Duration = Duration::from_secs(150);
const SESSION_TIMEOUT: Duration = Duration::from_secs(180);

/// Opens streams to `.i2p` hosts.
#[async_trait]
pub trait HostConnector: Send + Sync {
    async fn connect_host(&self, host: &str) -> io::Result<BoxStream>;
}

/// A BitTorrent transport also opens `.i2p` streams (tests use the in-memory one).
pub struct ViaTransport(pub std::sync::Arc<dyn torrente_bt::Transport>);

#[async_trait]
impl HostConnector for ViaTransport {
    async fn connect_host(&self, host: &str) -> io::Result<BoxStream> {
        self.0.connect_host(host).await
    }
}

#[derive(Debug, Clone)]
pub struct Fetched {
    /// URL after redirects.
    pub url: String,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// The host of `url` if it is an http(s) URL on `.i2p`.
pub fn i2p_url(url: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(url.trim()).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err("only http:// addresses on .i2p are allowed".into());
    }
    match u.host_str() {
        Some(h) if is_i2p_host(h) => Ok(u),
        _ => {
            Err("only .i2p addresses are allowed: an internet address would reveal your IP".into())
        }
    }
}

/// GET `url` over I2P, following up to three redirects that stay on `.i2p`.
pub async fn get(conn: &dyn HostConnector, url: &str, max_body: usize) -> Result<Fetched, String> {
    let mut current = i2p_url(url)?;
    for _ in 0..=MAX_REDIRECTS {
        let host = current.host_str().unwrap_or_default().to_owned();
        // I2P streams are already end-to-end encrypted: https is spoken as plain HTTP.
        let mut plain = current.clone();
        let _ = plain.set_scheme("http");
        let stream = conn
            .connect_host(&host)
            .await
            .map_err(|e| format!("{host}: {e}"))?;
        let limits = Limits {
            max_body,
            timeout: FETCH_TIMEOUT,
            ..Limits::default()
        };
        let resp = torrente_http::send(stream, &Request::get(plain.as_str()), limits)
            .await
            .map_err(|e| format!("{host}: {e}"))?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let loc = resp
                .header("location")
                .ok_or_else(|| format!("{host}: redirect without a location"))?;
            let next = current
                .join(loc)
                .map_err(|_| format!("{host}: bad redirect"))?;
            current = i2p_url(next.as_str()).map_err(|e| format!("{host} redirects away: {e}"))?;
            continue;
        }
        if !resp.is_success() {
            return Err(format!("{host}: HTTP {}", resp.status));
        }
        return Ok(Fetched {
            url: current.to_string(),
            content_type: resp.header("content-type").map(str::to_owned),
            body: resp.body,
        });
    }
    Err("too many redirects".into())
}

/// Production connector: a transient STREAM session of its own on the router.
#[derive(Default)]
pub struct SamWeb {
    /// Router and tunnel settings while the main session is up; `None` = kill switch.
    sam: std::sync::Mutex<Option<(SamConfig, TunnelSettings)>>,
    session: tokio::sync::Mutex<Option<Session>>,
}

impl SamWeb {
    pub fn new() -> SamWeb {
        SamWeb::default()
    }

    /// The main session is up: fetches may run.
    pub fn enable(&self, sam: SamConfig, tunnels: TunnelSettings) {
        *self.sam.lock().expect("web") = Some((sam, tunnels));
    }

    /// Kill switch or shutdown: no more fetches, and the destination is thrown away.
    pub async fn disable(&self) {
        *self.sam.lock().expect("web") = None;
        if let Some(s) = self.session.lock().await.take() {
            s.close().await;
        }
    }

    fn settings(&self) -> io::Result<(SamConfig, TunnelSettings)> {
        self.sam.lock().expect("web").clone().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "no I2P session (kill switch)")
        })
    }
}

#[async_trait]
impl HostConnector for SamWeb {
    async fn connect_host(&self, host: &str) -> io::Result<BoxStream> {
        if !is_i2p_host(host) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "only .i2p hosts can be contacted",
            ));
        }
        let (sam, tunnels) = self.settings()?;
        let session = {
            let mut slot = self.session.lock().await;
            if slot.as_ref().is_none_or(|s| !s.is_alive()) {
                if let Some(old) = slot.take() {
                    old.close().await;
                }
                let opts = SessionOptions {
                    style: SessionStyle::Stream,
                    private_key: None,
                    tunnels,
                    ..SessionOptions::default()
                };
                let s = tokio::time::timeout(SESSION_TIMEOUT, Session::create(sam, opts))
                    .await
                    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "I2P session timeout"))?
                    .map_err(|e| io::Error::other(format!("I2P session: {e}")))?;
                // The kill switch may have fired while the tunnels were being built.
                if self.settings().is_err() {
                    s.close().await;
                    return Err(io::Error::new(
                        io::ErrorKind::NotConnected,
                        "no I2P session (kill switch)",
                    ));
                }
                *slot = Some(s);
            }
            slot.as_ref().expect("session").clone()
        };
        let s = session.connect(host).await.map_err(|e| match e {
            torrente_sam::Error::Io(e) => e,
            other => io::Error::other(other.to_string()),
        })?;
        Ok(Box::new(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

    /// Serves canned responses per host and records the requests.
    struct Fake {
        pages: Vec<(&'static str, String)>,
        seen: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl HostConnector for Fake {
        async fn connect_host(&self, host: &str) -> io::Result<BoxStream> {
            self.seen.lock().unwrap().push(host.to_owned());
            let page = self
                .pages
                .iter()
                .find(|(h, _)| *h == host)
                .map(|(_, p)| p.clone())
                .ok_or_else(|| io::Error::other("unknown host"))?;
            let (client, mut server) = duplex(64 * 1024);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = server.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                assert!(!req.to_ascii_lowercase().contains("user-agent"));
                server.write_all(page.as_bytes()).await.unwrap();
            });
            Ok(Box::new(client))
        }
    }

    #[tokio::test]
    async fn only_i2p_and_redirects_stay_on_i2p() {
        assert!(i2p_url("http://example.com/feed").is_err());
        assert!(i2p_url("http://127.0.0.1/feed").is_err());
        assert!(i2p_url("ftp://a.i2p/").is_err());
        assert!(i2p_url("http://evil.i2p.example.com/").is_err());
        assert!(i2p_url("https://feeds.i2p/rss").is_ok());

        let seen = Arc::new(Mutex::new(Vec::new()));
        let fake = Fake {
            pages: vec![
                (
                    "a.i2p",
                    "HTTP/1.1 302 Found\r\nLocation: http://b.i2p/x\r\nContent-Length: 0\r\n\r\n"
                        .into(),
                ),
                (
                    "b.i2p",
                    "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: 2\r\n\r\nok"
                        .into(),
                ),
                (
                    "c.i2p",
                    "HTTP/1.1 301 Moved\r\nLocation: http://example.com/\r\nContent-Length: 0\r\n\r\n"
                        .into(),
                ),
            ],
            seen: seen.clone(),
        };
        let f = get(&fake, "https://a.i2p/feed", 1024).await.unwrap();
        assert_eq!(f.body, b"ok");
        assert_eq!(f.url, "http://b.i2p/x");
        assert_eq!(f.content_type.as_deref(), Some("text/xml"));
        let err = get(&fake, "http://c.i2p/", 1024).await.unwrap_err();
        assert!(err.contains("redirects away"), "{err}");
        assert_eq!(*seen.lock().unwrap(), ["a.i2p", "b.i2p", "c.i2p"]);
    }

    /// `TORRENTE_LIVE_SAM=127.0.0.1:7656 TORRENTE_LIVE_URL=http://… TORRENTE_LIVE_OUT=page.html
    /// cargo test -p torrente-core --lib -- --ignored live_fetch`
    #[tokio::test]
    #[ignore]
    async fn live_fetch() {
        let addr: std::net::SocketAddr =
            std::env::var("TORRENTE_LIVE_SAM").unwrap().parse().unwrap();
        let url = std::env::var("TORRENTE_LIVE_URL").unwrap();
        let web = SamWeb::new();
        web.enable(
            SamConfig {
                host: addr.ip(),
                tcp_port: addr.port(),
                ..SamConfig::default()
            },
            TunnelSettings {
                inbound_length: 1,
                outbound_length: 1,
                inbound_quantity: 2,
                outbound_quantity: 2,
            },
        );
        let f = get(&web, &url, 8 << 20).await.unwrap();
        eprintln!("{} bytes, {:?}, {}", f.body.len(), f.content_type, f.url);
        if let Ok(out) = std::env::var("TORRENTE_LIVE_OUT") {
            std::fs::write(out, &f.body).unwrap();
        }
        web.disable().await;
    }
}
