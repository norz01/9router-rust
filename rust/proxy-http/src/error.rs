//! The Rust port of `internal/proxy/proxy.go` error types.
//! UpstreamError captures a non-200 upstream response; ErrStrictProxyRequired
//! reports a strict-proxy refusal.

use http::HeaderMap;
use std::error::Error;
use std::fmt;

/// UpstreamError captures a non-200 upstream response.
///
/// Body is the (possibly truncated) upstream body. Header carries rate-limit
/// carriers such as Retry-After — a Gemini/Antigravity 429 body repeats the
/// wait in a google.rpc.RetryInfo payload at best — and the error is built
/// where the response is still in hand, so this is the only chance to keep them.
/// ReadErr records a failure to read the error body in full; the status and
/// whatever bytes arrived are still valid and callers branch on the status, so
/// a read failure must not erase it.
#[derive(Debug, Clone)]
pub struct UpstreamError {
    pub status_code: u16,
    pub body: Vec<u8>,
    pub header: HeaderMap,
    pub read_err: Option<String>,
}

impl UpstreamError {
    pub fn new(
        status_code: u16,
        body: Vec<u8>,
        header: HeaderMap,
        read_err: Option<String>,
    ) -> Self {
        Self {
            status_code,
            body,
            header,
            read_err,
        }
    }

    pub fn status_code(&self) -> u16 {
        self.status_code
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn header(&self) -> &HeaderMap {
        &self.header
    }

    pub fn read_err(&self) -> Option<&str> {
        self.read_err.as_deref()
    }
}

impl fmt::Display for UpstreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let body = String::from_utf8_lossy(&self.body);
        let trimmed = body.trim();

        if trimmed.starts_with("<!DOCTYPE html") || trimmed.starts_with("<html") {
            let lower = trimmed.to_lowercase();
            if lower.contains("cloudflare") || lower.contains("attention required") {
                return write!(
                    f,
                    "upstream returned {}: Cloudflare WAF challenge (Attention Required!): check User-Agent or network proxy",
                    self.status_code
                );
            }
            if let Some(title_start) = lower.find("<title>") {
                if let Some(title_end) = lower[title_start..].find("</title>") {
                    let title_text = trimmed[title_start + 7..title_start + title_end].trim();
                    return write!(
                        f,
                        "upstream returned {}: HTML page ({})",
                        self.status_code, title_text
                    );
                }
            }
            return write!(f, "upstream returned {}: HTML error page", self.status_code);
        }

        let body = if trimmed.len() > 512 {
            format!("{}... (truncated)", &trimmed[..512])
        } else {
            trimmed.to_string()
        };

        if !body.is_empty() {
            write!(f, "upstream returned {}: {}", self.status_code, body)
        } else {
            write!(f, "upstream returned {}", self.status_code)
        }
    }
}

impl Error for UpstreamError {}

/// ErrStrictProxyRequired reports a request that was told never to leave over
/// the direct IP and could not honour that. Mirrors upstream's
/// "[ProxyFetch] Proxy required but failed (strictProxy=true)" refusal
/// (decolua/9router#4333).
#[derive(Debug)]
pub struct ErrStrictProxyRequired;

impl fmt::Display for ErrStrictProxyRequired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("proxy required but failed (strictProxy=true)")
    }
}

impl Error for ErrStrictProxyRequired {}

pub const ERR_STRICT_PROXY_REQUIRED: &str = "proxy required but failed (strictProxy=true)";
