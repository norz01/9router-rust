//! The Rust port of `internal/tracing`.
//!
//! Tracing: spans, latency percentiles, JSON output.

pub mod port;

pub use port::{
    json, latency_by_key, record, recent,
};
