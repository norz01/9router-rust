//! The Rust port of `internal/proxy/relay_transport.go`.
//! RelayTransport redirects every request at an edge relay, naming the
/// request's own URL as the destination via x-relay-target / x-relay-path.
use http::HeaderMap;
use url::Url;

/// RelayTransport redirects every request it sees at an edge relay, naming the
/// request's own URL as the destination.
#[derive(Clone)]
pub struct RelayTransport {
    base: reqwest::Client,
    relay: Option<Url>,
}

impl RelayTransport {
    pub fn new(relay_url: &str, base: Option<reqwest::Client>) -> Self {
        let relay = Url::parse(relay_url.trim());
        let relay = if let Ok(u) = relay {
            if u.host_str().is_none() {
                None
            } else {
                Some(u)
            }
        } else {
            None
        };
        Self {
            base: base.unwrap_or_default(),
            relay,
        }
    }

    /// round_trip executes the request through the relay, setting
    /// x-relay-target and x-relay-path headers.
    pub async fn round_trip(
        &self,
        method: http::Method,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<reqwest::Response, reqwest::Error> {
        if let Some(relay) = &self.relay {
            let mut header_map = http::HeaderMap::new();
            header_map.insert("content-type", "application/json".parse().unwrap());
            for (k, v) in headers {
                if let Ok(hk) = http::header::HeaderName::from_bytes(k.as_bytes()) {
                    if let Ok(hv) = http::header::HeaderValue::from_str(v) {
                        header_map.insert(hk, hv);
                    }
                }
            }

            let has_relay_target = headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("x-relay-target"));

            if !has_relay_target {
                let parsed = url::Url::parse(url).ok();
                let scheme = parsed.as_ref().map(|u| u.scheme()).unwrap_or("https");
                let host = parsed.as_ref().and_then(|u| u.host_str()).unwrap_or("");
                let target = format!("{scheme}://{host}");
                let path = parsed
                    .map(|u| {
                        let p = u.path();
                        let p = if p.is_empty() { "/" } else { p };
                        if let Some(q) = u.query() {
                            format!("{p}?{q}")
                        } else {
                            p.to_string()
                        }
                    })
                    .unwrap_or_else(|| url.to_string());
                header_map.insert("x-relay-target", target.parse().unwrap());
                header_map.insert("x-relay-path", path.parse().unwrap());
            }

            // Move the dial to the relay
            let mut relay_uri_str = format!(
                "{}://{}{}",
                relay.scheme(),
                relay.host_str().unwrap_or(""),
                relay.path()
            );
            if let Some(query) = relay.query() {
                relay_uri_str.push('?');
                relay_uri_str.push_str(query);
            }

            let mut builder = self
                .base
                .request(method, &relay_uri_str)
                .body(body.to_vec());
            builder = builder.headers(header_map);
            let req = builder.build()?;
            return self.base.execute(req).await;
        }

        let mut builder = self.base.request(method, url).body(body.to_vec());
        let mut header_map = http::HeaderMap::new();
        header_map.insert("content-type", "application/json".parse().unwrap());
        for (k, v) in headers {
            if let Ok(hk) = http::header::HeaderName::from_bytes(k.as_bytes()) {
                if let Ok(hv) = http::header::HeaderValue::from_str(v) {
                    header_map.insert(hk, hv);
                }
            }
        }
        builder = builder.headers(header_map);
        let req = builder.build()?;
        self.base.execute(req).await
    }
}

/// request_path is the path plus query a relay should forward to.
pub fn request_path(uri: &http::Uri) -> String {
    let path = uri.path();
    let path = if path.is_empty() { "/" } else { path };
    if let Some(query) = uri.query() {
        format!("{path}?{query}")
    } else {
        path.to_string()
    }
}

/// RelayEndpoint reports the destination an edge relay is configured to front,
/// from the pair the transport stamps, or "" when the request is not relayed.
pub fn relay_endpoint(headers: &HeaderMap) -> String {
    let target = headers
        .get("x-relay-target")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    if target.is_empty() {
        return String::new();
    }
    let path = headers
        .get("x-relay-path")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    if path.is_empty() {
        return target.to_string();
    }
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    format!("{}{}", target.trim_end_matches('/'), path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_request_path() {
        let uri = http::Uri::from_static("https://example.com/foo?bar=baz");
        assert_eq!(request_path(&uri), "/foo?bar=baz");
    }

    #[test]
    fn test_request_path_no_path() {
        let uri = http::Uri::from_static("https://example.com");
        assert_eq!(request_path(&uri), "/");
    }

    #[test]
    fn test_relay_endpoint() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-relay-target",
            "https://relay.example.com".parse().unwrap(),
        );
        headers.insert("x-relay-path", "/api/v1/chat".parse().unwrap());
        assert_eq!(
            relay_endpoint(&headers),
            "https://relay.example.com/api/v1/chat"
        );
    }

    #[test]
    fn test_relay_endpoint_no_path() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-relay-target",
            "https://relay.example.com".parse().unwrap(),
        );
        assert_eq!(relay_endpoint(&headers), "https://relay.example.com");
    }

    #[test]
    fn test_relay_endpoint_not_relayed() {
        let headers = HeaderMap::new();
        assert_eq!(relay_endpoint(&headers), "");
    }
}
