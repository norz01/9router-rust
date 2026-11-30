//! The Rust port of `internal/proxy/executor/upstream_headers.go`.
//! Port of open-sse/utils/upstreamHeaders.js.
//!
//! The upstream's retry and rate-limit headers tell the client when a throttle
//! is temporary and when it is worth trying again. Without them a 429 or a
//! rate-limit refusal reaches the caller as an opaque failure with no way to
//! back off intelligently, and a gateway in front of us cannot make a decision
//! on our behalf either.

const ANTHROPIC_RATE_LIMIT_PREFIX: &str = "anthropic-ratelimit-";

use http::HeaderMap;

// exact_forwarded_headers are copied verbatim.
const EXACT_FORWARDED_HEADERS: &[&str] = &[
    "retry-after",
    "x-should-retry",
    // Claude subscription slow-mode response state headers (OMP anthropic-slow-mode.ts).
    "anthropic-usage-limit",
];

/// forward_upstream_response_headers copies the retry and rate-limit headers
/// from the upstream response onto ours. It must run before anything writes a
/// status.
pub fn forward_upstream_response_headers(
    w: &mut dyn crate::executor::ResponseWriter,
    upstream: &http::HeaderMap,
) {
    if upstream.is_empty() {
        return;
    }
    for (name, values) in upstream.iter() {
        let name_str = name.as_str();
        let lower = name_str.to_lowercase();
        if !EXACT_FORWARDED_HEADERS.contains(&lower.as_str())
            && !lower.starts_with(ANTHROPIC_RATE_LIMIT_PREFIX)
        {
            continue;
        }
        if let Ok(v) = values.to_str() {
            for value in v.split(',') {
                if let Ok(header_name) = http::HeaderName::from_bytes(lower.as_bytes()) {
                    if let Ok(header_value) = value.trim().parse() {
                        w.header().append(header_name, header_value);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::ResponseWriter;
    use http::HeaderMap;

    #[test]
    fn test_forward_upstream_response_headers() {
        let mut upstream = HeaderMap::new();
        upstream.insert("retry-after", "30".parse().unwrap());
        upstream.insert("x-should-retry", "true".parse().unwrap());
        upstream.insert(
            "anthropic-ratelimit-remaining-requests",
            "50".parse().unwrap(),
        );
        upstream.insert("content-type", "application/json".parse().unwrap());
        upstream.insert("x-custom", "value".parse().unwrap());

        let mut writer = MockResponseWriter::new();
        forward_upstream_response_headers(&mut writer, &upstream);

        let headers = writer.header();
        let target = http::HeaderName::from_static("retry-after");
        assert!(headers.get(&target).is_some());
        let target = http::HeaderName::from_static("x-should-retry");
        assert!(headers.get(&target).is_some());
        let target = http::HeaderName::from_static("anthropic-ratelimit-remaining-requests");
        assert!(headers.get(&target).is_some());
        assert!(headers.get("content-type").is_none());
        assert!(headers.get("x-custom").is_none());
    }
}

struct MockResponseWriter {
    headers: HeaderMap,
}

impl MockResponseWriter {
    fn new() -> Self {
        Self {
            headers: HeaderMap::new(),
        }
    }
}

impl crate::executor::ResponseWriter for MockResponseWriter {
    fn header(&mut self) -> &mut http::HeaderMap {
        &mut self.headers
    }

    fn write_header(&mut self, _status_code: u16) {}

    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
