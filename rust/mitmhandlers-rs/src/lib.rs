//! The Rust port of `internal/mitm/handlers/`: Antigravity/Codex/Copilot/Cursor/Kiro
//! MITM request handlers that rewrite requests and forward them to the 9router proxy.
//!
//! Mirrors the Go package `internal/mitm/handlers/`:
//!   - `RewriteAntigravityUserAgent` — replaces the IDE version in an Antigravity UA.
//!   - `HandleAntigravity` / `HandleCodex` / `HandleCopilot` / `HandleCursor` /
//!     `HandleKiro` — rewrite provider requests and forward to the router.
//!   - `FetchRouter` — blocking HTTP client to the 9router proxy endpoint.
//!   - `PipeSSE` / `PipeJSON` / `SendError` — response piping helpers.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{
    fetch_router, handle_antigravity, handle_codex, handle_copilot, handle_cursor, handle_kiro,
    pipe_json, pipe_sse, rewrite_antigravity_user_agent, send_error,
};

pub use port::{ANTIGRAVITY_IDE_VERSION, IncomingRequest, OutgoingResponse, proxy_base};
