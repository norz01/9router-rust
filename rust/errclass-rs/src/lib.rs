//! The Rust port of `internal/errclass`.
//!
//! Classifies an upstream LLM error into a small, provider-agnostic taxonomy:
//! a Kind (what failed) and a Scope (the narrowest routing resource it
//! implicates). Pure string and JSON-body matching, no I/O, no globals, no cgo.

pub mod port;

pub use port::{
    Classification, Kind, Scope, body_error_code, cap_retry_after, classify_detail,
    looks_like_auth_error, looks_like_content_filter, looks_like_context_window,
    looks_like_rate_limit_wrapped, stream_error_frame,
};
