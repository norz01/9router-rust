//! The Rust port of `internal/connlimit/`: per-connection admission control for
//! Antigravity — a concurrency bound on in-flight upstream requests, exponential
//! backoff with jitter on repeated 403/429 failures, and a circuit breaker that
//! fails fast until a cool-down elapses and then admits exactly one half-open probe.
//!
//! Mirrors the Go package `internal/connlimit/`:
//!   - `Limiter` — process-wide registry of per-connection state, keyed by
//!     connection ID, capped so it cannot grow without bound.
//!   - `Allow(connID)` — reports whether a new attempt may proceed now, and how
//!     long to wait (backoff window or breaker open time).
//!   - `Acquire(ctx, connID)` — reserves one in-flight slot, never blocks; returns
//!     a labelled `ErrConnLimit` error at the concurrency limit.
//!   - `RecordSuccess` / `RecordFailure` / `Close` — lifecycle hooks.
//!   - `backoff_delay(failures)` — base (pre-jitter) exponential backoff.
//!   - `is_tos_violation(status, body)` — permanent 403 TOS_VIOLATION bypasses
//!     backoff and breaker entirely.
//!
//! One `Mutex` per connection guards its state; one `Mutex` guards the registry.
//! No threads are spawned, so there is nothing to leak.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{
    AcquireError, DEFAULT_BASE_BACKOFF, DEFAULT_CONCURRENCY, DEFAULT_COOLDOWN,
    DEFAULT_FAILURE_THRESHOLD, DEFAULT_MAX_BACKOFF, ERR_CONN_LIMIT, Limiter, Release,
    backoff_delay, backoff_delay_default, is_tos_violation,
};
