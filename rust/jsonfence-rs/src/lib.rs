//! The Rust port of `internal/jsonfence/`: `Strip`, `Apply`, `ApplyContents`
//! and `Wants`.
//!
//! `Strip` unwraps a ```json / ``` code fence around an otherwise valid JSON
//! document. `Apply` strips when the request asked for JSON; `ApplyContents`
//! additionally unwraps fenced text inside chat-completion `content` fields.
//! `Wants` reads `response_format` from a raw request body.
//!
//! Mirrors the Go package `internal/jsonfence/`. The Go context flag
//! (`With`/`Requested`) becomes a `requested: bool` parameter — Go's
//! `context.Context` has no direct Rust equivalent, and the flag is the only
//! part of the context these functions inspect.
//!
//! `Strip` and friends never mutate their input (they take `&[u8]`).

#![forbid(unsafe_code)]

pub mod port;

pub use port::{apply, apply_contents, strip, wants};
