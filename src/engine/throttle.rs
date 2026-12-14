use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Debug)]
struct BucketState {
    tokens: f64,
    last_refill: Instant,
}

/// Async token-bucket rate limiter supporting runtime KB/s changes (`0` = unlimited).
#[derive(Debug)]
pub struct RateLimiter {
    bytes_per_sec: AtomicU64,
    bucket: Mutex<BucketState>,
}

impl RateLimiter {
    pub fn new_kbps(kbps: u64) -> Self {
        let bps = kbps.saturating_mul(1024);
        Self {
            bytes_per_sec: AtomicU64::new(bps),
            bucket: Mutex::new(BucketState {
                tokens: bps as f64,
                last_refill: Instant::now(),
            }),
        }
    }

    pub fn set_kbps(&self, kbps: u64) {
        let bps = kbps.saturating_mul(1024);
        self.bytes_per_sec.store(bps, Ordering::Relaxed);
        let mut state = self.bucket.lock();
        state.tokens = (bps as f64).min(state.tokens.max(bps as f64 * 0.25));
        state.last_refill = Instant::now();
    }

    pub fn kbps(&self) -> u64 {
        self.bytes_per_sec.load(Ordering::Relaxed) / 1024
    }

    /// Consumes `bytes` tokens, sleeping if throttled, or returning `false` if cancelled.
    pub async fn acquire_or_cancel(
        &self,
        bytes: usize,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> bool {
        if bytes == 0 {
            return !*cancel_rx.borrow();
        }

        let mut remaining = bytes as f64;
        while remaining > 0.0 {
            if *cancel_rx.borrow() {
                return false;
            }

            let rate = self.bytes_per_sec.load(Ordering::Relaxed);
            if rate == 0 {
                return true;
            }

            let rate_f = rate as f64;
            let capacity = rate_f.max(65_536.0);
            let slice = remaining.min(capacity * 0.5);

            let sleep_dur = {
                let mut state = self.bucket.lock();
                let now = Instant::now();
                let elapsed = now.duration_since(state.last_refill).as_secs_f64();
                if elapsed > 0.0 {
                    state.tokens = (state.tokens + elapsed * rate_f).min(capacity);
                    state.last_refill = now;
                }

                if state.tokens >= slice {
                    state.tokens -= slice;
                    remaining -= slice;
                    None
                } else {
                    let deficit = slice - state.tokens;
                    // Cap single sleep interval so speed-cap increases or cancellations react quickly.
                    let wait_secs = (deficit / rate_f).clamp(0.002, 0.10);
                    Some(Duration::from_secs_f64(wait_secs))
                }
            };

            if let Some(dur) = sleep_dur {
                tokio::select! {
                    _ = tokio::time::sleep(dur) => {}
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            return false;
                        }
                    }
                }
            }
        }

        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unlimited_limiter_does_not_block() {
        let limiter = RateLimiter::new_kbps(0);
        let (_tx, mut rx) = watch::channel(false);
        let start = Instant::now();
        assert!(limiter.acquire_or_cancel(1024 * 1024, &mut rx).await);
        assert!(start.elapsed() < Duration::from_millis(50));
    }

    #[tokio::test]
    async fn limiter_enforces_rate_and_respects_cancel() {
        let limiter = RateLimiter::new_kbps(100); // 100 KB/s
        let (tx, mut rx) = watch::channel(false);
        // Drain initial bucket burst
        assert!(limiter.acquire_or_cancel(100 * 1024, &mut rx).await);
        let start = Instant::now();
        assert!(limiter.acquire_or_cancel(20 * 1024, &mut rx).await);
        assert!(start.elapsed() >= Duration::from_millis(120));

        // Now verify instant cancel
        let _ = tx.send(true);
        assert!(!limiter.acquire_or_cancel(100 * 1024, &mut rx).await);
    }
}
