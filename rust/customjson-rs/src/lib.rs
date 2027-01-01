//! The Rust port of `internal/customjson/`: config normalization, template
//! rendering, and response extraction for custom JSON compatible nodes.
//!
//! Mirrors the Go package `internal/customjson/`:
//!   - `Config` — normalized, persisted configuration of a custom JSON node.
//!   - `normalize` — validates and normalizes client-supplied configuration.
//!   - `build_request` — renders a request template from a translated OpenAI request.
//!   - `extract_text` — lifts the reply out of an endpoint's JSON response.
//!   - `headers` — builds outbound headers including credentials.
//!   - `is_connection` / `from_connection` — connection helpers.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{
    API_TYPE, AUTH_API_KEY_STR, AUTH_BEARER_STR, AUTH_NONE_STR, AuthType, Config, build_request,
    default_request_template, extract_text, from_connection, headers, is_connection, normalize,
};
