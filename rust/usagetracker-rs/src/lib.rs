//! The Rust port of `internal/usagetracker`.
//! Tracks in-flight requests, maintains a recent-request ring buffer,
//! broadcasts SSE updates, and parses provider quota payloads.

#![allow(clippy::collapsible_if)]
#![allow(clippy::manual_clamp)]
#![allow(clippy::manual_is_multiple_of)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::extend_with_drain)]
#![allow(clippy::map_entry)]
#![allow(clippy::manual_flatten)]

pub mod quota_parsers;
pub mod tracker;

pub use quota_parsers::{
    ProviderQuotaInfo, QuotaWindow, clamp_percentage, parse_codex_usage_quotas,
    parse_glm_usage_quotas, parse_groq_quotas_from_headers, parse_zed_usage_quotas,
};
pub use tracker::{
    ActiveRequest, BreakerSnapshot, PendingState, RecentRequest, StreamPayload, Tracker,
    get_tracker, new_tracker,
};
