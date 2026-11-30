//! The Rust port of `internal/observ`.
//! Prometheus metrics for the gateway. Every Metrics instance owns a private
//! registry so parallel instances cannot collide.

pub mod port;

pub use port::{
    Metrics, TOKEN_KIND_COMPLETION, TOKEN_KIND_PROMPT, add_cost_micros, add_tokens, default,
    inc_fallback, inc_rate_limit_reject, inc_upstream_error, key_ref, label,
    observe_rate_limit_queue_wait, record_duration, record_guardrail_decision, record_request,
    record_ttft, record_usage, status_label,
};
