//! Circuit breaker for provider-level admission control.
//! Port of `internal/resilience/circuitbreaker.go`.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const STATE_CLOSED: &str = "CLOSED";
pub const STATE_DEGRADED: &str = "DEGRADED";
pub const STATE_OPEN: &str = "OPEN";
pub const STATE_HALF_OPEN: &str = "HALF_OPEN";

pub const DEFAULT_FAILURE_THRESHOLD: i32 = 5;
pub const DEFAULT_RESET_TIMEOUT_SECS: u64 = 30;
pub const DEFAULT_HALF_OPEN_REQUESTS: i32 = 1;
pub const DEFAULT_MAX_BACKOFF_MULTIPLIER: f64 = 16.0;
pub const DEFAULT_BACKOFF_ESCALATION_COUNT: i32 = 3;

/// Reports whether an HTTP status counts as a provider-level failure for the breaker.
pub fn is_provider_failure_status(status: i32) -> bool {
    matches!(status, 408 | 500 | 502 | 503 | 504 | 520 | 524)
}

/// Configures a breaker. Zero values fall back to the defaults.
#[derive(Clone, Debug)]
pub struct BreakerOptions {
    pub failure_threshold: i32,
    pub reset_timeout: Duration,
    pub half_open_requests: i32,
    pub max_backoff_multiplier: f64,
    pub backoff_escalation_count: i32,
}

impl Default for BreakerOptions {
    fn default() -> Self {
        BreakerOptions {
            failure_threshold: DEFAULT_FAILURE_THRESHOLD,
            reset_timeout: Duration::from_secs(DEFAULT_RESET_TIMEOUT_SECS),
            half_open_requests: DEFAULT_HALF_OPEN_REQUESTS,
            max_backoff_multiplier: DEFAULT_MAX_BACKOFF_MULTIPLIER,
            backoff_escalation_count: DEFAULT_BACKOFF_ESCALATION_COUNT,
        }
    }
}

impl BreakerOptions {
    fn with_defaults(mut self) -> Self {
        if self.failure_threshold <= 0 {
            self.failure_threshold = DEFAULT_FAILURE_THRESHOLD;
        }
        if self.reset_timeout <= Duration::ZERO {
            self.reset_timeout = Duration::from_secs(DEFAULT_RESET_TIMEOUT_SECS);
        }
        if self.half_open_requests <= 0 {
            self.half_open_requests = DEFAULT_HALF_OPEN_REQUESTS;
        }
        if self.max_backoff_multiplier <= 0.0 {
            self.max_backoff_multiplier = DEFAULT_MAX_BACKOFF_MULTIPLIER;
        }
        if self.backoff_escalation_count <= 0 {
            self.backoff_escalation_count = DEFAULT_BACKOFF_ESCALATION_COUNT;
        }
        self
    }
}

fn degradation_threshold(opts: &BreakerOptions) -> i32 {
    let t = opts.failure_threshold * 3 / 5;
    if t < 1 { 1 } else { t }
}

fn effective_timeout(opts: &BreakerOptions, open_probe_cycles: i32) -> Duration {
    let mut mult: f64 = 1.0;
    if opts.backoff_escalation_count > 0 {
        let steps = open_probe_cycles / opts.backoff_escalation_count;
        for _ in 0..steps {
            if mult < opts.max_backoff_multiplier {
                mult *= 2.0;
            }
        }
    }
    if mult > opts.max_backoff_multiplier {
        mult = opts.max_backoff_multiplier;
    }
    Duration::from_secs_f64(opts.reset_timeout.as_secs_f64() * mult)
}

/// Mutable state of one breaker, guarded by `Breaker.mu`.
#[derive(Clone, Debug)]
struct BreakerState {
    state: String,
    failure_count: i32,
    success_count: i32,
    opened_at: SystemTime,
    open_probe_cycles: i32,
    half_open_remaining: i32,
    half_open_at: SystemTime,
    last_failure: SystemTime,
}

/// One provider's circuit breaker.
pub struct Breaker {
    mu: Mutex<BreakerState>,
    name: String,
    opts: BreakerOptions,
    now: Box<dyn Fn() -> SystemTime + Send + Sync>,
}

impl Breaker {
    pub fn new(name: &str, opts: BreakerOptions) -> Self {
        let opts = opts.with_defaults();
        Breaker {
            mu: Mutex::new(BreakerState {
                state: STATE_CLOSED.to_string(),
                failure_count: 0,
                success_count: 0,
                opened_at: UNIX_EPOCH,
                open_probe_cycles: 0,
                half_open_remaining: 0,
                half_open_at: UNIX_EPOCH,
                last_failure: UNIX_EPOCH,
            }),
            name: name.to_string(),
            opts,
            now: Box::new(SystemTime::now),
        }
    }

    pub fn state(&self) -> String {
        self.mu.lock().unwrap().state.clone()
    }
    pub fn allow(&self) -> bool {
        let mut s = self.mu.lock().unwrap();
        let now = (self.now)();
        match s.state.as_str() {
            STATE_CLOSED | STATE_DEGRADED => true,
            STATE_OPEN => {
                if now.duration_since(s.opened_at).unwrap_or(Duration::MAX)
                    >= effective_timeout(&self.opts, s.open_probe_cycles)
                {
                    self.transition(&mut s, STATE_HALF_OPEN.to_string(), now);
                    s.half_open_remaining -= 1;
                    true
                } else {
                    false
                }
            }
            STATE_HALF_OPEN => {
                if s.half_open_remaining > 0 {
                    s.half_open_remaining -= 1;
                    if s.half_open_remaining == 0 {
                        s.half_open_at = now;
                    }
                    true
                } else if now.duration_since(s.half_open_at).unwrap_or(Duration::MAX)
                    >= effective_timeout(&self.opts, s.open_probe_cycles)
                {
                    s.open_probe_cycles += 1;
                    self.transition(&mut s, STATE_OPEN.to_string(), now);
                    false
                } else {
                    false
                }
            }
            _ => true,
        }
    }

    pub fn record_success(&self) {
        let mut s = self.mu.lock().unwrap();
        let now = (self.now)();
        s.success_count += 1;
        match s.state.as_str() {
            STATE_HALF_OPEN => {
                self.transition(&mut s, STATE_CLOSED.to_string(), now);
            }
            STATE_DEGRADED if s.success_count >= self.opts.failure_threshold => {
                self.transition(&mut s, STATE_CLOSED.to_string(), now);
            }
            _ => {}
        }
    }

    pub fn record_failure(&self) {
        let mut s = self.mu.lock().unwrap();
        let now = (self.now)();
        s.failure_count += 1;
        s.last_failure = now;
        match s.state.as_str() {
            STATE_HALF_OPEN => {
                s.open_probe_cycles += 1;
                self.transition(&mut s, STATE_OPEN.to_string(), now);
                return;
            }
            STATE_OPEN => return,
            _ => {}
        }
        if s.failure_count >= self.opts.failure_threshold {
            self.transition(&mut s, STATE_OPEN.to_string(), now);
        } else if s.failure_count >= degradation_threshold(&self.opts) && s.state == STATE_CLOSED {
            self.transition(&mut s, STATE_DEGRADED.to_string(), now);
        }
    }

    fn transition(&self, s: &mut BreakerState, next: String, now: SystemTime) {
        s.state = next.clone();
        match next.as_str() {
            STATE_OPEN => {
                s.opened_at = now;
                s.half_open_remaining = 0;
            }
            STATE_HALF_OPEN => {
                s.half_open_remaining = self.opts.half_open_requests;
                s.half_open_at = now;
            }
            STATE_CLOSED => {
                s.failure_count = 0;
                s.success_count = 0;
                s.open_probe_cycles = 0;
                s.opened_at = UNIX_EPOCH;
            }
            _ => {}
        }
    }

    pub fn retry_after(&self) -> Duration {
        let s = self.mu.lock().unwrap();
        if s.state != STATE_OPEN {
            return Duration::ZERO;
        }
        let now = (self.now)();
        let remaining = effective_timeout(&self.opts, s.open_probe_cycles)
            - now.duration_since(s.opened_at).unwrap_or(Duration::ZERO);
        if remaining < Duration::ZERO {
            return Duration::ZERO;
        }
        remaining
    }

    pub fn reset(&self) {
        let mut s = self.mu.lock().unwrap();
        let now = (self.now)();
        self.transition(&mut s, STATE_CLOSED.to_string(), now);
    }
}

/// Snapshot of a breaker, for the dashboard.
#[derive(Clone, Debug)]
pub struct BreakerStatus {
    pub name: String,
    pub state: String,
    pub failure_count: i32,
    pub success_count: i32,
    pub retry_after_ms: i64,
    pub opened_at: Option<String>,
}

impl Breaker {
    pub fn status(&self) -> BreakerStatus {
        let s = self.mu.lock().unwrap();
        let mut st = BreakerStatus {
            name: self.name.clone(),
            state: s.state.clone(),
            failure_count: s.failure_count,
            success_count: s.success_count,
            retry_after_ms: 0,
            opened_at: None,
        };
        if s.state == STATE_OPEN {
            let now = (self.now)();
            let remaining = effective_timeout(&self.opts, s.open_probe_cycles)
                - now.duration_since(s.opened_at).unwrap_or(Duration::ZERO);
            if remaining > Duration::ZERO {
                st.retry_after_ms = remaining.as_millis() as i64;
            }
            st.opened_at = Some(
                s.opened_at
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
                    .to_string(),
            );
        }
        st
    }
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

static REGISTRY: LazyLock<Mutex<HashMap<String, Arc<Breaker>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn registry() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Breaker>>> {
    REGISTRY.lock().unwrap()
}

/// Builds the registry key for a provider plus its egress.
///
/// The egress is the proxy pool a connection routed through, or "" when none
/// did. It is part of the key because a dead egress is not a dead provider.
///
/// "direct" is the conventional spelling for a request with no pool, and it is
/// accepted here so a caller that carries that spelling still lands on the same
/// breaker as one that carries none at all.
pub fn breaker_key(provider: &str, proxy_hash: &str) -> String {
    if proxy_hash.is_empty() || proxy_hash == "direct" {
        provider.to_string()
    } else {
        format!("{}|{}", provider, proxy_hash)
    }
}

/// Returns the breaker for a provider's direct path, creating it on first use
/// with the given options. Later calls do not change an existing breaker's
/// options.
pub fn breaker_for(provider: &str, opts: BreakerOptions) -> Arc<Breaker> {
    breaker_for_key(provider, "", opts)
}

/// Returns the breaker for one provider egress, creating it on first use.
/// An empty egress is the provider's direct path.
pub fn breaker_for_key(provider: &str, proxy_hash: &str, opts: BreakerOptions) -> Arc<Breaker> {
    let key = breaker_key(provider, proxy_hash);
    let mut g = registry();
    if let Some(b) = g.get(&key) {
        return b.clone();
    }
    let b = Arc::new(Breaker::new(&key, opts));
    g.insert(key.clone(), b.clone());
    b
}

/// Returns a snapshot of every breaker, for the dashboard.
pub fn all_breaker_statuses() -> Vec<BreakerStatus> {
    let g = registry();
    let breakers: Vec<Arc<Breaker>> = g.values().cloned().collect();
    drop(g);
    breakers.into_iter().map(|b| b.status()).collect()
}

/// Closes every breaker. Used by the dashboard and tests.
pub fn reset_all_breakers() {
    let g = registry();
    let breakers: Vec<Arc<Breaker>> = g.values().cloned().collect();
    drop(g);
    for b in breakers {
        b.reset();
    }
}

/// Clears the entire breaker registry. Test-only helper.
#[cfg(test)]
pub fn clear_registry_for_test() {
    let mut g = registry();
    g.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn set_clock(b: &mut Breaker, clock: Arc<Mutex<SystemTime>>) {
        let clock_clone = clock.clone();
        b.now = Box::new(move || *clock_clone.lock().unwrap());
    }

    #[test]
    fn test_is_provider_failure_status() {
        for &status in &[408, 500, 502, 503, 504, 520, 524] {
            assert!(
                is_provider_failure_status(status),
                "IsProviderFailureStatus({}) = false, want true",
                status
            );
        }
        // 429 is deliberately absent: per-account rate limiting.
        for &status in &[429, 400, 401, 403, 404] {
            assert!(
                !is_provider_failure_status(status),
                "IsProviderFailureStatus({}) = true, want false",
                status
            );
        }
    }

    #[test]
    fn test_breaker_opens_after_threshold() {
        reset_all_breakers();
        let b = breaker_for(
            "test-open",
            BreakerOptions {
                failure_threshold: 3,
                reset_timeout: Duration::from_secs(1),
                ..Default::default()
            },
        );

        assert_eq!(b.state(), STATE_CLOSED);
        for _ in 0..2 {
            b.record_failure();
        }
        assert_eq!(
            b.state(),
            STATE_DEGRADED,
            "after 2/3 failures state = {:?}, want DEGRADED",
            b.state()
        );
        assert!(b.allow(), "DEGRADED breaker refused a request");
        b.record_failure();
        assert_eq!(
            b.state(),
            STATE_OPEN,
            "after 3/3 failures state = {:?}",
            b.state()
        );
        assert!(
            !b.allow(),
            "OPEN breaker admitted a request before reset timeout"
        );
        assert!(
            b.retry_after() > Duration::ZERO,
            "RetryAfter() = 0 while OPEN"
        );
    }

    #[test]
    fn test_breaker_degradation_threshold_is_sixty_percent() {
        reset_all_breakers();
        let b = breaker_for(
            "test-ratio",
            BreakerOptions {
                failure_threshold: 10,
                reset_timeout: Duration::from_secs(1),
                ..Default::default()
            },
        );
        assert_eq!(
            degradation_threshold(&b.opts),
            6,
            "degradationThreshold() = {}, want 6",
            degradation_threshold(&b.opts)
        );
        let small = breaker_for(
            "test-ratio-1",
            BreakerOptions {
                failure_threshold: 1,
                reset_timeout: Duration::from_secs(1),
                ..Default::default()
            },
        );
        assert_eq!(
            degradation_threshold(&small.opts),
            1,
            "degradationThreshold(threshold=1) = {}, want 1",
            degradation_threshold(&small.opts)
        );
    }

    #[test]
    fn test_breaker_half_open_closes_on_success() {
        reset_all_breakers();
        let base = SystemTime::now();
        let clock = Arc::new(Mutex::new(base));
        let mut b = Breaker::new(
            "test-halfopen",
            BreakerOptions {
                failure_threshold: 1,
                reset_timeout: Duration::from_secs(1),
                ..Default::default()
            },
        );
        set_clock(&mut b, clock.clone());
        let b = Arc::new(b);
        b.record_failure();
        assert_eq!(b.state(), STATE_OPEN, "state = {:?}, want OPEN", b.state());

        *clock.lock().unwrap() = base + Duration::from_secs(2);

        assert!(
            b.allow(),
            "breaker did not admit a probe after reset timeout"
        );
        assert_eq!(
            b.state(),
            STATE_HALF_OPEN,
            "state after probe admission = {:?}, want HALF_OPEN",
            b.state()
        );
        b.record_success();
        assert_eq!(
            b.state(),
            STATE_CLOSED,
            "state after probe success = {:?}, want CLOSED",
            b.state()
        );
    }

    #[test]
    fn test_breaker_half_open_reopens_on_failure_with_backoff() {
        reset_all_breakers();
        let base = SystemTime::now();
        let clock = Arc::new(Mutex::new(base));
        let mut b = Breaker::new(
            "test-backoff",
            BreakerOptions {
                failure_threshold: 1,
                reset_timeout: Duration::from_secs(1),
                backoff_escalation_count: 3,
                max_backoff_multiplier: 16.0,
                ..Default::default()
            },
        );
        set_clock(&mut b, clock.clone());
        let b = Arc::new(b);
        b.record_failure();

        let want = b.retry_after();
        *clock.lock().unwrap() = base + Duration::from_secs(2);
        b.allow();
        b.record_failure(); // probe failed: reopen

        assert_eq!(
            b.state(),
            STATE_OPEN,
            "state after failed probe = {:?}",
            b.state()
        );
        assert_eq!(
            b.retry_after(),
            want,
            "RetryAfter() = {:?}, want {:?} (one probe cycle must not escalate)",
            b.retry_after(),
            want
        );

        // Three failed probe cycles double the reset timeout.
        for _ in 0..3 {
            *clock.lock().unwrap() += Duration::from_secs(10);
            b.allow();
            b.record_failure();
        }
        assert_eq!(
            b.retry_after(),
            2 * want,
            "RetryAfter() = {:?}, want {:?} (three probe cycles must double)",
            b.retry_after(),
            2 * want
        );
    }

    #[test]
    fn test_breaker_half_open_does_not_stall_on_unreported_probe() {
        reset_all_breakers();
        let base = SystemTime::now();
        let clock = Arc::new(Mutex::new(base));
        let mut b = Breaker::new(
            "test-stall",
            BreakerOptions {
                failure_threshold: 1,
                reset_timeout: Duration::from_secs(1),
                ..Default::default()
            },
        );
        set_clock(&mut b, clock.clone());
        let b = Arc::new(b);
        b.record_failure();

        *clock.lock().unwrap() = base + Duration::from_secs(2);
        assert!(b.allow(), "breaker did not admit the first probe");

        *clock.lock().unwrap() = base + Duration::from_secs(4);
        assert!(
            !b.allow(),
            "breaker admitted a second probe while the first was unreported"
        );
        assert_eq!(
            b.state(),
            STATE_OPEN,
            "state = {:?}, want OPEN (unreported probe must reopen)",
            b.state()
        );
    }

    #[test]
    fn test_breaker_reset_closes() {
        reset_all_breakers();
        let b = breaker_for(
            "test-reset",
            BreakerOptions {
                failure_threshold: 1,
                ..Default::default()
            },
        );
        b.record_failure();
        assert_eq!(b.state(), STATE_OPEN, "state = {:?}, want OPEN", b.state());
        b.reset();
        assert_eq!(
            b.state(),
            STATE_CLOSED,
            "state after Reset = {:?}",
            b.state()
        );
        assert_eq!(
            b.retry_after(),
            Duration::ZERO,
            "RetryAfter() = {:?}, want 0 when CLOSED",
            b.retry_after()
        );
    }

    #[test]
    fn test_breaker_for_returns_same_instance() {
        reset_all_breakers();
        let a = breaker_for(
            "test-same",
            BreakerOptions {
                failure_threshold: 2,
                ..Default::default()
            },
        );
        let b = breaker_for(
            "test-same",
            BreakerOptions {
                failure_threshold: 99,
                ..Default::default()
            },
        );
        assert_eq!(
            Arc::as_ptr(&a) as usize,
            Arc::as_ptr(&b) as usize,
            "BreakerFor returned two breakers for the same provider"
        );
        assert_eq!(
            a.opts.failure_threshold, 2,
            "FailureThreshold = {}, want 2 (later options must not apply)",
            a.opts.failure_threshold
        );
    }

    #[test]
    fn test_breaker_for_is_concurrency_safe() {
        reset_all_breakers();
        const N: usize = 50;
        let mut handles: Vec<_> = (0..N)
            .map(|_| {
                thread::spawn(|| {
                    breaker_for(
                        "test-concurrent",
                        BreakerOptions {
                            failure_threshold: 3,
                            ..Default::default()
                        },
                    )
                })
            })
            .collect();
        let first = handles.remove(0).join().unwrap();
        for h in handles {
            let b = h.join().unwrap();
            assert_eq!(
                Arc::as_ptr(&first) as usize,
                Arc::as_ptr(&b) as usize,
                "concurrent BreakerFor produced two instances"
            );
        }
    }

    #[test]
    fn test_all_breaker_statuses() {
        // Verify all_breaker_statuses returns breakers currently in the registry.
        reset_all_breakers();
        let b = breaker_for(
            "test-status-x",
            BreakerOptions {
                failure_threshold: 1,
                ..Default::default()
            },
        );
        b.record_failure();

        let stats = all_breaker_statuses();
        // Our breaker should be present (registry may also contain breakers from
        // parallel tests, so we search by name rather than assuming exclusivity).
        let found = stats.iter().any(|s| s.name == "test-status-x");
        assert!(found, "AllBreakerStatuses() should contain test-status-x");
        if let Some(s) = stats.iter().find(|s| s.name == "test-status-x") {
            assert_eq!(
                s.state, STATE_OPEN,
                "test-status-x state = {:?}, want OPEN",
                s.state
            );
            assert!(
                s.retry_after_ms > 0,
                "test-status-x RetryAfterMs = {}, want > 0",
                s.retry_after_ms
            );
        }
    }
}
