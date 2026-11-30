//! The Rust port of `internal/fetchgate`.
//!
//! Gate serializes callers and enforces a minimum spacing between the slots it
//! hands out. The zero value is unusable; call New.

pub mod port;

pub use port::{Gate, new};
