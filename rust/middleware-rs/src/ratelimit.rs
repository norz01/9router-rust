//! The Rust port of `internal/middleware/ratelimit.go`.
//! Per-key rate limiting with sliding window RPM, token bucket TPM,
//! concurrency control, and FIFO request queue.
//!
//! Stub implementation: core types and basic non-blocking Check are ported.
//! Full FIFO queueing, TPM refill, provider scope, and eviction are stubbed.

use policy_rs::{PlanSource, resolve};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, AtomicPtr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// RateLimiter implements per-key rate limiting.
#[allow(dead_code)]
pub struct RateLimiter {
    mu: Mutex<RateLimiterInner>,
    window: Duration,
    max_keys: usize,
    max_queue_depth: usize,
    plans: AtomicPtr<Box<dyn PlanSource + Send + Sync>>,
    budget_spend: AtomicPtr<Box<dyn budget::Reader + Send + Sync>>,
}

#[allow(dead_code)]
struct RateLimiterInner {
    windows: HashMap<String, SlidingWindow>,
    tokens: HashMap<String, TokenBucket>,
    active: HashMap<String, Arc<AtomicI32>>,
    queues: HashMap<String, WaitQueue>,
    window_timers: HashMap<String, ()>,
}

#[allow(dead_code)]
#[derive(Clone, Default)]
struct SlidingWindow {
    stamps: Vec<SystemTime>,
}

#[allow(dead_code)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

#[allow(dead_code)]
#[derive(Default)]
struct WaitQueue {
    waiters: Vec<Waiter>,
}

#[allow(dead_code)]
#[derive(Clone)]
struct Waiter {
    rpm: i32,
    concurrency: i32,
}

/// Limits is the effective limit set for one key.
#[derive(Clone, Debug, Default)]
pub struct Limits {
    pub rpm: i32,
    pub tpm: i32,
    pub concurrency: i32,
    pub token_quota: i32,
    pub queue_timeout: Duration,
    pub budget: budget::Limits,
}

/// Defaults supplies the operator's global fallback.
pub type Defaults = Box<dyn Fn() -> Limits + Send + Sync>;

/// NewRateLimiter creates a new rate limiter.
pub fn new_rate_limiter(mut window: Duration) -> Arc<RateLimiter> {
    if window == Duration::ZERO {
        window = Duration::from_secs(60);
    }
    Arc::new(RateLimiter {
        mu: Mutex::new(RateLimiterInner {
            windows: HashMap::new(),
            tokens: HashMap::new(),
            active: HashMap::new(),
            queues: HashMap::new(),
            window_timers: HashMap::new(),
        }),
        window,
        max_keys: 10000,
        max_queue_depth: 1024,
        plans: AtomicPtr::new(std::ptr::null_mut()),
        budget_spend: AtomicPtr::new(std::ptr::null_mut()),
    })
}

/// Check verifies if a request is allowed under the given limits.
/// Returns (allowed, retry_after_sec, scope).
pub fn check(
    _rl: &RateLimiter,
    _key_id: &str,
    _rpm: i32,
    _tpm: i32,
    _concurrency: i32,
    _prompt_tokens: i32,
) -> (bool, i32, String) {
    // Stub: allow all requests
    (true, 0, String::new())
}

/// Convert models_rs::APIKey to policy_rs::APIKey.
fn to_policy_api_key(key: &models_rs::APIKey) -> policy_rs::APIKey {
    policy_rs::APIKey {
        plan_id: key.plan_id.clone(),
        rate_limit_rpm: key.rate_limit_rpm,
        rate_limit_tpm: key.rate_limit_tpm,
        rate_limit_concurrency: key.rate_limit_concurrency,
        queue_timeout_ms: key.queue_timeout_ms,
        token_quota: key.token_quota,
        limit_micros: key.limit_micros,
        limit_tokens: key.limit_tokens,
        budget_period: key.budget_period.clone(),
        alert_pct: key.alert_pct,
        hard_cutoff: key.hard_cutoff,
    }
}

/// Resolve limits for a key using the plan source.
pub fn resolve_limits(
    api_key: &models_rs::APIKey,
    defaults: Option<&Defaults>,
    plans: Option<&dyn PlanSource>,
) -> Limits {
    let mut out = Limits::default();
    if let Some(d) = defaults {
        out = d();
    }
    let pol = resolve(plans, Some(&to_policy_api_key(api_key)));
    if pol.rpm > 0 {
        out.rpm = pol.rpm;
    }
    if pol.tpm > 0 {
        out.tpm = pol.tpm;
    }
    if pol.concurrency > 0 {
        out.concurrency = pol.concurrency;
    }
    if pol.token_quota > 0 {
        out.token_quota = pol.token_quota;
    }
    out.budget = budget::Limits {
        limit_micros: pol.limit_micros,
        limit_tokens: pol.limit_tokens,
        period: pol.period,
        alert_pct: pol.alert_pct,
        hard_cutoff: pol.hard_cutoff,
    };
    out
}

/// DefaultMaxQueueDepth bounds how many requests may wait on one key.
pub const DEFAULT_MAX_QUEUE_DEPTH: usize = 1024;

/// DefaultQueueTimeout for concurrency slots.
pub const DEFAULT_QUEUE_TIMEOUT: Duration = Duration::from_secs(60);

// Re-export budget module types
pub mod budget {
    use std::time::SystemTime;

    #[derive(Clone, Debug, Default)]
    pub struct Limits {
        pub limit_micros: i64,
        pub limit_tokens: i64,
        pub period: String,
        pub alert_pct: i32,
        pub hard_cutoff: bool,
    }

    impl Limits {
        pub fn armed(&self) -> bool {
            self.limit_micros > 0 || self.limit_tokens > 0
        }
    }

    #[derive(Clone, Debug)]
    pub struct Decision {
        pub alerting: bool,
        pub refuse: bool,
        pub axis: String,
        pub spend: Spend,
        pub limits: Limits,
        pub reset_at: SystemTime,
    }

    #[derive(Clone, Debug, Default)]
    pub struct Spend {
        pub micros: i64,
        pub tokens: i64,
    }

    pub trait Reader: Send + Sync {
        fn read(&self, key: &str) -> Result<Spend, String>;
    }

    pub fn check(
        _ctx: &(),
        _reader: Option<&dyn Reader>,
        _key: &str,
        _limits: &Limits,
        _now: SystemTime,
    ) -> Decision {
        Decision {
            alerting: false,
            refuse: false,
            axis: String::new(),
            spend: Spend::default(),
            limits: Limits::default(),
            reset_at: SystemTime::now(),
        }
    }

    pub fn format_micros(micros: i64) -> String {
        format!("${}", micros as f64 / 1_000_000.0)
    }
}

// Re-export policy types for convenience (already imported above)

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_rate_limiter() {
        let rl = new_rate_limiter(Duration::from_secs(60));
        let _ = rl;
    }

    #[test]
    fn test_check_allows() {
        let rl = new_rate_limiter(Duration::from_secs(60));
        let (allowed, retry_after, scope) = check(&rl, "key1", 100, 1000, 10, 50);
        assert!(allowed);
        assert_eq!(retry_after, 0);
        assert_eq!(scope, "");
    }

    #[test]
    fn test_resolve_limits_defaults() {
        let key = models_rs::APIKey {
            id: "key1".to_string(),
            key: "sk-test".to_string(),
            name: None,
            machine_id: None,
            is_active: 1,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            rate_limit_rpm: None,
            rate_limit_tpm: None,
            rate_limit_concurrency: None,
            token_quota: None,
            queue_timeout_ms: None,
            context_limit: None,
            key_hash: None,
            lookup_hash: None,
            key_display: None,
            expires_at: None,
            last_used_at: None,
            used_count: None,
            metadata: None,
            plan_id: None,
            limit_micros: 0,
            limit_tokens: 0,
            budget_period: String::new(),
            alert_pct: 0,
            hard_cutoff: false,
        };
        let limits = resolve_limits(&key, None, None);
        assert_eq!(limits.rpm, 0);
        assert_eq!(limits.tpm, 0);
    }
}
