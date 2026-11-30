//! The Rust port of `internal/mitm/handlers`.
//! MITM proxy handlers that intercept IDE-specific requests and forward them
//! to the 9router gateway.

pub mod port;

pub use port::{
    ANTIGRAVITY_IDE_VERSION, fetch_router, handle_antigravity, handle_codex, handle_copilot,
    handle_cursor, handle_kiro, inline_image_mime, pipe_json, pipe_sse, proxy_base, send_error,
    set_proxy_base,
};
