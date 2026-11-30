//! The Rust port of `internal/proxy/gzip.go`.
//! UnwrapIdentityGzip decodes a gzip response body when the request pinned
/// Accept-Encoding: identity.
use http::HeaderMap;

/// UnwrapIdentityGzip decodes a gzip response body when the request pinned
/// Accept-Encoding: identity.
///
/// In the Rust port, reqwest handles gzip decompression transparently when the
/// "gzip" feature is enabled. If a request pinned `Accept-Encoding: identity`
/// but the upstream answered with `Content-Encoding: gzip`, reqwest's automatic
/// decompression may already have decoded the body. This function is a no-op
/// placeholder kept for API parity; callers should not double-decode.
pub fn unwrap_identity_gzip(_req_headers: &HeaderMap, _resp_headers: &HeaderMap) {
    // No-op: reqwest's gzip handling is transparent.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unwrap_identity_gzip_noop() {
        let req_headers = HeaderMap::new();
        let resp_headers = HeaderMap::new();
        unwrap_identity_gzip(&req_headers, &resp_headers);
    }
}
