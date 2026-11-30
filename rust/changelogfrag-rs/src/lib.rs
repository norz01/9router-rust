//! The Rust port of `internal/changelogfrag`.
//!
//! Assembles the changelog the dashboard renders from a released
//! `CHANGELOG.md` plus the per-PR fragments in `.changes/`.

pub mod port;

pub use port::{
    apply_merge, assemble, merge, DIR, FILE_SUFFIX, MAIN_FILE, UNRELEASED_HEADING,
    AssembleResult,
};
