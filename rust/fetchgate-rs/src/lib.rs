//! The Rust port of `internal/fetchgate/`: `Gate`, which paces callers so a
//! burst of simultaneous requests never starts at once.
//!
//! `Gate` is the Go package's pacing primitive: a hard minimum gap between
//! consecutive slots, plus additive per-slot jitter in `[0, max_jitter]`.
//! Used to smooth bursts such as ten accounts refreshing on one IP (issue #30).
//!
//! One type, one mutex, one place to fix it. Mirrors the Go package
//! `internal/fetchgate/` faithfully; `reserve()`'s promised starts are the
//! contract, not wall-clock wake-up times.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{AcquireError, Gate};
