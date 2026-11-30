//! The Rust port of `internal/dbtest`.
//!
//! Returns the SQL schema statements used by 9router-go tests.
//! Matches the canonical schema shared with the Next.js dashboard.

pub mod port;

pub use port::schema_statements;
