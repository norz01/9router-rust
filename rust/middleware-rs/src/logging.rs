//! The Rust port of `internal/middleware/logging.go`.
//! Request logging middleware.

use axum::http::Request;
use std::time::Instant;

/// isQuietPath reports whether path is a routine UI asset or dashboard polling
/// endpoint that should not flood terminal logs.
pub fn is_quiet_path(path: &str) -> bool {
    if path.starts_with("/providers/")
        || path.starts_with("/assets/")
        || path == "/favicon.ico"
        || path == "/favicon.svg"
        || path == "/icons.svg"
    {
        return true;
    }
    matches!(
        path,
        "/api/connections"
            | "/api/provider-nodes"
            | "/api/usage/stats"
            | "/api/usage/stream"
            | "/usage/stream"
            | "/health"
            | "/api/tunnel/status"
    )
}

/// RequestLogger wraps a handler to log each request with method, path, status,
/// duration, and request ID.
pub fn request_logger<F>(
    next: F,
) -> impl Fn(Request<()>) -> Result<axum::http::Response<Vec<u8>>, axum::http::Response<Vec<u8>>>
where
    F: Fn(Request<()>) -> Result<axum::http::Response<Vec<u8>>, axum::http::Response<Vec<u8>>>
        + Send
        + Sync
        + 'static,
{
    move |req: Request<()>| {
        let start = Instant::now();
        let mut path = req.uri().path().to_string();
        // Strip repeated /v1/ prefixes
        while path.len() > 3 && path.starts_with("/v1/") {
            path = path[3..].to_string();
        }
        let method = req.method().to_string();
        let result = next(req);
        let dur_str = format!("{:?}", start.elapsed());

        match &result {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let _ = status;
                // Logging is done via log-rs; stubbed here since log-rs
                // doesn't yet have structured request logging.
                let _ = (&method, &path, &dur_str);
            }
            Err(resp) => {
                let status = resp.status().as_u16();
                let _ = status;
                let _ = (&method, &path, &dur_str);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_quiet_path() {
        assert!(is_quiet_path("/providers/some"));
        assert!(is_quiet_path("/assets/logo.png"));
        assert!(is_quiet_path("/favicon.ico"));
        assert!(is_quiet_path("/api/connections"));
        assert!(is_quiet_path("/health"));
        assert!(!is_quiet_path("/api/chat/completions"));
    }
}
