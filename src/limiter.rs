//! A shareable token-bucket style bandwidth limiter.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

struct Bucket {
    /// Bytes per second. Zero means unlimited.
    rate: u64,
    tokens: f64,
    last: Instant,
}

pub struct RateLimiter {
    bucket: Mutex<Bucket>,
}

impl RateLimiter {
    pub fn new(bytes_per_sec: u64) -> Self {
        Self {
            bucket: Mutex::new(Bucket {
                rate: bytes_per_sec,
                tokens: bytes_per_sec as f64,
                last: Instant::now(),
            }),
        }
    }

    /// Changes the limit at runtime (0 disables limiting).
    pub fn set_rate(&self, bytes_per_sec: u64) {
        let mut b = self.bucket.lock().unwrap();
        b.rate = bytes_per_sec;
        b.tokens = b.tokens.min(bytes_per_sec as f64);
    }

    pub fn rate(&self) -> u64 {
        self.bucket.lock().unwrap().rate
    }

    /// Accounts for `n` bytes and sleeps if the budget is exhausted.
    /// Returns early when `cancel` fires.
    pub async fn acquire(&self, n: u64, cancel: &CancellationToken) {
        let wait = {
            let mut b = self.bucket.lock().unwrap();
            if b.rate == 0 {
                b.last = Instant::now();
                return;
            }
            let now = Instant::now();
            let elapsed = now.duration_since(b.last).as_secs_f64();
            b.last = now;
            let rate = b.rate as f64;
            b.tokens = (b.tokens + elapsed * rate).min(rate);
            b.tokens -= n as f64;
            if b.tokens < 0.0 {
                Some(Duration::from_secs_f64((-b.tokens / rate).min(30.0)))
            } else {
                None
            }
        };
        if let Some(wait) = wait {
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = cancel.cancelled() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unlimited_does_not_wait() {
        let limiter = RateLimiter::new(0);
        let token = CancellationToken::new();
        let start = Instant::now();
        limiter.acquire(10_000_000, &token).await;
        assert!(start.elapsed() < Duration::from_millis(50));
    }

    #[tokio::test]
    async fn limited_waits() {
        let limiter = RateLimiter::new(100_000);
        let token = CancellationToken::new();
        let start = Instant::now();
        limiter.acquire(100_000, &token).await; // consumes the initial burst
        limiter.acquire(50_000, &token).await; // needs ~0.5s
        assert!(start.elapsed() >= Duration::from_millis(400));
    }
}
