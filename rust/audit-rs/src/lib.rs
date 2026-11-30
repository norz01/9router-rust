//! The Rust port of `internal/audit`.
//! Hash-chained audit log, recorder with background batch writer,
//! OTLP exporter, and retention sweeper.

pub mod port;

pub use port::{
    ActorType, Break, ChainReader, Context, Entry, Event, Outcome, Severity, VerifyReport,
    action_for_route, derive_key, entry_hash, new_entry_id, outcome_for_status, parse_traceparent,
    severity_for, truncate, valid_hex_id,
};
