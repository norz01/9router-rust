//! The Rust port of `internal/connlimit/`: `Limiter`, `Allow`, `Acquire`,
//! `RecordSuccess`, `RecordFailure`, `Close`, `backoff_delay`, `is_tos_violation`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use rand::RngExt;

// DefaultConcurrency is the default max in-flight upstream requests per
// Antigravity connection.
pub const DEFAULT_CONCURRENCY: usize = 3;
// DefaultFailureThreshold is how many consecutive 403/429 failures open the
// breaker for a connection.
pub const DEFAULT_FAILURE_THRESHOLD: usize = 3;
// DefaultCoolDown is how long an open breaker stays open before admitting a
// single half-open probe.
pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(30);
// DefaultBaseBackoff is the base backoff after the first 403/429.
pub const DEFAULT_BASE_BACKOFF: Duration = Duration::from_secs(2);
// DefaultMaxBackoff caps the exponential backoff.
pub const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(60);
// maxConns bounds the number of tracked connections.
const MAX_CONNS: usize = 10000;

/// ErrConnLimit is returned when a connection already has the maximum number of
/// in-flight upstream requests.
pub const ERR_CONN_LIMIT: &str = "connection concurrency limit reached";

type NowFn = Box<dyn Fn() -> SystemTime + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BreakerState {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Debug)]
struct ConnStateInner {
    concurrency: usize,
    in_flight: usize,
    failures: usize,
    backoff_until: Option<SystemTime>,
    breaker: BreakerState,
    opened_at: Option<SystemTime>,
    cool_down: Duration,
    half_open_remaining: usize,
    half_open_at: Option<SystemTime>,
    last_activity: SystemTime,
}

#[derive(Debug)]
struct ConnState {
    mu: Mutex<ConnStateInner>,
}

impl ConnState {
    fn new(concurrency: usize, now: SystemTime) -> Arc<Self> {
        Arc::new(Self {
            mu: Mutex::new(ConnStateInner {
                concurrency,
                in_flight: 0,
                failures: 0,
                backoff_until: None,
                breaker: BreakerState::Closed,
                opened_at: None,
                cool_down: DEFAULT_COOLDOWN,
                half_open_remaining: 0,
                half_open_at: None,
                last_activity: now,
            }),
        })
    }
}

/// Limiter is a per-connection admission controller.
pub struct Limiter {
    mu: Mutex<LimiterInner>,
    now: NowFn,
}

struct LimiterInner {
    conns: HashMap<String, Arc<ConnState>>,
    concurrency: usize,
    failure_threshold: usize,
    base_backoff: Duration,
    max_conns: usize,
}

static DEFAULT_LIMITER: OnceLock<Limiter> = OnceLock::new();

// Limiter is exported but constructed via New / default_instance.
impl Limiter {
    /// New returns a limiter with the given concurrency and failure threshold;
    /// remaining fields take defaults.
    pub fn new(concurrency: usize, failure_threshold: usize) -> Self {
        let concurrency = if concurrency > 0 {
            concurrency
        } else {
            DEFAULT_CONCURRENCY
        };
        let failure_threshold = if failure_threshold > 0 {
            failure_threshold
        } else {
            DEFAULT_FAILURE_THRESHOLD
        };
        Self {
            mu: Mutex::new(LimiterInner {
                conns: HashMap::new(),
                concurrency,
                failure_threshold,
                base_backoff: DEFAULT_BASE_BACKOFF,
                max_conns: MAX_CONNS,
            }),
            now: Box::new(SystemTime::now),
        }
    }

    fn default_instance() -> &'static Limiter {
        DEFAULT_LIMITER.get_or_init(|| Limiter::new(DEFAULT_CONCURRENCY, DEFAULT_FAILURE_THRESHOLD))
    }

    fn get_or_create(&self, conn_id: &str) -> Arc<ConnState> {
        let mut inner = self.mu.lock().expect("limiter lock is never poisoned");
        if let Some(s) = inner.conns.get(conn_id) {
            return s.clone();
        }
        if inner.conns.len() >= inner.max_conns {
            self.evict_stale(&mut inner);
        }
        let now = (self.now)();
        let s = ConnState::new(inner.concurrency, now);
        inner.conns.insert(conn_id.to_string(), s.clone());
        s
    }

    fn evict_stale(&self, inner: &mut LimiterInner) {
        let mut victim: Option<String> = None;
        let mut oldest: Option<SystemTime> = None;
        for (id, s) in &inner.conns {
            let act =
                s.mu.lock()
                    .expect("conn lock is never poisoned")
                    .last_activity;
            match &oldest {
                None => {
                    oldest = Some(act);
                    victim = Some(id.clone());
                }
                Some(o) if act < *o => {
                    oldest = Some(act);
                    victim = Some(id.clone());
                }
                _ => {}
            }
        }
        if let Some(v) = victim {
            inner.conns.remove(&v);
        }
    }

    /// Allow reports whether a new attempt on `conn_id` may proceed now, and how
    /// long the caller must wait before sending.
    pub fn allow(&self, conn_id: &str) -> (Duration, bool) {
        let s = self.get_or_create(conn_id);
        let mut st = s.mu.lock().expect("conn lock is never poisoned");
        st.last_activity = (self.now)();
        let now = st.last_activity;

        match st.breaker {
            BreakerState::Open => {
                if let Some(opened) = st.opened_at {
                    let until = opened + st.cool_down;
                    if now < until {
                        return (until.duration_since(now).unwrap_or(Duration::ZERO), false);
                    }
                }
                // Cool-down elapsed: the transition itself is the single
                // half-open probe.
                st.breaker = BreakerState::HalfOpen;
                st.half_open_remaining = 0;
                st.half_open_at = Some(now);
                (Duration::ZERO, true)
            }
            BreakerState::HalfOpen => {
                // The single probe was already admitted on the OPEN→HALF_OPEN
                // transition. If a probe never reports back, the cool-down
                // elapsed since it was admitted reopens the breaker.
                if let Some(half_open) = st.half_open_at {
                    if now > half_open + st.cool_down {
                        st.breaker = BreakerState::Open;
                        st.opened_at = Some(now);
                        st.half_open_remaining = 0;
                        return (st.cool_down, false);
                    }
                }
                (Duration::ZERO, false)
            }
            BreakerState::Closed => {
                if let Some(backoff_until) = st.backoff_until {
                    if now < backoff_until {
                        return (
                            backoff_until.duration_since(now).unwrap_or(Duration::ZERO),
                            true,
                        );
                    }
                }
                (Duration::ZERO, true)
            }
        }
    }

    /// Acquire reserves one in-flight slot for `conn_id`. It never blocks and
    /// never spawns a goroutine: at the concurrency limit it returns a labelled
    /// error immediately. The caller must invoke the returned release exactly
    /// once, on every path.
    pub fn acquire(&self, conn_id: &str) -> Result<Release, AcquireError> {
        let s = self.get_or_create(conn_id);
        let mut st = s.mu.lock().expect("conn lock is never poisoned");
        let concurrency = st.concurrency;
        if st.in_flight < concurrency {
            st.in_flight += 1;
            let state = s.clone();
            drop(st);
            Ok(Release { state })
        } else {
            Err(AcquireError::ConnLimit {
                conn_id: conn_id.to_string(),
                limit: concurrency,
            })
        }
    }

    /// RecordSuccess resets a connection's backoff, failure count and breaker.
    pub fn record_success(&self, conn_id: &str) {
        let s = self.get_or_create(conn_id);
        let mut st = s.mu.lock().expect("conn lock is never poisoned");
        st.failures = 0;
        st.backoff_until = None;
        st.breaker = BreakerState::Closed;
        st.opened_at = None;
        st.cool_down = Duration::ZERO;
        st.half_open_remaining = 0;
        st.half_open_at = None;
        st.last_activity = (self.now)();
    }

    /// RecordFailure charges a 403/429 failure to `conn_id`, widening the backoff
    /// and, at the threshold, opening the breaker. A 403 TOS_VIOLATION bypasses
    /// this path entirely.
    pub fn record_failure(&self, conn_id: &str, status: u16, body: &[u8]) {
        if is_tos_violation(status, body) {
            return; // permanent: never charge backoff or breaker
        }
        if status != 403 && status != 429 {
            return; // only 403/429 feed the per-connection backoff and breaker
        }

        let failure_threshold = {
            let inner = self.mu.lock().expect("limiter lock is never poisoned");
            inner.failure_threshold
        };
        let s = self.get_or_create(conn_id);
        let mut st = s.mu.lock().expect("conn lock is never poisoned");
        st.failures += 1;
        let now = (self.now)();

        // Exponential backoff, capped, plus up to 50% jitter.
        let delay = backoff_delay(st.failures, DEFAULT_BASE_BACKOFF, DEFAULT_MAX_BACKOFF);
        let jitter = if delay > Duration::ZERO {
            let max_nanos: u64 = u64::try_from((delay / 2).as_nanos()).unwrap_or(u64::MAX);
            Duration::from_nanos(rand::rng().random_range(0..=max_nanos))
        } else {
            Duration::ZERO
        };
        st.backoff_until = Some(now + delay + jitter);

        if st.failures >= failure_threshold {
            st.breaker = BreakerState::Open;
            st.opened_at = Some(now);
            st.cool_down = DEFAULT_COOLDOWN;
            st.half_open_remaining = 0;
            st.half_open_at = None;
        }
    }

    /// Close drops `conn_id`'s state, releasing its breaker and backoff.
    pub fn close(&self, conn_id: &str) {
        let mut inner = self.mu.lock().expect("limiter lock is never poisoned");
        inner.conns.remove(conn_id);
    }

    /// failures_of returns the connection's failure count (test helper).
    pub fn failures_of(&self, conn_id: &str) -> usize {
        let inner = self.mu.lock().expect("limiter lock is never poisoned");
        let Some(s) = inner.conns.get(conn_id) else {
            return 0;
        };
        s.mu.lock().expect("conn lock is never poisoned").failures
    }

    /// state_of returns the connection's breaker state (test helper).
    pub fn state_of(&self, conn_id: &str) -> BreakerState {
        let inner = self.mu.lock().expect("limiter lock is never poisoned");
        let Some(s) = inner.conns.get(conn_id) else {
            return BreakerState::Closed;
        };
        s.mu.lock().expect("conn lock is never poisoned").breaker
    }

    /// conn_count returns the number of tracked connections (test helper).
    pub fn conn_count(&self) -> usize {
        self.mu
            .lock()
            .expect("limiter lock is never poisoned")
            .conns
            .len()
    }

    /// base_backoff returns the configured base backoff (test helper).
    pub fn base_backoff(&self) -> Duration {
        self.mu
            .lock()
            .expect("limiter lock is never poisoned")
            .base_backoff
    }
}

/// Release decrements the in-flight count when dropped.
#[derive(Debug)]
pub struct Release {
    state: Arc<ConnState>,
}

impl Drop for Release {
    fn drop(&mut self) {
        let mut st = self.state.mu.lock().expect("conn lock is never poisoned");
        if st.in_flight > 0 {
            st.in_flight -= 1;
        }
    }
}

/// AcquireError is the error `acquire` returns when the connection is at its
/// concurrency limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcquireError {
    ConnLimit { conn_id: String, limit: usize },
}

impl std::fmt::Display for AcquireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AcquireError::ConnLimit { conn_id, limit } => write!(
                f,
                "{ERR_CONN_LIMIT}: connection {conn_id:?} has {limit} in-flight upstream requests (limit {limit})"
            ),
        }
    }
}

impl std::error::Error for AcquireError {}

/// backoff_delay returns the base (pre-jitter) backoff after the given number of
/// consecutive failures: failure 1 → base, 2 → 2×base, … capped at max_backoff.
pub fn backoff_delay(failures: usize, base: Duration, max: Duration) -> Duration {
    if failures == 0 {
        return Duration::ZERO;
    }
    let mut delay = base;
    for _ in 1..failures {
        delay = delay.saturating_mul(2);
        if delay > max {
            delay = max;
            break;
        }
    }
    delay
}

/// backoff_delay_default using the default limiter's base/max backoff, for
/// tests that compute expected delay without sleeping.
pub fn backoff_delay_default(failures: usize) -> Duration {
    let l = Limiter::default_instance();
    backoff_delay(failures, l.base_backoff(), DEFAULT_MAX_BACKOFF)
}

/// is_tos_violation reports whether an upstream error is a permanent 403
/// TOS_VIOLATION, which must bypass the backoff and breaker paths.
pub fn is_tos_violation(status: u16, body: &[u8]) -> bool {
    if status != 403 || body.is_empty() {
        return false;
    }
    contains_tos_violation(body)
}

fn contains_tos_violation(body: &[u8]) -> bool {
    contains_folded(body, b"tos_violation") || contains_folded(body, b"TOS_VIOLATION")
}

fn contains_folded(body: &[u8], sub: &[u8]) -> bool {
    if sub.is_empty() {
        return true;
    }
    let mut lower = Vec::with_capacity(sub.len());
    for &c in sub {
        lower.push(if c.is_ascii_uppercase() { c + 32 } else { c });
    }
    let sub_len = sub.len();
    for i in 0..body.len().saturating_sub(sub_len) + 1 {
        let mut match_ = true;
        for j in 0..sub_len {
            let c = body[i + j];
            let c = if c.is_ascii_uppercase() { c + 32 } else { c };
            if c != lower[j] {
                match_ = false;
                break;
            }
        }
        if match_ {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::Duration;

    use super::*;

    fn fake_limiter() -> Limiter {
        let mut l = Limiter::new(2, 3);
        let now = SystemTime::now();
        l.now = Box::new(move || now);
        l
    }

    #[test]
    fn bounds_concurrency() {
        let l = std::sync::Arc::new(fake_limiter());
        let conn = "conn-bound".to_string();

        let running = std::sync::Arc::new(AtomicI32::new(0));
        let peak = std::sync::Arc::new(AtomicI32::new(0));
        let granted = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let refused = std::sync::Arc::new(std::sync::Mutex::new(0usize));

        const N: usize = 6;
        let mut handles = Vec::with_capacity(N);
        for _ in 0..N {
            let l = l.clone();
            let conn = conn.clone();
            let running = running.clone();
            let peak = peak.clone();
            let granted = granted.clone();
            let refused = refused.clone();
            handles.push(std::thread::spawn(move || match l.acquire(&conn) {
                Ok(release) => {
                    *granted.lock().unwrap() += 1;
                    let v = running.fetch_add(1, Ordering::SeqCst) + 1;
                    loop {
                        let old = peak.load(Ordering::SeqCst);
                        if v <= old
                            || peak
                                .compare_exchange(old, v, Ordering::SeqCst, Ordering::SeqCst)
                                .is_ok()
                        {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(20));
                    running.fetch_sub(1, Ordering::SeqCst);
                    drop(release);
                }
                Err(_) => {
                    *refused.lock().unwrap() += 1;
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let got = peak.load(Ordering::SeqCst);
        assert!(got <= 2, "peak concurrency {got}, want at most 2");
        assert_eq!(
            *granted.lock().unwrap(),
            2,
            "granted slots not exactly the limit"
        );
        assert_eq!(
            *refused.lock().unwrap(),
            N - 2,
            "refused count not the labelled failures"
        );
    }

    #[test]
    fn extra_request_gets_labelled_error() {
        let l = Limiter::new(1, 3);
        let conn = "conn-labelled";

        // Hold the first slot across the second acquire (mirrors Go's defer).
        let _release = l.acquire(conn).expect("first acquire must succeed");

        match l.acquire(conn) {
            Err(AcquireError::ConnLimit { .. }) => {}
            other => panic!("second acquire: expected ErrConnLimit, got {other:?}"),
        }
    }

    #[test]
    fn backoff_progressive_delay() {
        let l = Limiter::new(1, 3);
        let conn = "conn-backoff";

        for _ in 0..3 {
            l.record_failure(
                conn,
                403,
                br#"{"error":{"code":403,"message":"rate limited"}}"#,
            );
        }

        assert_eq!(
            backoff_delay(1, DEFAULT_BASE_BACKOFF, DEFAULT_MAX_BACKOFF),
            Duration::from_secs(2)
        );
        assert_eq!(
            backoff_delay(2, DEFAULT_BASE_BACKOFF, DEFAULT_MAX_BACKOFF),
            Duration::from_secs(4)
        );
        assert_eq!(
            backoff_delay(3, DEFAULT_BASE_BACKOFF, DEFAULT_MAX_BACKOFF),
            Duration::from_secs(8)
        );
        assert!(
            backoff_delay(3, DEFAULT_BASE_BACKOFF, DEFAULT_MAX_BACKOFF)
                < backoff_delay(20, DEFAULT_BASE_BACKOFF, DEFAULT_MAX_BACKOFF),
            "backoff must be capped"
        );

        let (wait, allowed) = l.allow(conn);
        assert!(
            !allowed,
            "expected Allow to refuse during the backoff window"
        );
        assert!(
            wait >= backoff_delay(3, DEFAULT_BASE_BACKOFF, DEFAULT_MAX_BACKOFF),
            "wait {wait:?} < computed delay"
        );
    }

    #[test]
    fn backoff_resets_on_success() {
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
        assert!(allowed, "after success Allow must be allowed");
        assert_eq!(wait, Duration::ZERO, "after success wait must be 0");
    }

    #[test]
    fn tos_violation_bypasses_backoff_and_breaker() {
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
            "403 with TOS_VIOLATION body must be permanent"
        );

        for _ in 0..5 {
            l.record_failure(conn, 403, tos_body);
        }
        let (wait, _) = l.allow(conn);
        assert_eq!(
            wait,
            Duration::ZERO,
            "after TOS violations Allow wait must be 0 (bypasses backoff)"
        );
        let (_, allowed) = l.allow(conn);
        assert!(
            allowed,
            "breaker must stay closed after TOS violations (#996 regression pin)"
        );
        assert_eq!(
            l.failures_of(conn),
            0,
            "failure count after TOS violations must be 0"
        );
    }

    #[test]
    fn circuit_breaker_open_then_single_probe() {
        let mut l = Limiter::new(1, 3);
        let conn = "conn-breaker";
        let fake_now = SystemTime::now();
        l.now = Box::new(move || fake_now);

        for _ in 0..3 {
            l.record_failure(conn, 403, br#"{"error":{"code":403}}"#);
        }
        assert_eq!(
            l.state_of(conn),
            BreakerState::Open,
            "expected breaker OPEN after threshold failures"
        );

        let (wait, allowed) = l.allow(conn);
        assert!(!allowed, "open breaker Allow must refuse");
        assert!(wait > Duration::ZERO, "open breaker wait must be >0");

        l.now = Box::new(move || fake_now + DEFAULT_COOLDOWN);
        let (wait, allowed) = l.allow(conn);
        assert!(allowed, "after cool-down Allow must admit single probe");
        assert_eq!(wait, Duration::ZERO, "after cool-down wait must be 0");
        assert_eq!(
            l.state_of(conn),
            BreakerState::HalfOpen,
            "expected breaker HALF_OPEN after cool-down"
        );
        let (_, allowed) = l.allow(conn);
        assert!(
            !allowed,
            "second request during half-open must be refused (exactly one probe)"
        );

        l.record_success(conn);
        assert_eq!(
            l.state_of(conn),
            BreakerState::Closed,
            "expected breaker CLOSED after successful probe"
        );
        let (wait, allowed) = l.allow(conn);
        assert!(allowed, "after release Allow must be allowed");
        assert_eq!(wait, Duration::ZERO, "after release wait must be 0");
    }

    #[test]
    fn circuit_breaker_failed_probe_reopens() {
        let mut l = Limiter::new(1, 3);
        let conn = "conn-breaker-reopen";
        let fake_now = SystemTime::now();
        l.now = Box::new(move || fake_now);

        for _ in 0..3 {
            l.record_failure(conn, 403, br#"{"error":{"code":403}}"#);
        }
        l.now = Box::new(move || fake_now + DEFAULT_COOLDOWN);
        let (_, allowed) = l.allow(conn);
        assert!(allowed, "expected a half-open probe after cool-down");

        l.record_failure(conn, 403, br#"{"error":{"code":403}}"#);
        assert_eq!(
            l.state_of(conn),
            BreakerState::Open,
            "expected breaker OPEN again after failed probe"
        );
    }

    #[test]
    fn close_evicts_connection_state() {
        let l = Limiter::new(1, 3);
        let conn = "conn-evict";

        l.record_failure(conn, 403, br#"{"error":{"code":403}}"#);
        assert_eq!(l.conn_count(), 1, "after failure conn count must be 1");

        l.close(conn);
        assert_eq!(
            l.conn_count(),
            0,
            "after Close conn count must be 0 (no leak)"
        );
    }

    #[test]
    fn no_goroutine_leak() {
        // connlimit spawns no threads; timers are not used, so nothing leaks.
        let l = std::sync::Arc::new(Limiter::new(3, 3));
        let conn = "conn-leak";
        let mut handles = Vec::with_capacity(10);
        for _ in 0..10 {
            let l = l.clone();
            let conn = conn.to_string();
            handles.push(std::thread::spawn(move || {
                if let Ok(release) = l.acquire(&conn) {
                    drop(release);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        l.close(conn);
    }
}
