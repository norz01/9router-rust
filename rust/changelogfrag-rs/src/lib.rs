//! The Rust port of `internal/changelogfrag/`: assembling `CHANGELOG.md` from
//! the pending fragments in `.changes/`.
//!
//! Mirrors the Go package `internal/changelogfrag/`:
//!   - `Assemble` reads the released changelog and the pending fragments and
//!     splices them into the `[Unreleased]` section, newest first.
//!   - `Merge` files every pending fragment under a new `## [<tag>] - <date>`
//!     release heading, folding the old `[Unreleased]` body in beneath them.
//!   - `ApplyMerge` persists the merge and removes the consumed fragments.
//!
//! Fragment files are sorted by natural PR number (219 above 217, 1000 above
//! 219), because a higher PR number was written later.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{
    DIR, FILE_SUFFIX, Fragment, MAIN_FILE, Result, UNRELEASED_HEADING, apply_merge, assemble,
    is_fragment, merge, read_fragments,
};
