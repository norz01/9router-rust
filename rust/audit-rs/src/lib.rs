//! Audit log: append-only event store with HMAC hash chain, background recorder,
//! retention sweeper, and OTLP/HTTP log exporter.
//! Port of `internal/audit/`: entry.go, event.go, recorder.go, chain.go,
//! retention.go, otlp.go, otlp_encode.go.
//!
//! Pure Rust port, std only + sha2/hex/serde_json/flate2/reqwest/urlencoding.
//! Zero C deps, no unsafe.

pub mod chain;
pub mod entry;
pub mod event;
pub mod otlp;
pub mod otlp_encode;
pub mod recorder;
pub mod retention;

#[cfg(test)]
mod test_utils;
#[cfg(test)]
mod tests;

// Re-export commonly used items at crate root.
pub use chain::{Break, VerifyReport, derive_key, entry_hash, verify};
pub use entry::{Entry, new_entry_id, truncate};
pub use event::{
    ActorAPIKey, ActorDashboard, ActorSystem, Event, OutcomeDenied, OutcomeFailure, OutcomeSuccess,
    SeverityError, SeverityInfo, SeverityWarn, action_for_route, crud_verb, outcome_for_status,
    parse_traceparent, severity_for, to_entry, valid_hex_id,
};
pub use otlp::{OTLPConfig, OTLPExporter, resolve_otlp_config};
pub use otlp_encode::{OtlpLogsData, OtlpResource, OtlpScope, OtlpScopeLogs, log_record};
pub use recorder::{Config as RecorderConfig, ExporterStats, Recorder, Stats, new as recorder_new};
pub use retention::{Sweeper as sweeper_new, Sweeper};
