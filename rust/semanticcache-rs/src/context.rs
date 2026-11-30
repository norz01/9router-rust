//! The Rust port of `internal/semanticcache/context.go`.
//! Context attachment for cached OpenAI requests.
//!
//! Note: In the Rust port, context attachment uses `std::collections::HashMap`
//! instead of axum::http::Extensions. Callers integrating with axum can store
//! the OpenAIRequest in request extensions themselves.

use crate::types::OpenAIRequest;
use std::collections::HashMap;

/// WithCachedRequest attaches an OpenAIRequest to a context map for later cache storage.
pub fn with_cached_request(context: &mut HashMap<String, OpenAIRequest>, req: OpenAIRequest) {
    context.insert("cached_request".to_string(), req);
}

/// CachedRequestFromContext retrieves the cached OpenAIRequest from a context map.
pub fn cached_request_from_context(
    context: &HashMap<String, OpenAIRequest>,
) -> Option<OpenAIRequest> {
    context.get("cached_request").cloned()
}
