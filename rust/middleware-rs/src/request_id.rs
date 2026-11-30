//! The Rust port of `internal/middleware/request_id.go`.
//! Request ID helpers: generate and extract correlation IDs.

use std::sync::atomic::{AtomicU64, Ordering};

static REQ_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Header name for the request ID.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Generate a unique request ID using an atomic counter.
pub fn generate_request_id() -> String {
    let n = REQ_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("req_{n:x}")
}

/// GetRequestIDFromExtensions retrieves the request ID from request extensions.
pub fn get_request_id_from_extensions(ext: &axum::http::Extensions) -> String {
    ext.get::<String>().cloned().unwrap_or_default()
}

/// SetRequestIDOnExtensions stores the request ID on request extensions.
pub fn set_request_id_on_extensions(ext: &mut axum::http::Extensions, req_id: String) {
    ext.insert(req_id);
}
