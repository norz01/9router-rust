//! The Rust port of `internal/tracing/`: in-memory trace spans with per
//! provider+model latency statistics.
//!
//! `record` appends a completed span, `recent` reads the ring, `latency_by_key`
//! aggregates p50/p95/p99 per `provider/model`, and `json` renders the debug
//! endpoint payload. Mirrors the Go package `internal/tracing/` faithfully.
//!
//! Package state is a `LazyLock`-held `RwLock`, mirroring the Go package's
//! package-level `sync.RWMutex`. `start` is captured at first access rather
//! than at program start, so `uptime_secs` measures from first use.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{LatencyStats, Span, json, latency_by_key, recent, record};
