//! The Rust port of `internal/proxy` core HTTP transport.
//! UpstreamError, DoRequest/SendOnce, retry policy, FallbackTransport, RelayTransport,
//! gzip unwrap, no-proxy bypass, and strict-proxy controls.

#![allow(clippy::collapsible_if)]
#![allow(clippy::new_without_default)]
#![allow(clippy::result_large_err)]
#![allow(dead_code)]
#![allow(clippy::empty_line_after_doc_comments)]
#![allow(clippy::tabs_in_doc_comments)]
#![allow(clippy::needless_question_mark)]
#![allow(clippy::unnecessary_get_then_check)]
#![allow(clippy::manual_strip)]

pub mod client;
pub mod deterministic_body;
pub mod error;
pub mod fallback;
pub mod gzip;
pub mod opencode;
pub mod relay;
pub mod retry;
pub mod sse;
pub mod transport;

// Re-exports
pub use client::{
    Context, DirectReplayForbidder, HttpClient, ProxyError, do_request, forbid_direct_replay,
    forbids_direct_replay, insecure_client_for, is_certificate_failure, is_proxy_failure,
    new_json_request, resolve_seat_budget, send_once, strict_only, strict_proxy,
    strict_tls_requested, with_seat_budget, with_strict_proxy,
};
pub use deterministic_body::canonical_chat_body;
pub use error::{ERR_STRICT_PROXY_REQUIRED, ErrStrictProxyRequired, UpstreamError};
pub use fallback::{FallbackTransport, new_fallback_transport};
pub use gzip::unwrap_identity_gzip;
pub use opencode::{
    build_open_code_headers, descending_time_hex, expire_stable_open_code_session,
    generate_open_code_request_id, generate_open_code_session_id, has_valid_open_code_v1_version,
    has_valid_open_code_version, is_canonical_open_code_session, stable_open_code_session_id,
    translate_open_code_session_id,
};
pub use relay::{RelayTransport, relay_endpoint, request_path};
pub use retry::{TransientRetry, retry_transient_upstream, sleep_ctx, transient_retry_policy};
pub use sse::{DEFAULT_HEARTBEAT_INTERVAL, HeartbeatWriter, write_sse_headers};
pub use transport::{build_edge_relay_headers, should_bypass_no_proxy};
