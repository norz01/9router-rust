//! The Rust port of `internal/jsonfence`.
//!
//! Unwraps a ```json code fence from a model answer when the client asked for
//! machine-readable JSON.

pub mod port;

pub use port::{JsonRequested, apply, apply_contents, requested, strip, wants, with};
