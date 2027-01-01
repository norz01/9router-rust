//! The Rust port of `internal/observ/`: Prometheus metrics (counters and
//! histograms) with bounded labels and a text exposition handler.
//!
//! Mirrors the Go package `internal/observ/`:
//!   - `Metrics` — owns one registry and the collectors registered in it.
//!   - `record_request`, `record_duration`, `record_ttft`, `add_tokens`,
//!     `add_cost_micros`, `inc_fallback`, `inc_upstream_error`,
//!     `inc_rate_limit_reject`, `observe_rate_limit_queue_wait`,
//!     `record_guardrail_decision`, `record_usage` — recording helpers over the
//!     process-wide default instance.
//!   - `label` / `key_ref` — bounded, credential-safe label values.
//!   - `handler` / `handler_for` — Prometheus text exposition of a registry.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{
    FALLBACK_REASON_NO_CONNECTION, FALLBACK_REASON_UNHEALTHY, FALLBACK_REASON_UPSTREAM_ERROR,
    Metrics, TOKEN_KIND_COMPLETION, TOKEN_KIND_PROMPT, add_tokens, default_metrics, handler,
    handler_for, inc_fallback, inc_rate_limit_reject, inc_upstream_error, key_ref, label,
    observe_rate_limit_queue_wait, observe_rate_limit_queue_wait_for, record_duration,
    record_guardrail_decision, record_request, record_ttft, record_usage, status_label,
};
