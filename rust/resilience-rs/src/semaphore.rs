//! Per-account semaphore for concurrency limiting.
//! Port of `internal/resilience/semaphore.go`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_MAX_CONCURRENCY: i32 = 3;
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
pub const DEFAULT_MAX_QUEUE_SIZE: i32 = 20;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(DEFAULT_TIMEOUT_SECS);

/// Error returned when a semaphore slot cannot be acquired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcquireError {
    /// The queue was full or the wait timed out.
    Capacity,
    /// The caller's cancellation token was triggered.
    Cancelled,
    /// The wait timed out before a slot became available.
    Timeout,
}

impl std::fmt::Display for AcquireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AcquireError::Capacity => write!(f, "semaphore capacity reached"),
            AcquireError::Cancelled => write!(f, "context cancelled"),
            AcquireError::Timeout => write!(f, "semaphore timeout"),
        }
    }
}

impl std::error::Error for AcquireError {}

/// Cancellation token for `acquire`. Mirrors `context.Context.Done()`.
#[derive(Clone, Default, Debug)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Configures a gate. Zero values take the defaults.
#[derive(Clone, Debug)]
pub struct SemaphoreOptions {
    pub max_concurrency: i32,
    pub timeout: Duration,
    pub max_queue_size: i32,
}

impl Default for SemaphoreOptions {
    fn default() -> Self {
        SemaphoreOptions {
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            timeout: DEFAULT_TIMEOUT,
            max_queue_size: DEFAULT_MAX_QUEUE_SIZE,
        }
    }
}

/// One slot in the gate's wait queue.
struct Slot {
    ready: bool,
    release: Option<Release>,
}

/// Mutable state of one gate.
struct GateState {
    running: i32,
    max_concurrency: i32,
    queue: Vec<Arc<Mutex<Slot>>>,
    blocked_until: SystemTime,
}

/// One gate, keyed by provider:account:proxy.
struct Gate {
    mu: Mutex<GateState>,
    cvar: Condvar,
}

static SEM_MU: LazyLock<Mutex<HashMap<String, Arc<Gate>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn gate_for(key: &str, max_concurrency: i32) -> Arc<Gate> {
    let mut m = SEM_MU.lock().unwrap();
    if let Some(g) = m.get(key) {
        let mut gs = g.mu.lock().unwrap();
        gs.max_concurrency = max_concurrency;
        return g.clone();
    }
    let g = Arc::new(Gate {
        mu: Mutex::new(GateState {
            running: 0,
            max_concurrency,
            queue: Vec::new(),
            blocked_until: UNIX_EPOCH,
        }),
        cvar: Condvar::new(),
    });
    m.insert(key.to_string(), g.clone());
    g
}

/// Removes a gate from the registry when it is idle.
fn cleanup_gate(key: &str, g: &Arc<Gate>) {
    let gm = g.mu.lock().unwrap();
    let idle = gm.running == 0
        && gm.queue.is_empty()
        && (gm.blocked_until == UNIX_EPOCH || SystemTime::now() >= gm.blocked_until);
    drop(gm);
    if !idle {
        return;
    }
    let mut m = SEM_MU.lock().unwrap();
    let gm = g.mu.lock().unwrap();
    let still_idle = gm.running == 0
        && gm.queue.is_empty()
        && (gm.blocked_until == UNIX_EPOCH || SystemTime::now() >= gm.blocked_until);
    if still_idle && m.get(key).is_some_and(|v| Arc::ptr_eq(v, g)) {
        m.remove(key);
    }
}

/// Releases one semaphore slot. Calling `release()` or dropping the value
/// decrements the running count and drains the queue. Idempotent.
pub struct Release {
    key: String,
    gate: Arc<Gate>,
    released: AtomicBool,
}

impl Release {
    fn new(key: String, gate: Arc<Gate>) -> Self {
        Release {
            key,
            gate,
            released: AtomicBool::new(false),
        }
    }

    /// Releases the slot. Safe to call multiple times.
    pub fn release(&self) {
        self.release_inner();
    }

    fn release_inner(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.key.is_empty() {
            return;
        }
        let mut gm = self.gate.mu.lock().unwrap();
        gm.running -= 1;
        let key = self.key.clone();
        let gate = Arc::clone(&self.gate);
        drop(gm);
        drain(&key, &gate);
        cleanup_gate(&key, &gate);
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        self.release_inner();
    }
}

fn make_release(key: String, gate: Arc<Gate>) -> Release {
    Release::new(key, gate)
}

/// Wakes queued waiters up to the concurrency cap.
fn drain(key: &str, g: &Arc<Gate>) {
    loop {
        let mut gm = g.mu.lock().unwrap();
        if gm.queue.is_empty() || gm.running >= gm.max_concurrency {
            return;
        }
        if gm.blocked_until != UNIX_EPOCH && SystemTime::now() < gm.blocked_until {
            return;
        }
        let slot = gm.queue.remove(0);
        gm.running += 1;
        let slot_clone = Arc::clone(&slot);
        drop(gm);
        {
            let mut s = slot_clone.lock().unwrap();
            s.ready = true;
            s.release = Some(make_release(key.to_string(), Arc::clone(g)));
        }
        g.cvar.notify_one();
    }
}

/// Builds the gate key. proxyHash separates accounts that share a proxy so one
/// dead proxy's limit does not throttle another's.
pub fn semaphore_key(provider: &str, account_key: &str, proxy_hash: &str) -> String {
    let proxy_hash = if proxy_hash.is_empty() {
        "direct"
    } else {
        proxy_hash
    };
    format!("{}:{}:{}", provider, account_key, proxy_hash)
}

/// Reserves a slot and returns the release function.
///
/// A MaxConcurrency of <= 0 bypasses the limiter entirely, returning a no-op
/// release.
pub fn acquire(
    cancel_token: &CancellationToken,
    key: &str,
    opts: SemaphoreOptions,
) -> Result<Release, AcquireError> {
    if opts.max_concurrency <= 0 {
        return Ok(make_release(
            String::new(),
            Arc::new(Gate {
                mu: Mutex::new(GateState {
                    running: 0,
                    max_concurrency: 0,
                    queue: Vec::new(),
                    blocked_until: UNIX_EPOCH,
                }),
                cvar: Condvar::new(),
            }),
        ));
    }

    let timeout = if opts.timeout <= Duration::ZERO {
        DEFAULT_TIMEOUT
    } else {
        opts.timeout
    };
    let max_queue = if opts.max_queue_size <= 0 {
        DEFAULT_MAX_QUEUE_SIZE
    } else {
        opts.max_queue_size
    };

    let g = gate_for(key, opts.max_concurrency);

    // Fast path: a free slot and no active block.
    {
        let gm = g.mu.lock().unwrap();
        let blocked = gm.blocked_until != UNIX_EPOCH && SystemTime::now() < gm.blocked_until;
        if !blocked && gm.running < gm.max_concurrency {
            drop(gm);
            let mut gm2 = g.mu.lock().unwrap();
            if gm2.running < gm2.max_concurrency {
                gm2.running += 1;
                return Ok(make_release(key.to_string(), Arc::clone(&g)));
            }
            // Someone else took the slot; fall through to the queue.
        }
    }

    // A full queue is refused outright rather than waiting for a timeout.
    {
        let gm = g.mu.lock().unwrap();
        if gm.queue.len() >= max_queue as usize {
            return Err(AcquireError::Capacity);
        }
    }

    let slot = Arc::new(Mutex::new(Slot {
        ready: false,
        release: None,
    }));
    let slot_clone = Arc::clone(&slot);

    {
        let mut gm = g.mu.lock().unwrap();
        gm.queue.push(Arc::clone(&slot));
    }

    let deadline = Instant::now() + timeout;

    loop {
        // Check if our slot is ready (while holding the gate lock to avoid
        // lost wakeups with drain()).
        {
            let mut gm = g.mu.lock().unwrap();
            let mut s = slot_clone.lock().unwrap();
            if s.ready {
                let release = s.release.take().unwrap();
                gm.queue.retain(|w| !Arc::ptr_eq(w, &slot));
                drop(gm);
                return Ok(release);
            }
            drop(gm);
        }

        // Cancellation wins.
        if cancel_token.is_cancelled() {
            let mut gm = g.mu.lock().unwrap();
            gm.queue.retain(|w| !Arc::ptr_eq(w, &slot));
            drop(gm);
            return Err(AcquireError::Cancelled);
        }

        // Timeout.
        let now = Instant::now();
        if now >= deadline {
            let mut gm = g.mu.lock().unwrap();
            gm.queue.retain(|w| !Arc::ptr_eq(w, &slot));
            drop(gm);
            return Err(AcquireError::Timeout);
        }

        let remaining = deadline - now;
        let gm = g.mu.lock().unwrap();
        let _gm = g.cvar.wait_timeout(gm, remaining).unwrap();
        // Loop back to re-check all conditions.
    }
}

/// Holds every request on a gate for the given duration. Used when an account
/// returns 429 so queued and future requests wait instead of piling on.
///
/// The gate is created if it does not exist yet.
pub fn block(key: &str, duration: Duration) {
    if duration <= Duration::ZERO {
        return;
    }
    let g = gate_for(key, DEFAULT_MAX_CONCURRENCY);
    let until = SystemTime::now() + duration;
    {
        let mut gm = g.mu.lock().unwrap();
        if gm.blocked_until < until {
            gm.blocked_until = until;
        }
    }
    // Wake up when the block expires so queued waiters are not stuck until the
    // next Acquire call.
    let g_clone = Arc::clone(&g);
    let key_owned = key.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(duration);
        drain(&key_owned, &g_clone);
        cleanup_gate(&key_owned, &g_clone);
    });
}

/// Snapshot of one gate, for the dashboard.
#[derive(Clone, Debug)]
pub struct SemaphoreStat {
    pub key: String,
    pub running: i32,
    pub queued: i32,
    pub max_concurrency: i32,
    pub blocked_until: Option<String>,
}

/// Returns a snapshot of every live gate.
pub fn semaphore_stats() -> Vec<SemaphoreStat> {
    let m = SEM_MU.lock().unwrap();
    let gates: Vec<(String, Arc<Gate>)> = m.iter().map(|(k, g)| (k.clone(), g.clone())).collect();
    drop(m);

    let mut out = Vec::with_capacity(gates.len());
    for (key, g) in gates {
        let gm = g.mu.lock().unwrap();
        let mut blocked_until = None;
        if gm.blocked_until != UNIX_EPOCH && SystemTime::now() < gm.blocked_until {
            blocked_until = Some(
                gm.blocked_until
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
                    .to_string(),
            );
        }
        out.push(SemaphoreStat {
            key,
            running: gm.running,
            queued: gm.queue.len() as i32,
            max_concurrency: gm.max_concurrency,
            blocked_until,
        });
    }
    out
}

/// Clears every gate. Used by tests.
pub fn reset_semaphores() {
    let mut m = SEM_MU.lock().unwrap();
    *m = HashMap::new();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn test_semaphore_key() {
        assert_eq!(semaphore_key("p", "a", ""), "p:a:direct");
        assert_eq!(semaphore_key("p", "a", "h"), "p:a:h");
        assert_ne!(semaphore_key("p", "a", "h"), semaphore_key("p", "b", "h"));
    }

    #[test]
    fn test_acquire_releases_slot() {
        let release = acquire(
            &CancellationToken::new(),
            "k1",
            SemaphoreOptions {
                max_concurrency: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let running = semaphore_stats()
            .iter()
            .find(|s| s.key == "k1")
            .map(|s| s.running)
            .unwrap_or(0);
        assert_eq!(running, 1, "running = {}, want 1 after Acquire", running);
        release.release();
        assert!(
            semaphore_stats().iter().all(|s| s.key != "k1"),
            "idle gate was not cleaned up"
        );
    }

    #[test]
    fn test_acquire_is_idempotent() {
        let release = acquire(
            &CancellationToken::new(),
            "k2",
            SemaphoreOptions {
                max_concurrency: 1,
                ..Default::default()
            },
        )
        .unwrap();
        release.release();
        release.release(); // idempotent
        for s in &semaphore_stats() {
            if s.key == "k2" {
                assert_eq!(
                    s.running, 0,
                    "running = {}, want 0 after two releases",
                    s.running
                );
            }
        }
    }

    #[test]
    fn test_acquire_zero_concurrency_bypasses() {
        let release = acquire(
            &CancellationToken::new(),
            "k3",
            SemaphoreOptions {
                max_concurrency: 0,
                ..Default::default()
            },
        )
        .unwrap();
        release.release();
        assert!(
            semaphore_stats().iter().all(|s| s.key != "k3"),
            "a bypassed gate was registered"
        );
    }

    #[test]
    fn test_acquire_queues_beyond_cap() {
        let first = acquire(
            &CancellationToken::new(),
            "k4",
            SemaphoreOptions {
                max_concurrency: 1,
                timeout: Duration::from_secs(5),
                ..Default::default()
            },
        )
        .unwrap();

        let got_slot = std::sync::Arc::new(AtomicBool::new(false));
        let got_slot_clone = got_slot.clone();
        let handle = thread::spawn(move || {
            let release = acquire(
                &CancellationToken::new(),
                "k4",
                SemaphoreOptions {
                    max_concurrency: 1,
                    timeout: Duration::from_secs(5),
                    ..Default::default()
                },
            );
            match release {
                Ok(r) => {
                    got_slot_clone.store(true, std::sync::atomic::Ordering::SeqCst);
                    r.release();
                }
                Err(e) => panic!("second Acquire: {}", e),
            }
        });

        thread::sleep(Duration::from_millis(100));
        let queued = semaphore_stats()
            .iter()
            .find(|s| s.key == "k4")
            .map(|s| s.queued)
            .unwrap_or(0);
        assert_eq!(queued, 1, "queued = {}, want 1 while cap is held", queued);
        assert!(
            !got_slot.load(std::sync::atomic::Ordering::SeqCst),
            "second caller got a slot while first still held it"
        );

        drop(first);
        handle.join().unwrap();
        assert!(
            got_slot.load(std::sync::atomic::Ordering::SeqCst),
            "second caller never got a slot after first released"
        );
    }

    #[test]
    fn test_acquire_full_queue_refused() {
        let held = acquire(
            &CancellationToken::new(),
            "k5",
            SemaphoreOptions {
                max_concurrency: 1,
                ..Default::default()
            },
        )
        .unwrap();

        // Fill the queue with waiters that will not be satisfied (run in background
        // threads so they are all queued simultaneously).
        let mut handles = Vec::new();
        for _ in 0..3 {
            let handle = thread::spawn(move || {
                let _ = acquire(
                    &CancellationToken::new(),
                    "k5",
                    SemaphoreOptions {
                        max_concurrency: 1,
                        max_queue_size: 3,
                        timeout: Duration::from_millis(200),
                    },
                );
            });
            handles.push(handle);
        }
        // Give the threads time to enqueue.
        thread::sleep(Duration::from_millis(100));

        // The queue is now full (or draining); the next caller must be refused
        // outright rather than waiting.
        let err = acquire(
            &CancellationToken::new(),
            "k5",
            SemaphoreOptions {
                max_concurrency: 1,
                max_queue_size: 1,
                timeout: Duration::from_millis(100),
            },
        );
        assert!(
            matches!(err, Err(AcquireError::Capacity)),
            "Acquire on full queue error, want ErrSemaphoreCapacity"
        );
        // Wait for background threads to finish.
        for h in handles {
            let _ = h.join();
        }
        drop(held);
    }

    #[test]
    fn test_acquire_timeout() {
        let held = acquire(
            &CancellationToken::new(),
            "k6",
            SemaphoreOptions {
                max_concurrency: 1,
                ..Default::default()
            },
        )
        .unwrap();

        let start = std::time::Instant::now();
        let err = acquire(
            &CancellationToken::new(),
            "k6",
            SemaphoreOptions {
                max_concurrency: 1,
                timeout: Duration::from_millis(150),
                ..Default::default()
            },
        );
        // Go wraps both queue-full and timeout errors as ErrSemaphoreCapacity.
        assert!(
            matches!(
                err,
                Err(AcquireError::Capacity) | Err(AcquireError::Timeout)
            ),
            "Acquire error, want ErrSemaphoreCapacity (queue full or timeout)"
        );
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(100),
            "Acquire returned after {:?}, want it to wait for the timeout",
            elapsed
        );
        drop(held);
    }

    #[test]
    fn test_acquire_context_cancel() {
        let held = acquire(
            &CancellationToken::new(),
            "k7",
            SemaphoreOptions {
                max_concurrency: 1,
                ..Default::default()
            },
        )
        .unwrap();

        let token = CancellationToken::new();
        let token_clone = token.clone();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            token_clone.cancel();
        });

        let err = acquire(
            &token,
            "k7",
            SemaphoreOptions {
                max_concurrency: 1,
                timeout: Duration::from_secs(5),
                ..Default::default()
            },
        );
        assert!(
            matches!(err, Err(AcquireError::Cancelled)),
            "Acquire error, want context.Canceled"
        );
        handle.join().unwrap();
        drop(held);
    }

    #[test]
    fn test_block_holds_requests() {
        let key = "k8";
        block(key, Duration::from_millis(300));

        let start = std::time::Instant::now();
        let release = acquire(
            &CancellationToken::new(),
            key,
            SemaphoreOptions {
                max_concurrency: 1,
                timeout: Duration::from_secs(2),
                ..Default::default()
            },
        )
        .unwrap();
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(200),
            "Acquire ran after {:?}, want it to wait for the block to expire",
            elapsed
        );
        release.release();
    }

    #[test]
    fn test_block_extends_rather_than_shortens() {
        let key = "k9";
        block(key, Duration::from_millis(100));
        block(key, Duration::from_millis(400));
        thread::sleep(Duration::from_millis(150));

        let start = std::time::Instant::now();
        let release = acquire(
            &CancellationToken::new(),
            key,
            SemaphoreOptions {
                max_concurrency: 1,
                timeout: Duration::from_secs(2),
                ..Default::default()
            },
        )
        .unwrap();
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(100),
            "Acquire ran after {:?}, want the longer block to still apply",
            elapsed
        );
        release.release();
    }

    #[test]
    fn test_block_zero_is_noop() {
        block("k10", Duration::ZERO);
        let release = acquire(
            &CancellationToken::new(),
            "k10",
            SemaphoreOptions {
                max_concurrency: 1,
                ..Default::default()
            },
        )
        .unwrap();
        release.release();
    }

    #[test]
    fn test_semaphore_stats_reports_block() {
        let key = "k11";
        block(key, Duration::from_millis(500));
        let mut found = false;
        for s in &semaphore_stats() {
            if s.key == key {
                found = true;
                assert!(
                    s.blocked_until.is_some(),
                    "BlockedUntil is empty while a block is live"
                );
            }
        }
        assert!(found, "SemaphoreStats() is missing the blocked gate");
    }
}
