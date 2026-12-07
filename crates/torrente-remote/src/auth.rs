//! Password (Argon2id), login rate limiting and sessions.
//!
//! - The password is stored only as an Argon2id PHC string (64 MiB, 3 passes).
//! - Failed logins are limited per client destination *and* globally: a client can make new
//!   I2P destinations cheaply, so the global limit is what really bounds guessing. While
//!   locked, the password is not even checked (no oracle), and only one Argon2 verification
//!   runs at a time (no CPU exhaustion).
//! - Sessions are 256-bit random tokens kept in memory only (a restart logs everyone out),
//!   with an idle timeout; each has its own CSRF token for forms.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use subtle::ConstantTimeEq;

pub const MIN_PASSWORD_CHARS: usize = 12;
/// Failure window for the rate limits.
pub const WINDOW: Duration = Duration::from_secs(15 * 60);
pub const SESSION_IDLE: Duration = Duration::from_secs(12 * 60 * 60);
const MAX_SESSIONS: usize = 32;

fn argon2() -> Argon2<'static> {
    let params = Params::new(64 * 1024, 3, 1, None).expect("valid Argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Why a password is refused (`None` = acceptable).
pub fn weak(password: &str) -> Option<&'static str> {
    let n = password.chars().count();
    if n < MIN_PASSWORD_CHARS {
        return Some("use at least 12 characters (a few random words work well)");
    }
    if n > 1024 {
        return Some("that password is too long");
    }
    let distinct: std::collections::HashSet<char> = password.chars().collect();
    if distinct.len() < 6 {
        return Some("too repetitive: use more different characters");
    }
    // Short passwords need variety; long ones (several words) are strong by length.
    if n < 16 {
        let classes = [
            password.chars().any(|c| c.is_lowercase()),
            password.chars().any(|c| c.is_uppercase()),
            password.chars().any(|c| c.is_ascii_digit()),
            password.chars().any(|c| !c.is_alphanumeric()),
        ];
        if classes.iter().filter(|x| **x).count() < 3 {
            return Some(
                "under 16 characters, mix at least three of: lowercase, uppercase, digits, symbols",
            );
        }
    }
    None
}

/// Argon2id PHC string for `password`.
pub fn hash(password: &str) -> Result<String, String> {
    if let Some(w) = weak(password) {
        return Err(w.into());
    }
    let salt = SaltString::generate(&mut OsRng);
    argon2()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

/// Checks `password` against a PHC string (only Argon2id hashes are accepted).
pub fn verify(password: &str, phc: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    if parsed.algorithm.as_str() != "argon2id" || password.len() > 4096 {
        return false;
    }
    argon2()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Failed-login accounting.
pub struct Limiter {
    max_per_client: u32,
    max_global: u32,
    clients: Mutex<HashMap<[u8; 32], Vec<Instant>>>,
    global: Mutex<Vec<Instant>>,
}

impl Limiter {
    /// `max_attempts` per client per window; four times that across all clients.
    pub fn new(max_attempts: u32) -> Limiter {
        let m = max_attempts.clamp(1, 100);
        Limiter {
            max_per_client: m,
            max_global: m * 4,
            clients: Mutex::new(HashMap::new()),
            global: Mutex::new(Vec::new()),
        }
    }

    fn prune(v: &mut Vec<Instant>, now: Instant) {
        v.retain(|t| now.saturating_duration_since(*t) < WINDOW);
    }

    /// Whether `client` may try a password now.
    pub fn allowed(&self, client: &[u8; 32], now: Instant) -> bool {
        let mut g = self.global.lock().expect("limiter");
        Self::prune(&mut g, now);
        if g.len() as u32 >= self.max_global {
            return false;
        }
        let mut c = self.clients.lock().expect("limiter");
        c.retain(|_, v| {
            Self::prune(v, now);
            !v.is_empty()
        });
        c.get(client)
            .is_none_or(|v| (v.len() as u32) < self.max_per_client)
    }

    pub fn failed(&self, client: &[u8; 32], now: Instant) {
        let mut g = self.global.lock().expect("limiter");
        let mut c = self.clients.lock().expect("limiter");
        Self::record(&mut g, &mut c, client, now);
    }

    fn record(
        g: &mut Vec<Instant>,
        c: &mut HashMap<[u8; 32], Vec<Instant>>,
        client: &[u8; 32],
        now: Instant,
    ) {
        g.push(now);
        if c.len() < 10_000 || c.contains_key(client) {
            c.entry(*client).or_default().push(now);
        }
    }

    /// Atomically checks the limits and, if allowed, counts the attempt as failed until
    /// [`Limiter::refund`] says otherwise. Use this around a password check.
    pub fn reserve(&self, client: &[u8; 32], now: Instant) -> bool {
        let mut g = self.global.lock().expect("limiter");
        Self::prune(&mut g, now);
        if g.len() as u32 >= self.max_global {
            return false;
        }
        let mut c = self.clients.lock().expect("limiter");
        c.retain(|_, v| {
            Self::prune(v, now);
            !v.is_empty()
        });
        if c.get(client)
            .is_some_and(|v| v.len() as u32 >= self.max_per_client)
        {
            return false;
        }
        Self::record(&mut g, &mut c, client, now);
        true
    }

    /// Takes back an attempt made with [`Limiter::reserve`] (the password was right).
    pub fn refund(&self, client: &[u8; 32], at: Instant) {
        let mut g = self.global.lock().expect("limiter");
        if let Some(i) = g.iter().rposition(|t| *t == at) {
            g.remove(i);
        }
        let mut c = self.clients.lock().expect("limiter");
        if let Some(v) = c.get_mut(client) {
            if let Some(i) = v.iter().rposition(|t| *t == at) {
                v.remove(i);
            }
        }
    }

    pub fn succeeded(&self, client: &[u8; 32]) {
        self.clients.lock().expect("limiter").remove(client);
    }
}

fn token() -> String {
    let b: [u8; 32] = rand::random();
    data_encoding::BASE64URL_NOPAD.encode(&b)
}

struct Session {
    csrf: String,
    last: Instant,
}

/// Logged-in sessions, in memory.
#[derive(Default)]
pub struct Sessions {
    map: Mutex<HashMap<String, Session>>,
}

impl Sessions {
    /// A new session: (cookie token, CSRF token).
    pub fn create(&self, now: Instant) -> (String, String) {
        let mut m = self.map.lock().expect("sessions");
        m.retain(|_, s| now.saturating_duration_since(s.last) < SESSION_IDLE);
        if m.len() >= MAX_SESSIONS {
            // Drop the least recently used.
            if let Some(k) = m.iter().min_by_key(|(_, s)| s.last).map(|(k, _)| k.clone()) {
                m.remove(&k);
            }
        }
        let (t, c) = (token(), token());
        m.insert(
            t.clone(),
            Session {
                csrf: c.clone(),
                last: now,
            },
        );
        (t, c)
    }

    /// The CSRF token of a valid session (and refreshes it).
    pub fn check(&self, token: &str, now: Instant) -> Option<String> {
        let mut m = self.map.lock().expect("sessions");
        // Constant-time comparison against every key: the lookup must not leak a prefix.
        let key = m
            .keys()
            .find(|k| bool::from(k.as_bytes().ct_eq(token.as_bytes())))
            .cloned()?;
        let s = m.get_mut(&key)?;
        if now.saturating_duration_since(s.last) >= SESSION_IDLE {
            m.remove(&key);
            return None;
        }
        s.last = now;
        Some(s.csrf.clone())
    }

    pub fn remove(&self, token: &str) {
        self.map.lock().expect("sessions").remove(token);
    }

    pub fn clear(&self) {
        self.map.lock().expect("sessions").clear();
    }
}

/// Constant-time equality for CSRF tokens.
pub fn same(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_policy_and_argon2id() {
        assert!(weak("short").is_some());
        assert!(weak("aaaaaaaaaaaaaaaa").is_some());
        assert!(weak("correct horse battery").is_none());
        assert!(weak("password1234").is_some(), "short and only two kinds");
        assert!(weak("Pa55word-1234").is_none());
        let h = hash("correct horse battery").unwrap();
        assert!(h.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"), "{h}");
        assert!(verify("correct horse battery", &h));
        assert!(!verify("correct horse batterY", &h));
        assert!(!verify("x", "not a hash"));
        // Other algorithms are refused even if the password matches.
        let argon2i = Argon2::new(Algorithm::Argon2i, Version::V0x13, Params::default())
            .hash_password(b"correct horse battery", &SaltString::generate(&mut OsRng))
            .unwrap()
            .to_string();
        assert!(!verify("correct horse battery", &argon2i));
        assert!(hash("abc").is_err());
    }

    #[test]
    fn limits_per_client_and_globally() {
        let l = Limiter::new(3);
        let t = Instant::now();
        let (a, b) = ([1u8; 32], [2u8; 32]);
        for _ in 0..3 {
            assert!(l.allowed(&a, t));
            l.failed(&a, t);
        }
        assert!(!l.allowed(&a, t), "client locked");
        assert!(l.allowed(&b, t), "others still allowed");
        // Global: 12 failures from many destinations lock everyone.
        for i in 0..9u8 {
            l.failed(&[10 + i; 32], t);
        }
        assert!(!l.allowed(&[99; 32], t));
        assert!(l.allowed(&a, t + WINDOW), "window passed");
        l.succeeded(&a);
    }

    #[test]
    fn reservations_are_atomic_and_refundable() {
        let l = Limiter::new(2);
        let t = Instant::now();
        let c = [7u8; 32];
        // Two concurrent attempts reserve both slots; a third is refused before any check.
        assert!(l.reserve(&c, t));
        assert!(l.reserve(&c, t));
        assert!(!l.reserve(&c, t));
        // One turned out right: its slot comes back.
        l.refund(&c, t);
        assert!(l.reserve(&c, t));
        assert!(!l.reserve(&c, t));
        // Global: 8 reservations from different clients lock everyone.
        let l = Limiter::new(2);
        for i in 0..8u8 {
            assert!(l.reserve(&[i; 32], t));
        }
        assert!(!l.reserve(&[200; 32], t));
    }

    #[test]
    fn sessions_expire_and_tokens_are_random() {
        let s = Sessions::default();
        let t = Instant::now();
        let (tok, csrf) = s.create(t);
        assert_eq!(tok.len(), 43);
        assert_ne!(tok, csrf);
        assert_eq!(s.check(&tok, t).as_deref(), Some(csrf.as_str()));
        assert!(s.check("nope", t).is_none());
        assert!(s.check(&tok, t + SESSION_IDLE).is_none(), "idle timeout");
        let (tok2, _) = s.create(t);
        s.remove(&tok2);
        assert!(s.check(&tok2, t).is_none());
        assert!(same("abc", "abc") && !same("abc", "abd"));
    }
}
