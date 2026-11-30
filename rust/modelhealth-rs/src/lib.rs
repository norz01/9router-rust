//! The Rust port of `internal/modelhealth`.
//!
//! Model health tracking: failure counting, disable thresholds, and config
//! defaults for the model health loop.

pub mod port;

pub use port::{default, reset_loop_for_test, should_disable};
