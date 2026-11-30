//! The Rust port of `internal/middleware`.
//! Auth, rate limiting, logging, request ID, and body limit middleware.

#![allow(clippy::result_large_err)]
#![allow(clippy::collapsible_if)]
#![allow(clippy::map_clone)]
#![allow(clippy::manual_div_ceil)]
#![allow(clippy::unnecessary_map_or)]
#![allow(dead_code)]

pub mod auth;
pub mod dashboard_auth;
pub mod logging;
pub mod max_body;
pub mod ratelimit;
pub mod ratelimit_tokens;
pub mod request_id;
