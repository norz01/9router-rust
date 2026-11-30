//! The Rust port of `internal/connlimit`.
//!
//! Per-connection admission control: concurrency bound, exponential backoff
//! with jitter, and a circuit breaker with half-open probe.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rand::Rng;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Default max in-flight upstream requests per connection.
pub const DEFAULT_CONCURRENCY: usize = 3;

/// Default consecutive 403/429 failures to open the breaker.
pub const DEFAULT_FAILURE_THRESHOLD: usize = 3;

/// Default breaker cool-down before a half-open probe.
pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(30);

/// Default base backoff after the first 403/429.
pub const DEFAULT_BASE_BACKOFF: Duration = Duration::from_secs(2);

/// Default cap on exponential backoff.
pub const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Max tracked connections so the registry cannot grow without bound.
const MAX_CONNS: usize = 10000;

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Returned when a connection already has the maximum number of in-flight
/// upstream requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnLimitError {
    pub conn_id: String,
    pub in_flight: usize,
    pub limit: usize,
}

impl std::fmt::Display for ConnLimitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "connection concurrency limit reached: connection {:?} has {} in-flight upstream requests (limit {})",
            self.conn_id, self.in_flight, self.limit
        )
    }
}

impl std::error::Error for ConnLimitError {}

// ---------------------------------------------------------------------------
// BreakerState
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BreakerState {
    Closed,
    Open,
    HalfOpen,
}

// ---------------------------------------------------------------------------
// ConnState (per-connection admission state)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct ConnStateInner {
    /// Semaphore count: number of in-flight slots currently held.
    sem_count: AtomicUsize,
    concurrency: usize,
    failures: usize,
    backoff_until: Option<Instant>, // None = no backoff window active
    breaker: BreakerState,
    opened_at: Option<Instant>, // None = breaker never opened
    cool_down: Duration,
    half_open_remaining: usize,
    half_open_at: Option<Instant>, // None = no half-open probe admitted
    last_activity: Instant,
}

#[derive(Debug)]
struct ConnState {
    mu: Mutex<ConnStateInner>,
}

impl ConnState {
    fn new(concurrency: usize, now: Instant) -> Self {
        Self {
            mu: Mutex::new(ConnStateInner {
                sem_count: AtomicUsize::new(0),
                concurrency,
                failures: 0,
                backoff_until: None,
                breaker: BreakerState::Closed,
                opened_at: None,
                cool_down: Duration::ZERO,
                half_open_remaining: 0,
                half_open_at: None,
                last_activity: now,
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// Limiter (per-connection admission controller)
// ---------------------------------------------------------------------------

/// Limiter is a per-connection admission controller.
pub struct Limiter {
    mu: Mutex<HashMap<String, Arc<ConnState>>>,

    concurrency: usize,
    failure_threshold: usize,
    base_backoff: Duration,
    max_backoff: Duration,
    cool_down: Duration,
    max_conns: usize,
    now: fn() -> Instant,
}

impl Limiter {
    /// New returns a limiter with the given concurrency and failure threshold;
    /// remaining fields take defaults.
    pub fn new(mut concurrency: usize, mut failure_threshold: usize) -> Self {
        if concurrency == 0 {
            concurrency = DEFAULT_CONCURRENCY;
        }
        if failure_threshold == 0 {
            failure_threshold = DEFAULT_FAILURE_THRESHOLD;
        }
        Self {
            mu: Mutex::new(HashMap::new()),
            concurrency,
            failure_threshold,
            base_backoff: DEFAULT_BASE_BACKOFF,
            max_backoff: DEFAULT_MAX_BACKOFF,
            cool_down: DEFAULT_COOLDOWN,
            max_conns: MAX_CONNS,
            now: Instant::now,
        }
    }

    fn get_or_create(
        &self,
        conns: &mut HashMap<String, Arc<ConnState>>,
        conn_id: &str,
    ) -> Arc<ConnState> {
        if let Some(s) = conns.get(conn_id) {
            return Arc::clone(s);
        }
        if conns.len() >= self.max_conns {
            self.evict_stale(conns);
        }
        let s = Arc::new(ConnState::new(self.concurrency, (self.now)()));
        conns.insert(conn_id.to_string(), Arc::clone(&s));
        s
    }

    fn evict_stale(&self, conns: &mut HashMap<String, Arc<ConnState>>) {
        let mut victim: Option<String> = None;
        let mut oldest: Option<Instant> = None;
        for (id, s) in conns.iter() {
            let act = s.mu.lock().unwrap().last_activity;
            if oldest.is_none() || act < oldest.unwrap() {
                oldest = Some(act);
                victim = Some(id.clone());
            }
        }
        if let Some(v) = victim {
            conns.remove(&v);
        }
    }

    /// Allow reports whether a new attempt on connID may proceed now.
    pub fn allow(&self, conn_id: &str) -> (Duration, bool) {
        let s = {
            let mut conns = self.mu.lock().unwrap();
            self.get_or_create(&mut conns, conn_id)
        };

        let mut s_inner = s.mu.lock().unwrap();
        s_inner.last_activity = (self.now)();
        let now = (self.now)();

        match s_inner.breaker {
            BreakerState::Open => {
                if let Some(until) = s_inner.opened_at.map(|t| t + s_inner.cool_down) {
                    if now < until {
                        return (until - now, false);
                    }
                }
                // Cool-down elapsed: the transition itself is the single
                // half-open probe. Admit it.
                s_inner.breaker = BreakerState::HalfOpen;
                s_inner.half_open_remaining = 0;
                s_inner.half_open_at = Some(now);
                return (Duration::ZERO, true);
            }
            BreakerState::HalfOpen => {
                // The single probe was already admitted on the OPEN→HALF_OPEN
                // transition. If a probe never reports back, the cool-down
                // elapsed since it was admitted reopens the breaker.
                if let Some(half_open_at) = s_inner.half_open_at {
                    if now > half_open_at + s_inner.cool_down {
                        s_inner.breaker = BreakerState::Open;
                        s_inner.opened_at = Some(now);
                        s_inner.half_open_remaining = 0;
                        return (s_inner.cool_down, false);
                    }
                }
                return (Duration::ZERO, false);
            }
            BreakerState::Closed => {}
        }

        // breakerClosed: honour any backoff window, otherwise proceed.
        if let Some(backoff_until) = s_inner.backoff_until {
            if now < backoff_until {
                return (backoff_until - now, true);
            }
        }
        (Duration::ZERO, true)
    }

    /// Acquire reserves one in-flight slot for connID. Never blocks; returns
    /// an error immediately when the connection is at its concurrency limit.
    pub fn acquire(&self, conn_id: &str) -> Result<Permit, ConnLimitError> {
        let s = {
            let mut conns = self.mu.lock().unwrap();
            self.get_or_create(&mut conns, conn_id)
        };

        // Check semaphore count (non-blocking).
        {
            let s_inner = s.mu.lock().unwrap();
            let current = s_inner.sem_count.load(Ordering::Relaxed);
            if current >= s_inner.concurrency {
                return Err(ConnLimitError {
                    conn_id: conn_id.to_string(),
                    in_flight: current,
                    limit: s_inner.concurrency,
                });
            }
        }

        // Increment the semaphore count.
        s.mu.lock()
            .unwrap()
            .sem_count
            .fetch_add(1, Ordering::Relaxed);

        Ok(Permit { state: s })
    }

    /// RecordSuccess resets a connection's backoff, failure count and breaker.
    pub fn record_success(&self, conn_id: &str) {
        let s = {
            let mut conns = self.mu.lock().unwrap();
            self.get_or_create(&mut conns, conn_id)
        };

        let mut s_inner = s.mu.lock().unwrap();
        s_inner.failures = 0;
        s_inner.backoff_until = None;
        s_inner.breaker = BreakerState::Closed;
        s_inner.opened_at = None;
        s_inner.cool_down = Duration::ZERO;
        s_inner.half_open_remaining = 0;
        s_inner.half_open_at = None;
        s_inner.last_activity = (self.now)();
    }

    /// RecordFailure charges a 403/429 failure to connID.
    pub fn record_failure(&self, conn_id: &str, status: u16, body: &[u8]) {
        if is_tos_violation(status, body) {
            return; // permanent: never charge backoff or breaker
        }
        if status != 403 && status != 429 {
            return; // only 403/429 feed the per-connection backoff and breaker
        }

        let s = {
            let mut conns = self.mu.lock().unwrap();
            self.get_or_create(&mut conns, conn_id)
        };

        let mut s_inner = s.mu.lock().unwrap();
        s_inner.failures += 1;
        let now = (self.now)();

        // Exponential backoff, capped, plus up to 50% jitter.
        let delay = self.backoff_delay(s_inner.failures);
        let delay_nanos = delay.as_nanos() as u64;
        let max_jitter = delay_nanos / 2;
        let mut rng = rand::thread_rng();
        let jitter_nanos = rng.gen_range(0..=max_jitter);
        s_inner.backoff_until = Some(now + delay + Duration::from_nanos(jitter_nanos));

        if s_inner.failures >= self.failure_threshold {
            s_inner.breaker = BreakerState::Open;
            s_inner.opened_at = Some(now);
            s_inner.cool_down = self.cool_down;
            s_inner.half_open_remaining = 0;
            s_inner.half_open_at = None;
        }
    }

    /// Close drops connID's state.
    pub fn close(&self, conn_id: &str) {
        let mut conns = self.mu.lock().unwrap();
        conns.remove(conn_id);
    }

    fn backoff_delay(&self, failures: usize) -> Duration {
        if failures == 0 {
            return Duration::ZERO;
        }
        let mut delay = self.base_backoff;
        for _ in 1..failures {
            delay *= 2;
            if delay > self.max_backoff {
                delay = self.max_backoff;
                break;
            }
        }
        delay
    }

    // Test-only helpers.
    #[cfg(test)]
    fn failures_of(&self, conn_id: &str) -> usize {
        let conns = self.mu.lock().unwrap();
        let s = match conns.get(conn_id) {
            Some(s) => s,
            None => return 0,
        };
        let s_inner = s.mu.lock().unwrap();
        s_inner.failures
    }

    #[cfg(test)]
    fn state_of(&self, conn_id: &str) -> BreakerState {
        let conns = self.mu.lock().unwrap();
        let s = match conns.get(conn_id) {
            Some(s) => s,
            None => return BreakerState::Closed,
        };
        let s_inner = s.mu.lock().unwrap();
        s_inner.breaker
    }

    #[cfg(test)]
    fn conn_count(&self) -> usize {
        self.mu.lock().unwrap().len()
    }
}

// ---------------------------------------------------------------------------
// Permit (RAII semaphore slot)
// ---------------------------------------------------------------------------

/// Permit holds an in-flight slot and releases it on drop.
#[derive(Debug)]
pub struct Permit {
    state: Arc<ConnState>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.state
            .mu
            .lock()
            .unwrap()
            .sem_count
            .fetch_sub(1, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Default instance (package-level)
// ---------------------------------------------------------------------------

static DEFAULT_LIMITER_ONCE: OnceLock<Limiter> = OnceLock::new();

fn default_limiter() -> &'static Limiter {
    DEFAULT_LIMITER_ONCE
        .get_or_init(|| Limiter::new(DEFAULT_CONCURRENCY, DEFAULT_FAILURE_THRESHOLD))
}

// ---------------------------------------------------------------------------
// Package-level functions (delegate to default instance)
// ---------------------------------------------------------------------------

/// Package-level Allow: reports whether a new attempt on connID may proceed now.
pub fn allow(conn_id: &str) -> (Duration, bool) {
    default_limiter().allow(conn_id)
}

/// Package-level Acquire: reserves one in-flight slot for connID.
pub fn acquire(conn_id: &str) -> Result<Permit, ConnLimitError> {
    default_limiter().acquire(conn_id)
}

/// Package-level RecordSuccess: resets a connection's backoff and breaker.
pub fn record_success(conn_id: &str) {
    default_limiter().record_success(conn_id)
}

/// Package-level RecordFailure: charges a 403/429 failure to connID.
pub fn record_failure(conn_id: &str, status: u16, body: &[u8]) {
    default_limiter().record_failure(conn_id, status, body)
}

/// Package-level Close: drops connID's state.
pub fn close(conn_id: &str) {
    default_limiter().close(conn_id)
}

/// Package-level BackoffDelay: returns the base backoff after N failures.
pub fn backoff_delay(failures: usize) -> Duration {
    default_limiter().backoff_delay(failures)
}

/// Package-level IsTOSViolation: reports whether an upstream error is a permanent
/// 403 TOS_VIOLATION.
pub fn is_tos_violation(status: u16, body: &[u8]) -> bool {
    if status != 403 || body.is_empty() {
        return false;
    }
    contains_folded(body, b"tos_violation") || contains_folded(body, b"TOS_VIOLATION")
}

/// contains_folded reports whether body contains sub, case-insensitively (ASCII only).
fn contains_folded(body: &[u8], sub: &[u8]) -> bool {
    let sub_len = sub.len();
    if sub_len == 0 {
        return true;
    }
    let lower: Vec<u8> = sub
        .iter()
        .map(|&c| if c.is_ascii_uppercase() { c + 32 } else { c })
        .collect();
    if body.len() < sub_len {
        return false;
    }
    for i in 0..=body.len() - sub_len {
        let mut match_found = true;
        for j in 0..sub_len {
            let c = body[i + j];
            let c = if c.is_ascii_uppercase() { c + 32 } else { c };
            if c != lower[j] {
                match_found = false;
                break;
            }
        }
        if match_found {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    #[test]
    fn test_bounds_concurrency() {
        let l = Arc::new(Limiter::new(2, 3));
        let conn = "conn-bound";

        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let granted = Arc::new(AtomicUsize::new(0));
        let refused = Arc::new(AtomicUsize::new(0));

        let n = 6;
        let mut handles = vec![];
        for _ in 0..n {
            let l = Arc::clone(&l);
            let running = Arc::clone(&running);
            let peak = Arc::clone(&peak);
            let granted = Arc::clone(&granted);
            let refused = Arc::clone(&refused);
            let conn = conn.to_string();
            handles.push(std::thread::spawn(move || match l.acquire(&conn) {
                Ok(_permit) => {
                    granted.fetch_add(1, AtomicOrdering::Relaxed);
                    let v = running.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                    loop {
                        let old = peak.load(AtomicOrdering::Relaxed);
                        if v <= old
                            || peak
                                .compare_exchange(
                                    old,
                                    v,
                                    AtomicOrdering::Relaxed,
                                    AtomicOrdering::Relaxed,
                                )
                                .is_ok()
                        {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(20));
                    running.fetch_sub(1, AtomicOrdering::Relaxed);
                }
                Err(_) => {
                    refused.fetch_add(1, AtomicOrdering::Relaxed);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let peak_val = peak.load(AtomicOrdering::Relaxed);
        assert!(
            peak_val <= 2,
            "peak concurrency {}, want at most 2",
            peak_val
        );
        let g = granted.load(AtomicOrdering::Relaxed);
        assert_eq!(g, 2, "granted {} slots, want exactly 2", g);
        let r = refused.load(AtomicOrdering::Relaxed);
        assert_eq!(r, n - 2, "refused {}, want {} labelled failures", r, n - 2);
    }

    #[test]
    fn test_extra_request_gets_labelled_error() {
        let l = Limiter::new(1, 3);
        let conn = "conn-labelled";

        let _permit = l.acquire(conn).unwrap();
        let result = l.acquire(conn);
        assert!(
            result.is_err(),
            "second acquire: expected ConnLimitError, got {:?}",
            result
        );
        let err = result.unwrap_err();
        assert!(
            !err.conn_id.is_empty(),
            "expected a non-empty labelled error"
        );
    }

    #[test]
    fn test_backoff_progressive_delay() {
        let l = Limiter::new(1, 3);
        let conn = "conn-backoff";

        for _ in 0..3 {
            l.record_failure(
                conn,
                403,
                br#"{"error":{"code":403,"message":"rate limited"}}"#,
            );
        }

        assert_eq!(backoff_delay(1), Duration::from_secs(2));
        assert_eq!(backoff_delay(2), Duration::from_secs(4));
        assert_eq!(backoff_delay(3), Duration::from_secs(8));
        assert!(
            backoff_delay(3) < backoff_delay(20),
            "backoff must be capped"
        );

        let (wait, allowed) = l.allow(conn);
        assert!(
            !allowed,
            "expected Allow to refuse during the backoff window"
        );
        assert!(
            wait >= backoff_delay(3),
            "wait {:?} < computed delay {:?}",
            wait,
            backoff_delay(3)
        );
    }

    #[test]
    fn test_backoff_resets_on_success() {
        let l = Limiter::new(1, 3);
        let conn = "conn-reset";

        l.record_failure(conn, 403, br#"{"error":{"code":403}}"#);
        l.record_failure(conn, 403, br#"{"error":{"code":403}}"#);
        let (wait, _) = l.allow(conn);
        assert!(
            wait > Duration::ZERO,
            "expected a backoff wait after two failures"
        );

        l.record_success(conn);
        let (wait, allowed) = l.allow(conn);
        assert!(
            allowed,
            "after success Allow = ({:?}, {}), want (true, 0)",
            wait, allowed
        );
        assert_eq!(wait, Duration::ZERO, "after success wait should be 0");
    }

    #[test]
    fn test_tos_violation_bypasses_backoff_and_breaker() {
        let l = Limiter::new(1, 3);
        let conn = "conn-tos";

        let tos_body = br#"{"error":{"code":"TOS_VIOLATION","message":"terms of service"}}"#;

        assert!(
            !is_tos_violation(429, tos_body),
            "429 with TOS body must not be TOS_VIOLATION"
        );
        assert!(
            !is_tos_violation(403, br#"{"error":{"code":"other"}}"#),
            "403 without TOS body must not be TOS_VIOLATION"
        );
        assert!(
            is_tos_violation(403, tos_body),
            "403 with TOS_VIOLATION body must be classified permanent"
        );

        for _ in 0..5 {
            l.record_failure(conn, 403, tos_body);
        }
        let (wait, _) = l.allow(conn);
        assert_eq!(
            wait,
            Duration::ZERO,
            "after TOS violations Allow wait = {:?}, want 0",
            wait
        );
        let (_, allowed) = l.allow(conn);
        assert!(allowed, "breaker must stay closed after TOS violations");
        assert_eq!(
            l.failures_of(conn),
            0,
            "failure count after TOS violations = {}, want 0",
            l.failures_of(conn)
        );
    }

    #[test]
    fn test_circuit_breaker_open_then_refused() {
        let l = Limiter::new(1, 3);
        let conn = "conn-breaker";

        for _ in 0..3 {
            l.record_failure(conn, 403, br#"{"error":{"code":403}}"#);
        }
        assert_eq!(l.state_of(conn), BreakerState::Open);

        // While open: zero upstream calls admitted.
        let (wait, allowed) = l.allow(conn);
        assert!(
            !allowed,
            "open breaker Allow = ({:?}, {}), want (false, >0)",
            wait, allowed
        );
        assert!(wait > Duration::ZERO, "open breaker wait should be > 0");

        // Second request during open also refused.
        let (_, allowed) = l.allow(conn);
        assert!(!allowed, "second request during open must be refused");
    }

    #[test]
    fn test_close_evicts_connection_state() {
        let l = Limiter::new(1, 3);
        let conn = "conn-evict";

        l.record_failure(conn, 403, br#"{"error":{"code":403}}"#);
        assert_eq!(
            l.conn_count(),
            1,
            "after failure conn count = {}, want 1",
            l.conn_count()
        );

        l.close(conn);
        assert_eq!(
            l.conn_count(),
            0,
            "after Close conn count = {}, want 0",
            l.conn_count()
        );
    }

    #[test]
    fn test_no_thread_leak() {
        // connlimit spawns no threads; permits are RAII.
        let l = Limiter::new(3, 3);
        let conn = "conn-leak";
        let mut permits = vec![];
        for _ in 0..10 {
            if let Ok(p) = l.acquire(conn) {
                permits.push(p);
            }
        }
        drop(permits);
        l.close(conn);
    }
}
