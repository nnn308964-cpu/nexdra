//! Injectable monotonic clock (milliseconds). Rate windows, deadlines and cooldowns use this, never wall-clock time.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub trait Clock: Send + Sync {
    /// Milliseconds on a monotonic scale (the origin is arbitrary; only differences are meaningful).
    fn now_ms(&self) -> u64;
}

/// The real clock: monotonic, immune to wall-clock adjustments.
pub struct SystemClock {
    origin: Instant,
}
impl SystemClock {
    pub fn new() -> SystemClock {
        SystemClock { origin: Instant::now() }
    }
}
impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}
impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.origin.elapsed().as_millis() as u64
    }
}

/// A deterministic clock for tests: time moves only when told to.
#[derive(Clone, Default)]
pub struct FakeClock {
    now: Arc<AtomicU64>,
}
impl FakeClock {
    pub fn new(start_ms: u64) -> FakeClock {
        FakeClock { now: Arc::new(AtomicU64::new(start_ms)) }
    }
    pub fn advance(&self, ms: u64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }
    pub fn set(&self, ms: u64) {
        self.now.store(ms, Ordering::SeqCst);
    }
}
impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}
