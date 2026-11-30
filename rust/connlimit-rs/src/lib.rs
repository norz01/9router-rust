//! The Rust port of `internal/connlimit`.
//!
//! Per-connection admission control: a concurrency bound on in-flight upstream
//! requests, exponential backoff with jitter on repeated 403/429 failures, and
//! a circuit breaker that fails fast until a cool-down elapses and then admits
//! exactly one half-open probe.
//!
//! All state is keyed by connection ID and held in one process-wide limiter.
//! Every per-connection structure has a lifetime and an eviction path: Close
//! drops a connection's entry, and the registry is capped so it cannot grow
//! without bound.

pub mod port;

pub use port::{
    ConnLimitError, DEFAULT_BASE_BACKOFF, DEFAULT_CONCURRENCY, DEFAULT_COOLDOWN,
    DEFAULT_FAILURE_THRESHOLD, DEFAULT_MAX_BACKOFF, Limiter, acquire, allow, backoff_delay, close,
    is_tos_violation, record_failure, record_success,
};
