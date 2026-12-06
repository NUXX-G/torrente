//! Minimal HTTP/1.1 over arbitrary byte streams.
//!
//! Torrente never opens internet sockets for HTTP: the caller provides an already
//! established stream (an I2P stream from SAM, or a Tor stream from arti, with TLS on top
//! when needed). This crate only formats requests and parses responses with strict limits.
#![forbid(unsafe_code)]

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// HTTP errors.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid URL: {0}")]
    Url(String),
    #[error("malformed HTTP message: {0}")]
    Malformed(&'static str),
    #[error("HTTP response exceeds the {0} byte limit")]
    TooLarge(usize),
    #[error("HTTP request timed out")]
    Timeout,
    #[error("refused: {0}")]
    Refused(String),
    #[error("HTTP status {0}")]
    Status(u16),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Limits applied to everything read from the network.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_header_bytes: usize,
    pub max_headers: usize,
    pub max_body: usize,
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_header_bytes: 32 * 1024,
            max_headers: 64,
            max_body: 4 * 1024 * 1024,
            timeout: Duration::from_secs(120),
        }
    }
}

/// A parsed absolute URL split into the parts HTTP needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    /// Path plus query, always starting with `/`.
    pub path: String,
}

impl Target {
    pub fn parse(url: &str) -> Result<Target> {
        let u = url::Url::parse(url).map_err(|e| Error::Url(e.to_string()))?;
        let scheme = u.scheme().to_owned();
        let host = u
            .host_str()
            .ok_or_else(|| Error::Url("missing host".into()))?
            .to_owned();
        let port = u
            .port_or_known_default()
            .ok_or_else(|| Error::Url("missing port".into()))?;
        let mut path = u.path().to_owned();
        if path.is_empty() {
            path.push('/');
        }
        if let Some(q) = u.query() {
            path.push('?');
            path.push_str(q);
        }
        Ok(Target {
            scheme,
            host,
            port,
            path,
        })
    }

    /// Value for the `Host:` header.
    pub fn host_header(&self) -> String {
        let default = matches!(
            (self.scheme.as_str(), self.port),
            ("http", 80) | ("https", 443)
        );
        if default {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// An HTTP request.
#[derive(Clone, Default)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Headers may carry API keys: never print them.
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("headers", &self.headers.len())
            .field("body", &self.body.len())
            .finish()
    }
}

impl Request {
    pub fn get(url: impl Into<String>) -> Request {
        Request {
            method: "GET".into(),
            url: url.into(),
            ..Request::default()
        }
    }

    pub fn post(url: impl Into<String>, body: Vec<u8>, content_type: &str) -> Request {
        Request {
            method: "POST".into(),
            url: url.into(),
            headers: vec![("Content-Type".into(), content_type.into())],
            body,
        }
    }

    pub fn header(mut self, k: &str, v: &str) -> Request {
        self.headers.push((k.into(), v.into()));
        self
    }
}

/// An HTTP response (fully buffered, bounded by [`Limits::max_body`]).
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn error_for_status(self) -> Result<Response> {
        if self.is_success() {
            Ok(self)
        } else {
            Err(Error::Status(self.status))
        }
    }
}

fn check_header_text(s: &str) -> Result<()> {
    if s.contains(['\r', '\n', '\0']) {
        return Err(Error::Malformed("header contains control characters"));
    }
    Ok(())
}

/// Sends `req` over `stream` and reads the full response.
pub async fn send<S>(stream: S, req: &Request, limits: Limits) -> Result<Response>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tokio::time::timeout(limits.timeout, send_inner(stream, req, limits))
        .await
        .map_err(|_| Error::Timeout)?
}

async fn send_inner<S>(stream: S, req: &Request, limits: Limits) -> Result<Response>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let target = Target::parse(&req.url)?;
    check_header_text(&req.method)?;
    check_header_text(&target.path)?;
    if req.method.contains(' ') || target.path.contains(' ') {
        return Err(Error::Malformed("space in request line"));
    }
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept-Encoding: identity\r\n",
        req.method,
        target.path,
        target.host_header()
    );
    for (k, v) in &req.headers {
        check_header_text(k)?;
        check_header_text(v)?;
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    if !req.body.is_empty() || req.method == "POST" || req.method == "PUT" {
        head.push_str(&format!("Content-Length: {}\r\n", req.body.len()));
    }
    head.push_str("\r\n");

    let mut stream = BufReader::new(stream);
    stream.get_mut().write_all(head.as_bytes()).await?;
    if !req.body.is_empty() {
        stream.get_mut().write_all(&req.body).await?;
    }
    stream.get_mut().flush().await?;

    let (status, headers) = read_head(&mut stream, &limits, true).await?;
    let body = read_body(&mut stream, &headers, &limits, true).await?;
    Ok(Response {
        status: status
            .parse()
            .map_err(|_| Error::Malformed("status code"))?,
        headers,
        body,
    })
}

async fn read_limited_line<R: AsyncBufRead + Unpin>(
    r: &mut R,
    budget: &mut usize,
) -> Result<String> {
    let mut line = Vec::new();
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Err(Error::Malformed("unexpected end of stream"));
        }
        let (chunk, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(p) => (&buf[..=p], true),
            None => (buf, false),
        };
        if chunk.len() > *budget {
            return Err(Error::TooLarge(*budget));
        }
        *budget -= chunk.len();
        line.extend_from_slice(chunk);
        let n = chunk.len();
        r.consume(n);
        if done {
            break;
        }
    }
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    String::from_utf8(line).map_err(|_| Error::Malformed("non UTF-8 header"))
}

use tokio::io::AsyncBufRead;

/// Reads a status line (`response = true`) or request line plus headers.
/// Returns (status code or "METHOD PATH", headers).
async fn read_head<R: AsyncBufRead + Unpin>(
    r: &mut R,
    limits: &Limits,
    response: bool,
) -> Result<(String, Vec<(String, String)>)> {
    let mut budget = limits.max_header_bytes;
    let first = read_limited_line(r, &mut budget).await?;
    let mut parts = first.splitn(3, ' ');
    let a = parts.next().unwrap_or_default();
    let b = parts.next().ok_or(Error::Malformed("start line"))?;
    let c = parts.next().unwrap_or_default();
    let start = if response {
        if !a.starts_with("HTTP/1.") || b.len() != 3 || !b.bytes().all(|x| x.is_ascii_digit()) {
            return Err(Error::Malformed("status line"));
        }
        b.to_owned()
    } else {
        if !c.starts_with("HTTP/1.") {
            return Err(Error::Malformed("request line"));
        }
        format!("{a} {b}")
    };
    let mut headers = Vec::new();
    loop {
        let line = read_limited_line(r, &mut budget).await?;
        if line.is_empty() {
            break;
        }
        if headers.len() >= limits.max_headers {
            return Err(Error::Malformed("too many headers"));
        }
        let (k, v) = line
            .split_once(':')
            .ok_or(Error::Malformed("header line"))?;
        headers.push((k.trim().to_owned(), v.trim().to_owned()));
    }
    Ok((start, headers))
}

async fn read_body<R: AsyncBufRead + Unpin>(
    r: &mut R,
    headers: &[(String, String)],
    limits: &Limits,
    until_close_allowed: bool,
) -> Result<Vec<u8>> {
    let get = |n: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(n))
            .map(|(_, v)| v.as_str())
    };
    if get("Transfer-Encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        let mut body = Vec::new();
        loop {
            let mut budget = 1024;
            let size_line = read_limited_line(r, &mut budget).await?;
            let size_hex = size_line.split(';').next().unwrap_or("").trim();
            if size_hex.is_empty() || size_hex.len() > 8 {
                return Err(Error::Malformed("chunk size"));
            }
            let size =
                usize::from_str_radix(size_hex, 16).map_err(|_| Error::Malformed("chunk size"))?;
            if size == 0 {
                // Trailers until empty line.
                let mut tb = limits.max_header_bytes;
                while !read_limited_line(r, &mut tb).await?.is_empty() {}
                break;
            }
            let start = body.len();
            let new_len = start
                .checked_add(size)
                .filter(|n| *n <= limits.max_body)
                .ok_or(Error::TooLarge(limits.max_body))?;
            body.resize(new_len, 0);
            r.read_exact(&mut body[start..]).await?;
            let mut crlf = [0u8; 2];
            r.read_exact(&mut crlf).await?;
            if &crlf != b"\r\n" {
                return Err(Error::Malformed("chunk terminator"));
            }
        }
        return Ok(body);
    }
    if let Some(len) = get("Content-Length") {
        let len: usize = len
            .parse()
            .map_err(|_| Error::Malformed("content-length"))?;
        if len > limits.max_body {
            return Err(Error::TooLarge(limits.max_body));
        }
        let mut body = vec![0u8; len];
        r.read_exact(&mut body).await?;
        return Ok(body);
    }
    if !until_close_allowed {
        return Ok(Vec::new());
    }
    let mut body = Vec::new();
    let mut limited = r.take(limits.max_body as u64 + 1);
    limited.read_to_end(&mut body).await?;
    if body.len() > limits.max_body {
        return Err(Error::TooLarge(limits.max_body));
    }
    Ok(body)
}

/// An incoming request read by [`read_request`] (server side, used by the remote control).
#[derive(Debug, Clone)]
pub struct IncomingRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl IncomingRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Reads one request from a client stream with strict limits.
pub async fn read_request<R: AsyncBufRead + Unpin>(
    r: &mut R,
    limits: Limits,
) -> Result<IncomingRequest> {
    tokio::time::timeout(limits.timeout, async {
        let (line, headers) = read_head(r, &limits, false).await?;
        let (method, path) = line.split_once(' ').ok_or(Error::Malformed("request"))?;
        let body = read_body(r, &headers, &limits, false).await?;
        Ok(IncomingRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            headers,
            body,
        })
    })
    .await
    .map_err(|_| Error::Timeout)?
}

/// Writes a complete response and closes the exchange (`Connection: close`).
pub async fn write_response<W: AsyncWrite + Unpin>(
    w: &mut W,
    status: u16,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        303 => "See Other",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        check_header_text(k)?;
        check_header_text(v)?;
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    w.write_all(head.as_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await?;
    Ok(())
}

/// Something that can perform HTTP(S) requests through a privacy-preserving transport.
///
/// Implementations: I2P (SAM streams, `.i2p` hosts only) in `torrente-core`, Tor and the
/// explicitly-chosen direct mode in `torrente-tor`.
#[async_trait]
pub trait Fetcher: Send + Sync {
    async fn fetch(&self, req: Request, limits: Limits) -> Result<Response>;
    /// Human-readable route, e.g. "Tor", "I2P", "direct".
    fn route(&self) -> &'static str;
}

/// Percent-encodes arbitrary bytes for a URL query (used for `info_hash`, `peer_id`).
pub fn urlencode_bytes(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len() * 3);
    for &b in data {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    async fn serve_once(
        server: tokio::io::DuplexStream,
        raw_response: &'static [u8],
    ) -> IncomingRequest {
        let mut r = BufReader::new(server);
        let req = read_request(&mut r, Limits::default()).await.unwrap();
        r.get_mut().write_all(raw_response).await.unwrap();
        r.get_mut().shutdown().await.unwrap();
        req
    }

    #[tokio::test]
    async fn content_length_response() {
        let (client, server) = duplex(64 * 1024);
        let srv = tokio::spawn(serve_once(
            server,
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-A: b\r\n\r\nhello",
        ));
        let resp = send(
            client,
            &Request::get("http://tracker.example.i2p/a?x=1").header("X-K", "v"),
            Limits::default(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"hello");
        assert_eq!(resp.header("x-a"), Some("b"));
        let req = srv.await.unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/a?x=1");
        assert_eq!(req.header("host"), Some("tracker.example.i2p"));
        assert_eq!(req.header("x-k"), Some("v"));
        assert!(req.header("user-agent").is_none(), "no client fingerprint");
    }

    #[tokio::test]
    async fn chunked_response() {
        let (client, server) = duplex(64 * 1024);
        tokio::spawn(serve_once(
            server,
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n",
        ));
        let resp = send(client, &Request::get("http://h.i2p/"), Limits::default())
            .await
            .unwrap();
        assert_eq!(resp.body, b"abcde");
    }

    #[tokio::test]
    async fn read_until_close_and_limit() {
        let (client, server) = duplex(64 * 1024);
        tokio::spawn(serve_once(server, b"HTTP/1.0 200 OK\r\n\r\n0123456789"));
        let limits = Limits {
            max_body: 5,
            ..Limits::default()
        };
        let err = send(client, &Request::get("http://h.i2p/"), limits)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::TooLarge(5)));
    }

    #[tokio::test]
    async fn rejects_header_injection() {
        let (client, _server) = duplex(1024);
        let err = send(
            client,
            &Request::get("http://h.i2p/").header("X", "a\r\nInjected: 1"),
            Limits::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Malformed(_)));
    }

    #[tokio::test]
    async fn header_limit() {
        let (client, server) = duplex(256 * 1024);
        let big: &'static [u8] = Box::leak(
            format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "a".repeat(40_000))
                .into_bytes()
                .into_boxed_slice(),
        );
        tokio::spawn(serve_once(server, big));
        let err = send(client, &Request::get("http://h.i2p/"), Limits::default())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::TooLarge(_)));
    }

    #[test]
    fn targets() {
        let t = Target::parse("http://tracker2.postman.i2p/announce.php?a=b").unwrap();
        assert_eq!(t.port, 80);
        assert_eq!(t.path, "/announce.php?a=b");
        assert_eq!(t.host_header(), "tracker2.postman.i2p");
        let t = Target::parse("udp://x.b32.i2p:6969/").unwrap();
        assert_eq!(t.port, 6969);
        let t = Target::parse("http://h.i2p:8080").unwrap();
        assert_eq!(t.host_header(), "h.i2p:8080");
        assert_eq!(t.path, "/");
    }

    #[test]
    fn urlencode() {
        assert_eq!(urlencode_bytes(&[0x12, b'a', 0xff, b' ']), "%12a%FF%20");
    }
}
