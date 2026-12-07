//! Online hash lookups (VirusTotal, MalwareBazaar, Hybrid Analysis, MetaDefender).
//!
//! Rules (SPEC §8):
//! - only the SHA-256 leaves the machine; there is no code path that uploads a file;
//! - connections go through a [`Connector`]: Tor by default, direct only when the user chose
//!   it (with a warning in the interface). A failed connection is an ERROR verdict, never a
//!   silent switch to another connector;
//! - each engine has its own rate limiter.
//!
//! Formats were checked against each vendor's official documentation (see DECISIONS.md).
//! Where a response field could not be confirmed there, it is read fail-safe: it can raise
//! SUSPICIOUS/MALICIOUS or give UNKNOWN, but never CLEAN.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Mutex;
use tokio::time::Instant;
use torrente_http::{Limits, Request, Response, Target};

use crate::{Hashes, ScanEngine, Verdict};

/// Byte stream for one connection.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// How lookups reach the internet.
#[async_trait]
pub trait Connector: Send + Sync {
    async fn connect(&self, host: &str, port: u16) -> io::Result<Box<dyn Stream>>;
    /// "tor" or "direct" (shown in reports).
    fn label(&self) -> &'static str;
}

/// Plain TCP. Reveals your IP and the looked-up hash to the service: only on explicit
/// opt-in (`scan.direct_connection`).
pub struct Direct;

#[async_trait]
impl Connector for Direct {
    async fn connect(&self, host: &str, port: u16) -> io::Result<Box<dyn Stream>> {
        let s = tokio::time::timeout(
            Duration::from_secs(30),
            tokio::net::TcpStream::connect((host, port)),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))??;
        Ok(Box::new(s))
    }
    fn label(&self) -> &'static str {
        "direct"
    }
}

/// ring has no post-quantum key exchange (hence the deprecation); aws-lc-rs would add a
/// C/NASM build on every platform. Lookups already travel inside Tor. See DECISIONS.md.
#[allow(deprecated)]
fn tls_config() -> Arc<rustls::ClientConfig> {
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
}

const LIMITS: Limits = Limits {
    max_header_bytes: 32 * 1024,
    max_headers: 100,
    max_body: 4 * 1024 * 1024,
    timeout: Duration::from_secs(90),
};

/// One HTTPS request through `conn` (certificate checked against the Mozilla roots).
pub async fn https(conn: &dyn Connector, req: &Request) -> Result<Response, String> {
    https_with(conn, req, LIMITS).await
}

/// [`https`] with other size and time limits (large downloads such as updates).
pub async fn https_with(
    conn: &dyn Connector,
    req: &Request,
    limits: Limits,
) -> Result<Response, String> {
    let t = Target::parse(&req.url).map_err(|e| e.to_string())?;
    if t.scheme != "https" {
        return Err("only https is allowed".into());
    }
    let stream = conn
        .connect(&t.host, t.port)
        .await
        .map_err(|e| format!("{} connection failed: {e}", conn.label()))?;
    let name =
        rustls::pki_types::ServerName::try_from(t.host.clone()).map_err(|e| e.to_string())?;
    let tls = tokio_rustls::TlsConnector::from(tls_config())
        .connect(name, stream)
        .await
        .map_err(|e| format!("TLS: {e}"))?;
    torrente_http::send(tls, req, limits)
        .await
        .map_err(|e| e.to_string())
}

/// Minimum spacing between requests (from requests per minute).
pub struct RateLimiter {
    next: Mutex<Instant>,
    every: Duration,
}

impl RateLimiter {
    pub fn per_minute(rpm: u32) -> RateLimiter {
        RateLimiter {
            next: Mutex::new(Instant::now()),
            every: Duration::from_secs(60) / rpm.max(1),
        }
    }

    pub async fn wait(&self) {
        let mut next = self.next.lock().await;
        let now = Instant::now();
        if *next > now {
            tokio::time::sleep_until(*next).await;
        }
        *next = Instant::now() + self.every;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    VirusTotal,
    MalwareBazaar,
    HybridAnalysis,
    MetaDefender,
}

impl Service {
    pub const ALL: [Service; 4] = [
        Service::VirusTotal,
        Service::MalwareBazaar,
        Service::HybridAnalysis,
        Service::MetaDefender,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Service::VirusTotal => "virustotal",
            Service::MalwareBazaar => "malwarebazaar",
            Service::HybridAnalysis => "hybrid_analysis",
            Service::MetaDefender => "metadefender",
        }
    }

    pub fn from_id(id: &str) -> Option<Service> {
        Service::ALL.into_iter().find(|s| s.id() == id)
    }

    pub fn name(self) -> &'static str {
        match self {
            Service::VirusTotal => "VirusTotal",
            Service::MalwareBazaar => "MalwareBazaar (abuse.ch)",
            Service::HybridAnalysis => "Hybrid Analysis",
            Service::MetaDefender => "MetaDefender Cloud (OPSWAT)",
        }
    }

    /// Host that receives the hash (shown before enabling).
    pub fn host(self) -> &'static str {
        match self {
            Service::VirusTotal => "www.virustotal.com",
            Service::MalwareBazaar => "mb-api.abuse.ch",
            Service::HybridAnalysis => "www.hybrid-analysis.com",
            Service::MetaDefender => "api.metadefender.com",
        }
    }

    /// Where to get a (free) key.
    pub fn key_url(self) -> &'static str {
        match self {
            Service::VirusTotal => "https://www.virustotal.com/gui/my-apikey",
            Service::MalwareBazaar => "https://auth.abuse.ch/",
            Service::HybridAnalysis => "https://www.hybrid-analysis.com/my-account",
            Service::MetaDefender => "https://metadefender.opswat.com/account",
        }
    }

    /// The request for one hash. Only `sha256` is sent.
    pub fn request(self, sha256: &str, key: &str) -> Request {
        match self {
            Service::VirusTotal => {
                Request::get(format!("https://www.virustotal.com/api/v3/files/{sha256}"))
                    .header("x-apikey", key)
            }
            Service::MalwareBazaar => Request::post(
                "https://mb-api.abuse.ch/api/v1/",
                format!("query=get_info&hash={sha256}").into_bytes(),
                "application/x-www-form-urlencoded",
            )
            .header("Auth-Key", key),
            Service::HybridAnalysis => Request::get(format!(
                "https://www.hybrid-analysis.com/api/v2/overview/{sha256}"
            ))
            .header("api-key", key)
            .header("User-Agent", "VxApi Connector"),
            Service::MetaDefender => {
                Request::get(format!("https://api.metadefender.com/v4/hash/{sha256}"))
                    .header("apikey", key)
            }
        }
    }

    /// Reads a response into a verdict.
    pub fn verdict(self, status: u16, body: &[u8]) -> Verdict {
        let json: Option<Value> = serde_json::from_slice(body).ok();
        match status {
            401 => return Verdict::Error("API key rejected".into()),
            // An HTML 403 comes from the service's front end, not its API: many block Tor
            // exits. Not retried directly: the user decides (scan.direct_connection).
            403 if json.is_none() => {
                return Verdict::Error(
                    "the service refused the connection (it may block Tor exits)".into(),
                )
            }
            403 => return Verdict::Error("API key rejected or not allowed".into()),
            429 => return Verdict::Error("rate limit or quota exceeded".into()),
            _ => {}
        }
        match self {
            Service::VirusTotal => virustotal(status, json),
            Service::MalwareBazaar => malwarebazaar(status, json),
            Service::HybridAnalysis => hybrid_analysis(status, json),
            Service::MetaDefender => metadefender(status, json),
        }
    }
}

fn http_error(status: u16) -> Verdict {
    Verdict::Error(format!("HTTP {status}"))
}

fn short(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(100).collect()
}

/// `data.attributes.last_analysis_stats` / `last_analysis_results` (docs: Files object).
/// 404 NotFoundError: never analysed.
fn virustotal(status: u16, json: Option<Value>) -> Verdict {
    if status == 404 {
        return Verdict::Unknown;
    }
    let (200, Some(j)) = (status, json) else {
        return http_error(status);
    };
    let attrs = &j["data"]["attributes"];
    let stats = &attrs["last_analysis_stats"];
    let n = |k: &str| stats[k].as_u64().unwrap_or(0);
    let (mal, sus) = (n("malicious"), n("suspicious"));
    let analysed = mal + sus + n("undetected") + n("harmless");
    let name = attrs["last_analysis_results"]
        .as_object()
        .and_then(|m| {
            m.values()
                .filter(|r| r["category"] == "malicious")
                .find_map(|r| r["result"].as_str())
        })
        .map(short);
    let label = |what: &str| match &name {
        Some(n) => format!("{what}: {n}"),
        None => what.to_owned(),
    };
    if mal >= 3 {
        Verdict::Malicious(label(&format!("{mal}/{analysed} engines")))
    } else if mal > 0 || sus > 0 {
        // One or two detections are often false positives: hold, do not condemn.
        Verdict::Suspicious(label(&format!(
            "{mal} malicious, {sus} suspicious of {analysed} engines"
        )))
    } else if analysed > 0 {
        Verdict::Clean
    } else {
        Verdict::Unknown
    }
}

/// `query_status`: "ok" means the hash is a known malware sample (`signature` = family);
/// "hash_not_found" means unknown. MalwareBazaar only holds malware: it never says clean.
fn malwarebazaar(status: u16, json: Option<Value>) -> Verdict {
    let Some(j) = json else {
        return http_error(status);
    };
    match j["query_status"].as_str() {
        Some("ok") => {
            let sig = j["data"][0]["signature"]
                .as_str()
                .map(short)
                .unwrap_or_else(|| "known malware sample".into());
            Verdict::Malicious(sig)
        }
        Some("hash_not_found") => Verdict::Unknown,
        Some(other) => Verdict::Error(short(other)),
        None => http_error(status),
    }
}

/// Endpoint from the vendor's official client (VxAPI); the response fields are not in the
/// public docs we could read, so this is fail-safe: never CLEAN.
fn hybrid_analysis(status: u16, json: Option<Value>) -> Verdict {
    if status == 404 {
        return Verdict::Unknown;
    }
    let (200, Some(j)) = (status, json) else {
        return http_error(status);
    };
    let family = j["vx_family"].as_str().map(short);
    let label = |v: &str| match &family {
        Some(f) => format!("{v}: {f}"),
        None => v.to_owned(),
    };
    match j["verdict"]
        .as_str()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("malicious") => Verdict::Malicious(label("malicious")),
        Some("suspicious") => Verdict::Suspicious(label("suspicious")),
        _ => Verdict::Unknown,
    }
}

/// Endpoint and header from the official docs; the result codes are not, so this is
/// fail-safe: only an explicit "infected"/"suspicious" text raises an alert, never CLEAN.
fn metadefender(status: u16, json: Option<Value>) -> Verdict {
    if status == 404 {
        return Verdict::Unknown;
    }
    let (200, Some(j)) = (status, json) else {
        return http_error(status);
    };
    let text = j["scan_results"]["scan_all_result_a"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    if text.contains("infected") {
        Verdict::Malicious(format!("MetaDefender: {}", short(&text)))
    } else if text.contains("suspicious") {
        Verdict::Suspicious(format!("MetaDefender: {}", short(&text)))
    } else {
        Verdict::Unknown
    }
}

/// Where an engine gets its API key, read at each lookup (so a key saved later works without
/// a restart, and the key is not kept in memory between lookups).
pub type KeySource = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// One online service as a [`ScanEngine`].
pub struct Online {
    service: Service,
    key: KeySource,
    conn: Arc<dyn Connector>,
    limit: RateLimiter,
}

impl Online {
    /// When `key` returns `None`, every lookup reports the missing key.
    pub fn new(service: Service, key: KeySource, conn: Arc<dyn Connector>, rpm: u32) -> Online {
        Online {
            service,
            key,
            conn,
            limit: RateLimiter::per_minute(rpm),
        }
    }
}

#[async_trait]
impl ScanEngine for Online {
    fn id(&self) -> &'static str {
        self.service.id()
    }
    fn local(&self) -> bool {
        false
    }
    /// `_path` is deliberately unused: only the hash is looked up.
    async fn scan(&self, _path: &Path, hashes: &Hashes) -> Verdict {
        let Some(key) = (self.key)() else {
            return Verdict::Error(format!(
                "no API key (torrente apikey set {})",
                self.service.id()
            ));
        };
        if hashes.sha256.len() != 64 || !hashes.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Verdict::Error("bad hash".into());
        }
        self.limit.wait().await;
        match https(
            self.conn.as_ref(),
            &self.service.request(&hashes.sha256, &key),
        )
        .await
        {
            Ok(r) => self.service.verdict(r.status, &r.body),
            Err(e) => Verdict::Error(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn v(s: Service, status: u16, j: Value) -> Verdict {
        s.verdict(status, j.to_string().as_bytes())
    }

    #[test]
    fn requests_carry_only_the_hash() {
        let h = "a".repeat(64);
        for s in Service::ALL {
            let r = s.request(&h, "KEY");
            assert!(r.url.starts_with(&format!("https://{}/", s.host())));
            let body = String::from_utf8_lossy(&r.body);
            assert!(r.url.contains(&h) || body.contains(&h));
            assert!(r.body.len() < 100, "no file content is ever sent");
        }
    }

    #[test]
    fn virustotal_verdicts() {
        let s = Service::VirusTotal;
        assert_eq!(
            v(s, 404, json!({"error": {"code": "NotFoundError"}})),
            Verdict::Unknown
        );
        let rep = |m: u64, su: u64, u: u64| {
            json!({"data": {"attributes": {
                "last_analysis_stats": {"malicious": m, "suspicious": su, "undetected": u, "harmless": 0},
                "last_analysis_results": {
                    "A": {"category": "malicious", "result": "Trojan.Test"},
                    "B": {"category": "undetected", "result": null}
                }
            }}})
        };
        assert!(
            matches!(v(s, 200, rep(10, 0, 50)), Verdict::Malicious(m) if m.contains("Trojan.Test"))
        );
        assert!(matches!(v(s, 200, rep(1, 0, 60)), Verdict::Suspicious(_)));
        assert_eq!(v(s, 200, rep(0, 0, 60)), Verdict::Clean);
        assert_eq!(v(s, 200, rep(0, 0, 0)), Verdict::Unknown);
        assert!(matches!(v(s, 401, json!({})), Verdict::Error(_)));
        assert!(matches!(v(s, 429, json!({})), Verdict::Error(_)));
        assert!(matches!(
            s.verdict(403, b"<html>Forbidden</html>"),
            Verdict::Error(m) if m.contains("Tor")
        ));
    }

    #[test]
    fn malwarebazaar_never_says_clean() {
        let s = Service::MalwareBazaar;
        assert_eq!(
            v(
                s,
                200,
                json!({"query_status": "ok", "data": [{"signature": "AgentTesla"}]})
            ),
            Verdict::Malicious("AgentTesla".into())
        );
        assert_eq!(
            v(s, 200, json!({"query_status": "hash_not_found"})),
            Verdict::Unknown
        );
        assert!(matches!(
            v(s, 200, json!({"query_status": "no_api_key"})),
            Verdict::Error(_)
        ));
    }

    #[test]
    fn unconfirmed_formats_fail_safe() {
        for s in [Service::HybridAnalysis, Service::MetaDefender] {
            assert_eq!(v(s, 404, json!({})), Verdict::Unknown);
            // Anything that is not an explicit alert is UNKNOWN, never CLEAN.
            assert_eq!(
                v(s, 200, json!({"verdict": "no specific threat"})),
                Verdict::Unknown
            );
            assert_eq!(
                v(
                    s,
                    200,
                    json!({"scan_results": {"scan_all_result_a": "No Threat Detected"}})
                ),
                Verdict::Unknown
            );
        }
        assert!(matches!(
            v(Service::HybridAnalysis, 200, json!({"verdict": "malicious", "vx_family": "Emotet"})),
            Verdict::Malicious(m) if m.contains("Emotet")
        ));
        assert!(matches!(
            v(
                Service::MetaDefender,
                200,
                json!({"scan_results": {"scan_all_result_a": "Infected"}})
            ),
            Verdict::Malicious(_)
        ));
    }

    /// A connector that always fails: the verdict is ERROR (no fallback).
    struct Down;
    #[async_trait]
    impl Connector for Down {
        async fn connect(&self, _: &str, _: u16) -> io::Result<Box<dyn Stream>> {
            Err(io::Error::other("Tor is not available"))
        }
        fn label(&self) -> &'static str {
            "tor"
        }
    }

    #[tokio::test]
    async fn connector_failure_is_an_error() {
        let h = Hashes {
            sha256: "b".repeat(64),
            sha1: String::new(),
            md5: String::new(),
        };
        let e = Online::new(
            Service::VirusTotal,
            Arc::new(|| Some("k".into())),
            Arc::new(Down),
            600,
        );
        assert!(matches!(e.scan(Path::new("x"), &h).await, Verdict::Error(m) if m.contains("tor")));
        let e = Online::new(Service::VirusTotal, Arc::new(|| None), Arc::new(Down), 600);
        assert!(
            matches!(e.scan(Path::new("x"), &h).await, Verdict::Error(m) if m.contains("API key"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn rate_limiter_spaces_requests() {
        let l = RateLimiter::per_minute(4);
        let t = Instant::now();
        l.wait().await;
        l.wait().await;
        l.wait().await;
        assert!(t.elapsed() >= Duration::from_secs(30));
    }
}
