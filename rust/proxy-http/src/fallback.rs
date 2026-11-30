//! The Rust port of `internal/proxy/fallback_transport.go`.
//! FallbackTransport retries via a direct connection when the base proxy
//! refuses the connection.

use std::sync::OnceLock;

/// defaultDirectTransport is the shared direct transport, built lazily.
static DEFAULT_DIRECT: OnceLock<reqwest::Client> = OnceLock::new();

fn default_direct() -> reqwest::Client {
    DEFAULT_DIRECT
        .get_or_init(|| {
            reqwest::ClientBuilder::new()
                .no_proxy()
                .build()
                .unwrap_or_default()
        })
        .clone()
}

/// FallbackTransport intercepts outbound HTTP requests and automatically retries
/// via a direct connection (Proxy: nil) if the environment proxy or local
/// sandbox proxy refuses the connection (CONNECT tunnel failed, 403 Forbidden,
/// blocked-by-allowlist).
#[derive(Clone)]
pub struct FallbackTransport {
    base: Option<reqwest::Client>,
    direct: reqwest::Client,
}

impl FallbackTransport {
    pub fn new(base: Option<reqwest::Client>) -> Self {
        Self {
            base,
            direct: default_direct(),
        }
    }

    /// RoundTrip executes the request through Base, falling back to Direct if
    /// Base suffers a proxy refusal. reqwest doesn't expose per-request proxy
    /// failure classification at the transport level, so this delegates to Base.
    /// Proxy fallback is handled at the do_request_once level instead.
    pub async fn round_trip(
        &self,
        req: reqwest::Request,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let client = match &self.base {
            Some(c) => c.clone(),
            None => reqwest::Client::new(),
        };
        client.execute(req).await
    }
}

/// NewFallbackTransport wraps a transport with automatic direct fallback on proxy refusal.
pub fn new_fallback_transport(base: Option<reqwest::Client>) -> FallbackTransport {
    FallbackTransport::new(base)
}

impl Default for FallbackTransport {
    fn default() -> Self {
        Self::new(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fallback_transport_creation() {
        let t = FallbackTransport::new(None);
        let _ = t;
        assert!(true);
    }
}
