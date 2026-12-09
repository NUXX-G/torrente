//! Remote control: a small web interface served **only** as an I2P service.
//!
//! The service (in `torrente-core`) owns the I2P side: its own destination, the kill switch,
//! accepting streams. This crate answers the HTTP on each stream:
//!
//! - plain HTML forms, no JavaScript (works in the I2P browsers of phones), everything from
//!   the network HTML-escaped;
//! - Argon2id password, rate limits per client destination and global ([`auth`]);
//! - session cookie `HttpOnly; SameSite=Strict`, CSRF token in every form, strict
//!   Content-Security-Policy, nothing cached, no referrer;
//! - one request per connection, small bodies, short timeouts.

#![forbid(unsafe_code)]

pub mod auth;
mod pages;

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::io::BufReader;
use tokio::sync::Semaphore;
use torrente_bt::transport::BoxStream;
use torrente_core::api::{AddRequest, AddSource, Api, QuarantineAction};
use torrente_core::remote::RemoteHandler;
use torrente_http::{IncomingRequest, Limits};

use crate::auth::{Limiter, Sessions};

/// Where the current password hash comes from (the configuration, read at each login).
pub type HashSource = Arc<dyn Fn() -> Option<String> + Send + Sync>;

const COOKIE: &str = "torrente_session";
const MAX_BODY: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 16;

pub struct Remote {
    api: Arc<dyn Api>,
    hash: HashSource,
    limiter: Limiter,
    sessions: Sessions,
    /// One Argon2 verification at a time.
    verifying: Semaphore,
    connections: Arc<Semaphore>,
}

/// An HTTP answer before the common security headers are added.
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub location: Option<String>,
    pub cookie: Option<String>,
}

impl Reply {
    fn html(status: u16, body: String) -> Reply {
        Reply {
            status,
            content_type: "text/html; charset=utf-8",
            body: body.into_bytes(),
            location: None,
            cookie: None,
        }
    }

    fn redirect(to: &str) -> Reply {
        Reply {
            status: 303,
            content_type: "text/plain; charset=utf-8",
            body: Vec::new(),
            location: Some(to.to_owned()),
            cookie: None,
        }
    }
}

fn form(body: &[u8]) -> std::collections::HashMap<String, String> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

fn cookie(req: &IncomingRequest) -> Option<String> {
    req.header("cookie")?.split(';').find_map(|c| {
        let (k, v) = c.trim().split_once('=')?;
        (k == COOKIE).then(|| v.to_owned())
    })
}

impl Remote {
    pub fn new(api: Arc<dyn Api>, hash: HashSource, max_attempts: u32) -> Remote {
        Remote {
            api,
            hash,
            limiter: Limiter::new(max_attempts),
            sessions: Sessions::default(),
            verifying: Semaphore::new(1),
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
        }
    }

    /// Logs everybody out (the password changed or the service is disabled).
    pub fn logout_all(&self) {
        self.sessions.clear();
    }

    /// Answers one request from `client` (hash of its I2P destination).
    pub async fn respond(&self, req: &IncomingRequest, client: &[u8; 32]) -> Reply {
        let now = Instant::now();
        let path = req.path.split('?').next().unwrap_or("/");
        if path == "/style.css" && req.method == "GET" {
            return Reply {
                status: 200,
                content_type: "text/css; charset=utf-8",
                body: pages::CSS.as_bytes().to_vec(),
                location: None,
                cookie: None,
            };
        }
        if path == "/login" && req.method == "POST" {
            return self.login(req, client, now).await;
        }
        let session = cookie(req).and_then(|t| self.sessions.check(&t, now).map(|c| (t, c)));
        let Some((token, csrf)) = session else {
            return match (req.method.as_str(), path) {
                ("GET", "/") => Reply::html(200, pages::login(None)),
                ("GET", _) => Reply::redirect("/"),
                _ => Reply::html(403, pages::login(Some("Your session ended: log in again."))),
            };
        };
        match req.method.as_str() {
            "GET" => self.get(path, &csrf).await,
            "POST" => {
                let f = form(&req.body);
                if !f.get("csrf").is_some_and(|c| auth::same(c, &csrf)) {
                    return Reply::html(
                        403,
                        pages::message("Invalid form token. Go back and reload."),
                    );
                }
                if path == "/logout" {
                    self.sessions.remove(&token);
                    let mut r = Reply::redirect("/");
                    r.cookie = Some(format!(
                        "{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"
                    ));
                    return r;
                }
                self.post(path, &f).await
            }
            _ => Reply::html(405, pages::message("Method not allowed.")),
        }
    }

    async fn login(&self, req: &IncomingRequest, client: &[u8; 32], now: Instant) -> Reply {
        // Counted as a failure up front (atomically with the check), so connections queued
        // on the verification semaphore cannot exceed the limits; refunded on success.
        if !self.limiter.reserve(client, now) {
            return Reply::html(
                429,
                pages::login(Some(
                    "Too many failed attempts. Wait 15 minutes before trying again.",
                )),
            );
        }
        let Some(phc) = (self.hash)() else {
            self.limiter.refund(client, now);
            return Reply::html(403, pages::message("No password is set."));
        };
        let password = form(&req.body).remove("password").unwrap_or_default();
        let ok = {
            let _one = self.verifying.acquire().await;
            tokio::task::spawn_blocking(move || auth::verify(&password, &phc))
                .await
                .unwrap_or(false)
        };
        if !ok {
            // A fixed delay on top of Argon2: slows scripted guessing further.
            tokio::time::sleep(Duration::from_secs(1)).await;
            return Reply::html(401, pages::login(Some("Wrong password.")));
        }
        self.limiter.refund(client, now);
        self.limiter.succeeded(client);
        let (token, _) = self.sessions.create(now);
        let mut r = Reply::redirect("/");
        r.cookie = Some(format!(
            "{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/"
        ));
        r
    }

    async fn get(&self, path: &str, csrf: &str) -> Reply {
        match path {
            "/" => {
                let status = self.api.status().await.ok();
                let list = self.api.list().await.unwrap_or_default();
                Reply::html(200, pages::dashboard(status.as_ref(), &list, csrf))
            }
            "/quarantine" => {
                let q = self.api.quarantine().await.unwrap_or_default();
                Reply::html(200, pages::quarantine(&q, csrf))
            }
            _ => Reply::html(404, pages::message("Not found.")),
        }
    }

    async fn post(&self, path: &str, f: &std::collections::HashMap<String, String>) -> Reply {
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let r = match parts.as_slice() {
            ["add"] => {
                let link = f.get("link").map(|s| s.trim()).unwrap_or_default();
                if link.is_empty() {
                    return Reply::redirect("/");
                }
                self.api
                    .add(AddRequest {
                        source: AddSource::Link(link.to_owned()),
                        save_dir: None,
                        paused: false,
                        sequential: None,
                        choose_files: false,
                        network: Default::default(),
                    })
                    .await
                    .map(|_| ())
            }
            ["t", id, "pause"] => self.api.pause(id).await,
            ["t", id, "resume"] => self.api.resume(id).await,
            ["t", id, "remove"] => {
                let delete = f.get("delete").is_some_and(|v| v == "yes");
                self.api.remove(id, delete).await
            }
            ["limits"] => {
                let kib = |k: &str| {
                    f.get(k)
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .unwrap_or(0)
                        .saturating_mul(1024)
                };
                self.api.set_global_limits(kib("down"), kib("up")).await
            }
            ["q", id, action] => {
                let act = match *action {
                    "keep" => QuarantineAction::Keep,
                    "delete" => QuarantineAction::Delete,
                    // Releasing flagged files needs the explicit checkbox.
                    "release" if f.get("confirm").is_some_and(|v| v == "yes") => {
                        QuarantineAction::Release
                    }
                    "release" => {
                        return Reply::html(
                            400,
                            pages::message("Tick the box to confirm the release."),
                        )
                    }
                    _ => return Reply::html(404, pages::message("Not found.")),
                };
                let r = self.api.quarantine_act(id, act).await;
                return match r {
                    Ok(()) => Reply::redirect("/quarantine"),
                    Err(e) => Reply::html(400, pages::message(&e.to_string())),
                };
            }
            _ => return Reply::html(404, pages::message("Not found.")),
        };
        match r {
            Ok(()) => Reply::redirect("/"),
            Err(e) => Reply::html(400, pages::message(&e.to_string())),
        }
    }
}

/// Security headers sent with every answer.
pub const SECURITY_HEADERS: [(&str, &str); 5] = [
    (
        "Content-Security-Policy",
        "default-src 'none'; style-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
    ),
    ("X-Frame-Options", "DENY"),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("Cache-Control", "no-store"),
];

#[async_trait]
impl RemoteHandler for Remote {
    async fn serve(&self, stream: BoxStream, client: [u8; 32]) {
        let Ok(_slot) = self.connections.clone().try_acquire_owned() else {
            return; // too many at once: drop the connection
        };
        let mut r = BufReader::new(stream);
        let limits = Limits {
            max_body: MAX_BODY,
            max_header_bytes: 16 * 1024,
            max_headers: 48,
            timeout: Duration::from_secs(60),
        };
        let reply = match torrente_http::read_request(&mut r, limits).await {
            Ok(req) => self.respond(&req, &client).await,
            Err(_) => Reply::html(400, pages::message("Bad request.")),
        };
        let mut headers: Vec<(&str, &str)> = SECURITY_HEADERS.to_vec();
        headers.push(("Content-Type", reply.content_type));
        if let Some(l) = &reply.location {
            headers.push(("Location", l));
        }
        if let Some(c) = &reply.cookie {
            headers.push(("Set-Cookie", c));
        }
        let _ = tokio::time::timeout(
            Duration::from_secs(60),
            torrente_http::write_response(r.get_mut(), reply.status, &headers, &reply.body),
        )
        .await;
    }

    fn reset(&self) {
        self.logout_all();
    }
}
