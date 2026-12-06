//! Token-bucket rate limiting and rate measurement.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tokio::time::Instant;

/// A token bucket. Rate 0 means unlimited.
#[derive(Debug)]
pub struct RateLimiter {
    inner: Mutex<Bucket>,
}

#[derive(Debug)]
struct Bucket {
    rate: u64,
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    pub fn new(bytes_per_sec: u64) -> Self {
        RateLimiter {
            inner: Mutex::new(Bucket {
                rate: bytes_per_sec,
                tokens: bytes_per_sec as f64,
                last: Instant::now(),
            }),
        }
    }

    pub fn set_rate(&self, bytes_per_sec: u64) {
        let mut b = self.inner.lock().expect("limiter");
        b.rate = bytes_per_sec;
        b.tokens = b.tokens.min(bytes_per_sec as f64);
    }

    pub fn rate(&self) -> u64 {
        self.inner.lock().expect("limiter").rate
    }

    /// Takes `n` bytes worth of tokens, sleeping if the bucket is in deficit.
    pub async fn acquire(&self, n: usize) {
        let wait = {
            let mut b = self.inner.lock().expect("limiter");
            if b.rate == 0 {
                return;
            }
            let now = Instant::now();
            let elapsed = now.duration_since(b.last).as_secs_f64();
            b.last = now;
            // Burst capacity of one second.
            b.tokens = (b.tokens + elapsed * b.rate as f64).min(b.rate as f64);
            b.tokens -= n as f64;
            if b.tokens >= 0.0 {
                return;
            }
            Duration::from_secs_f64(-b.tokens / b.rate as f64)
        };
        tokio::time::sleep(wait).await;
    }
}

/// Byte counter with an exponentially weighted rate, sampled once per second.
#[derive(Debug, Default)]
pub struct Meter {
    total: AtomicU64,
    last_total: AtomicU64,
    /// Bytes per second ×1000 (fixed point) to keep it in an atomic.
    rate_milli: AtomicU64,
}

impl Meter {
    pub fn add(&self, n: u64) {
        self.total.fetch_add(n, Ordering::Relaxed);
    }

    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    /// Call once per `dt`; updates the smoothed rate.
    pub fn tick(&self, dt: Duration) {
        let total = self.total();
        let prev = self.last_total.swap(total, Ordering::Relaxed);
        let inst = (total.saturating_sub(prev)) as f64 / dt.as_secs_f64().max(0.001);
        let old = self.rate_milli.load(Ordering::Relaxed) as f64 / 1000.0;
        // α = 0.3 smooths the bursty arrival of I2P traffic.
        let new = if old == 0.0 {
            inst
        } else {
            old * 0.7 + inst * 0.3
        };
        self.rate_milli
            .store((new * 1000.0) as u64, Ordering::Relaxed);
    }

    /// Smoothed bytes per second.
    pub fn rate(&self) -> u64 {
        self.rate_milli.load(Ordering::Relaxed) / 1000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn limiter_enforces_rate() {
        let l = RateLimiter::new(10_000);
        let start = tokio::time::Instant::now();
        for _ in 0..5 {
            l.acquire(10_000).await;
        }
        // First second is the burst; then ~1 s per 10 kB.
        assert!(start.elapsed() >= Duration::from_secs(3));
    }

    #[tokio::test]
    async fn unlimited_is_free() {
        let l = RateLimiter::new(0);
        let start = Instant::now();
        l.acquire(1 << 30).await;
        assert!(start.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn meter_rates() {
        let m = Meter::default();
        m.add(1000);
        m.tick(Duration::from_secs(1));
        assert_eq!(m.rate(), 1000);
        m.tick(Duration::from_secs(1));
        assert_eq!(m.rate(), 700);
        assert_eq!(m.total(), 1000);
    }
}
