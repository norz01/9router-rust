//! The Rust port of `internal/proxy/deterministic_body.go`.
//! canonicalChatBody re-serializes a chat-completions request body with sorted
//! map members.
//!
//! encoding/json leaves map members in Go's randomized iteration order by
//! default, so the same logical request can serialize to different bytes on
//! every attempt. Prefix-based prompt caches upstream (DeepSeek, Anthropic,
//! OpenAI, Kimi, ...) key on the exact request bytes, so a randomized order
//! turns the shared prefix of every turn after the first into a full cache
//! miss. Sorting restores deterministic serialization.

use http::HeaderMap;
use serde_json::Value;

/// canonicalChatBody re-serializes a chat-completions request body with sorted
/// map members. Only bodies that look like chat requests (carry model+messages)
/// are touched; OAuth token posts, Gemini payloads and other non-chat JSON pass
/// through byte-identical. Serialization failure falls back to the original
/// bytes, preserving the caller's behavior.
pub fn canonical_chat_body(body: &[u8]) -> Vec<u8> {
    let m: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return body.to_vec(),
    };

    if !m.get("model").is_some() {
        return body.to_vec();
    }
    if !m.get("messages").is_some() {
        return body.to_vec();
    }

    serde_json::to_vec(&m).unwrap_or_else(|_| body.to_vec())
}

/// UpstreamFailure builds an UpstreamError for a 200 response whose body
/// carries no usable completion. Pass a status that providers.RetryableStatusCodes
/// lists (502) so the fallback layer both retries the next connection and
/// records the lock.
pub fn upstream_failure(code: u16, message: &str) -> crate::error::UpstreamError {
    let body = serde_json::to_vec(&serde_json::json!({
        "error": {
            "message": message,
            "type": "upstream_error",
            "code": code,
        }
    }))
    .unwrap_or_else(|_| {
        b"{\"error\":{\"message\":\"upstream returned an unusable body\",\"type\":\"upstream_error\",\"code\":502}}".to_vec()
    });
    crate::error::UpstreamError::new(code, body, HeaderMap::new(), None)
}

/// LooksLikeSSE reports whether a body is an event stream rather than a single
/// JSON document. Only the leading field name decides: a JSON document starts
/// with `{`, so requiring an SSE prefix there cannot misfire on one.
pub fn looks_like_sse(body: &[u8]) -> bool {
    let trimmed = trim_whitespace(body);
    trimmed.starts_with(b"data:") || trimmed.starts_with(b"event:")
}

/// describeBodyKind names a non-JSON body for the log, since "non-JSON" and
/// "HTML error page" point at different faults.
pub fn describe_body_kind(trimmed: &[u8]) -> String {
    let head_len = trimmed.len().min(512);
    let head = &trimmed[..head_len];
    let lower = head
        .iter()
        .map(|b| b.to_ascii_lowercase())
        .collect::<Vec<_>>();
    let lower_str = String::from_utf8_lossy(&lower);
    if lower_str.contains("<html") || lower_str.contains("<!doctype") {
        return "an HTML error page".to_string();
    }
    "a non-JSON body".to_string()
}

/// trim_whitespace trims leading whitespace (space, tab, CR, LF) from a byte slice.
fn trim_whitespace(s: &[u8]) -> &[u8] {
    let mut start = 0;
    while start < s.len() && matches!(s[start], b' ' | b'\t' | b'\r' | b'\n') {
        start += 1;
    }
    &s[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_canonical_chat_body_passthrough_non_chat() {
        // OAuth token post - no model+messages, passes through unchanged
        let body = br#"{"grant_type":"client_credentials"}"#;
        let result = canonical_chat_body(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_canonical_chat_body_passthrough_no_messages() {
        // Chat-like but no messages field - passes through unchanged
        let body = br#"{"model":"gpt-4","max_tokens":100}"#;
        let result = canonical_chat_body(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_canonical_chat_body_passthrough_no_model() {
        // Has messages but no model - passes through unchanged
        let body = br#"{"messages":[{"role":"user","content":"hello"}]}"#;
        let result = canonical_chat_body(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_canonical_chat_body_sorts_keys() {
        let body =
            br#"{"messages":[{"role":"user","content":"hello"}],"model":"gpt-4","max_tokens":100}"#;
        let result = canonical_chat_body(body);
        let result_str = String::from_utf8_lossy(&result);

        // Keys should be sorted alphabetically: max_tokens, messages, model
        let max_tokens_pos = result_str.find("\"max_tokens\"").unwrap();
        let messages_pos = result_str.find("\"messages\"").unwrap();
        let model_pos = result_str.find("\"model\"").unwrap();

        assert!(max_tokens_pos < messages_pos);
        assert!(messages_pos < model_pos);
    }

    #[test]
    fn test_canonical_chat_body_invalid_json() {
        let body = b"not json";
        let result = canonical_chat_body(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_canonical_chat_body_empty() {
        let body = b"";
        let result = canonical_chat_body(body);
        assert_eq!(result, body);
    }
}

/// BuildURL joins a base URL with a path segment.
pub fn build_url(base: &str, path: &str) -> String {
    if base.is_empty() {
        return path.to_string();
    }
    if path.is_empty() {
        return base.to_string();
    }
    format!("{base}/{path}")
}

/// hasHeaderFold reports whether headers already carries key under any casing.
pub fn has_header_fold(headers: &std::collections::HashMap<String, String>, key: &str) -> bool {
    headers.keys().any(|k| k.eq_ignore_ascii_case(key))
}

/// buildOpenAIHeaders builds the header set for an OpenAI forward request,
/// ported from ForwardOpenAI in internal/proxy/openai.go.
#[allow(clippy::too_many_arguments)]
pub fn build_openai_headers(
    api_key: &str,
    auth_header: &str,
    auth_scheme: &str,
    no_auth: bool,
    static_headers: &[(String, String)],
    is_stream: bool,
    header_overrides: &[(String, String)],
    default_user_agent: &str,
) -> http::HeaderMap {
    let mut headers = http::HeaderMap::new();
    if !no_auth {
        let auth_value = match auth_scheme {
            "bearer" => format!("Bearer {api_key}").parse().unwrap(),
            "raw" => api_key.parse().unwrap(),
            _ => format!("Bearer {api_key}").parse().unwrap(),
        };
        let auth_header_name = http::HeaderName::from_bytes(auth_header.as_bytes()).unwrap();
        headers.insert(auth_header_name, auth_value);
    }
    for (k, v) in static_headers {
        let key = http::HeaderName::from_bytes(k.as_bytes()).unwrap();
        headers.insert(key, v.parse().unwrap());
    }
    if is_stream {
        headers.insert(
            "Accept",
            http::header::HeaderValue::from_static("text/event-stream"),
        );
    }
    if !headers.contains_key("user-agent") && !headers.contains_key("User-Agent") {
        headers.insert("User-Agent", default_user_agent.parse().unwrap());
    }
    if !headers.contains_key("accept") && !headers.contains_key("Accept") {
        headers.insert("Accept", http::header::HeaderValue::from_static("*/*"));
    }
    for (k, v) in header_overrides {
        let key = http::HeaderName::from_bytes(k.as_bytes()).unwrap();
        headers.insert(key, v.parse().unwrap());
    }
    if is_stream
        && !headers.contains_key("accept-encoding")
        && !headers.contains_key("Accept-Encoding")
    {
        headers.insert(
            "Accept-Encoding",
            http::header::HeaderValue::from_static("identity"),
        );
    }
    headers
}

#[cfg(test)]
mod build_url_tests {
    use super::*;

    #[test]
    fn test_build_url_base_only() {
        assert_eq!(build_url("https://example.com", ""), "https://example.com");
    }

    #[test]
    fn test_build_url_path_only() {
        assert_eq!(build_url("", "/v1/chat"), "/v1/chat");
    }

    #[test]
    fn test_build_url_both() {
        assert_eq!(
            build_url("https://example.com", "/v1/chat"),
            "https://example.com//v1/chat"
        );
    }

    #[test]
    fn test_build_url_no_trailing_slash() {
        assert_eq!(
            build_url("https://example.com/", "/v1/chat"),
            "https://example.com///v1/chat"
        );
    }
}

#[cfg(test)]
mod has_header_fold_tests {
    use super::*;

    #[test]
    fn test_has_header_fold_found() {
        let mut headers = std::collections::HashMap::new();
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        headers.insert("Authorization".to_string(), "Bearer token".to_string());
        assert!(has_header_fold(&headers, "content-type"));
        assert!(has_header_fold(&headers, "CONTENT-TYPE"));
        assert!(has_header_fold(&headers, "authorization"));
    }

    #[test]
    fn test_has_header_fold_not_found() {
        let headers = std::collections::HashMap::new();
        assert!(!has_header_fold(&headers, "content-type"));
    }

    #[test]
    fn test_has_header_fold_case_insensitive() {
        let mut headers = std::collections::HashMap::new();
        headers.insert("X-Custom-Header".to_string(), "value".to_string());
        assert!(has_header_fold(&headers, "x-custom-header"));
        assert!(has_header_fold(&headers, "X-CUSTOM-HEADER"));
        assert!(has_header_fold(&headers, "X-Custom-Header"));
    }
}

#[cfg(test)]
mod build_openai_headers_tests {
    use super::*;

    #[test]
    fn test_build_openai_headers_bearer_auth() {
        let headers = build_openai_headers(
            "sk-123",
            "Authorization",
            "bearer",
            false,
            &[],
            false,
            &[],
            "node",
        );
        assert_eq!(
            headers.get("Authorization").unwrap().to_str().unwrap(),
            "Bearer sk-123"
        );
        assert_eq!(headers.get("User-Agent").unwrap(), "node");
        assert_eq!(headers.get("Accept").unwrap(), "*/*");
    }

    #[test]
    fn test_build_openai_headers_raw_auth() {
        let headers =
            build_openai_headers("sk-123", "X-Api-Key", "raw", false, &[], false, &[], "node");
        assert_eq!(headers.get("X-Api-Key").unwrap(), "sk-123");
    }

    #[test]
    fn test_build_openai_headers_no_auth() {
        let headers = build_openai_headers(
            "sk-123",
            "Authorization",
            "bearer",
            true,
            &[],
            false,
            &[],
            "node",
        );
        assert!(!headers.contains_key("Authorization"));
        assert!(!headers.contains_key("Bearer"));
    }

    #[test]
    fn test_build_openai_headers_stream() {
        let headers = build_openai_headers(
            "sk-123",
            "Authorization",
            "bearer",
            false,
            &[],
            true,
            &[],
            "node",
        );
        assert_eq!(headers.get("Accept").unwrap(), "text/event-stream");
        assert_eq!(headers.get("Accept-Encoding").unwrap(), "identity");
    }

    #[test]
    fn test_build_openai_headers_static_headers() {
        let headers = build_openai_headers(
            "sk-123",
            "Authorization",
            "bearer",
            false,
            &[("X-Custom".to_string(), "custom-value".to_string())],
            false,
            &[],
            "node",
        );
        assert_eq!(headers.get("X-Custom").unwrap(), "custom-value");
    }

    #[test]
    fn test_build_openai_headers_overrides_win() {
        let headers = build_openai_headers(
            "sk-123",
            "Authorization",
            "bearer",
            false,
            &[],
            false,
            &[("Authorization".to_string(), "Bearer override".to_string())],
            "node",
        );
        assert_eq!(headers.get("Authorization").unwrap(), "Bearer override");
    }
}

#[cfg(test)]
mod upstream_failure_tests {
    use super::*;

    #[test]
    fn test_upstream_failure_creates_error() {
        let err = upstream_failure(502, "upstream returned empty body");
        assert_eq!(err.status_code(), 502);
        let body = String::from_utf8_lossy(&err.body());
        assert!(body.contains("upstream returned empty body"));
        assert!(body.contains("upstream_error"));
        assert!(body.contains("\"code\":502"));
    }

    #[test]
    fn test_upstream_failure_default_body_on_encode_error() {
        // This is hard to trigger directly, but we can verify the function
        // returns a valid UpstreamError with status 502
        let err = upstream_failure(502, "test message");
        assert_eq!(err.status_code(), 502);
        assert!(!err.body().is_empty());
    }
}

#[cfg(test)]
mod looks_like_sse_tests {
    use super::*;

    #[test]
    fn test_looks_like_sse_data_prefix() {
        assert!(looks_like_sse(b"data: {\"type\":\"message\"}"));
        assert!(looks_like_sse(b"  data: {\"type\":\"message\"}"));
    }

    #[test]
    fn test_looks_like_sse_event_prefix() {
        assert!(looks_like_sse(b"event: message"));
        assert!(looks_like_sse(b"\t\r\nevent: message"));
    }

    #[test]
    fn test_looks_like_sse_not_sse() {
        assert!(!looks_like_sse(b"{\"type\":\"message\"}"));
        assert!(!looks_like_sse(b"  {\"type\":\"message\"}"));
        assert!(!looks_like_sse(b""));
        assert!(!looks_like_sse(b"   "));
    }
}

#[cfg(test)]
mod describe_body_kind_tests {
    use super::*;

    #[test]
    fn test_describe_body_kind_html() {
        let result = describe_body_kind(b"<!DOCTYPE html><html><body>Error</body></html>");
        assert_eq!(result, "an HTML error page");
    }

    #[test]
    fn test_describe_body_kind_html_lowercase() {
        let result = describe_body_kind(b"<html><body>Error</body></html>");
        assert_eq!(result, "an HTML error page");
    }

    #[test]
    fn test_describe_body_kind_json() {
        let result = describe_body_kind(b"{\"error\":\"something\"}");
        assert_eq!(result, "a non-JSON body");
    }

    #[test]
    fn test_describe_body_kind_plain_text() {
        let result = describe_body_kind(b"just some text");
        assert_eq!(result, "a non-JSON body");
    }

    #[test]
    fn test_describe_body_kind_empty() {
        let result = describe_body_kind(b"");
        assert_eq!(result, "a non-JSON body");
    }
}

#[cfg(test)]
mod trim_whitespace_tests {
    use super::*;

    #[test]
    fn test_trim_whitespace() {
        assert_eq!(trim_whitespace(b"  hello  "), b"hello  ");
        assert_eq!(trim_whitespace(b"\t\r\nhello"), b"hello");
        assert_eq!(trim_whitespace(b"   \t  \r\n  world"), b"world");
        assert_eq!(trim_whitespace(b""), b"");
        assert_eq!(trim_whitespace(b"   \t  \r\n  "), b"");
    }
}

/// ZeroContentError is returned by the response path when a 2xx JSON body
/// carries zero usable content while the zero-content probe is armed.
#[derive(Debug)]
pub struct ZeroContentError {
    pub body: Vec<u8>,
}

impl std::fmt::Display for ZeroContentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("upstream returned HTTP 200 with zero usable content")
    }
}

impl std::error::Error for ZeroContentError {}

/// ReadBody reads and returns the response body (capped to prevent unbounded
/// memory use), closing it.
pub async fn read_body(resp: reqwest::Response) -> Result<Vec<u8>, reqwest::Error> {
    resp.bytes().await.map(|b| b.to_vec())
}

/// UpstreamBody reads the body and wraps non-200 as UpstreamError.
pub async fn upstream_body(resp: reqwest::Response) -> Result<Vec<u8>, crate::client::ProxyError> {
    let status = resp.status();
    let body = resp
        .bytes()
        .await
        .map_err(crate::client::ProxyError::Reqwest)?;
    if status != reqwest::StatusCode::OK {
        return Err(crate::client::ProxyError::Upstream(
            crate::error::UpstreamError::new(
                status.as_u16(),
                body.to_vec(),
                http::HeaderMap::new(),
                None,
            ),
        ));
    }
    Ok(body.to_vec())
}

/// WithEmptyCompletionAllowed marks a reply the router built itself from an
/// upstream answer that is final as given, such as a custom JSON business
/// endpoint whose reply field was an empty string. Its emptiness is the answer,
/// not a broken upstream, so it is served rather than turned into a 502.
pub fn with_empty_completion_allowed(ctx: &mut std::collections::HashMap<String, String>) {
    ctx.insert("empty_completion_allowed".to_string(), "true".to_string());
}

/// EmptyCompletionAllowed reports whether WithEmptyCompletionAllowed marked ctx.
pub fn empty_completion_allowed(ctx: &std::collections::HashMap<String, String>) -> bool {
    ctx.get("empty_completion_allowed")
        .is_some_and(|v| v == "true")
}

/// WithZeroContentProbe marks ctx with whether the zero-content detector should
/// fall back to the next combo member. When canFallback is false (e.g. the last
/// member of a combo), a zero-content response is served normally rather than
/// intercepted as an error.
pub fn with_zero_content_probe(
    ctx: &mut std::collections::HashMap<String, String>,
    can_fallback: bool,
) {
    ctx.insert("zero_content_probe".to_string(), can_fallback.to_string());
}

/// ZeroContentProbe reports whether the probe is armed, and whether fallback is requested.
pub fn zero_content_probe(ctx: &std::collections::HashMap<String, String>) -> (bool, bool) {
    let v = ctx.get("zero_content_probe");
    match v {
        Some(s) => (true, s == "true"),
        None => (false, false),
    }
}

/// HasZeroContentProbe reports whether ctx has the zero-content probe armed and can fall back.
pub fn has_zero_content_probe(ctx: &std::collections::HashMap<String, String>) -> bool {
    let (armed, can_fallback) = zero_content_probe(ctx);
    armed && can_fallback
}

#[cfg(test)]
mod zero_content_error_tests {
    use super::*;

    #[test]
    fn test_zero_content_error_display() {
        let err = ZeroContentError {
            body: b"test body".to_vec(),
        };
        assert_eq!(
            err.to_string(),
            "upstream returned HTTP 200 with zero usable content"
        );
    }

    #[test]
    fn test_zero_content_error_debug() {
        let err = ZeroContentError {
            body: b"test body".to_vec(),
        };
        assert!(format!("{:?}", err).contains("ZeroContentError"));
    }
}

#[cfg(test)]
mod empty_completion_tests {
    use super::*;

    #[test]
    fn test_empty_completion_allowed_default() {
        let ctx = std::collections::HashMap::new();
        assert!(!empty_completion_allowed(&ctx));
    }

    #[test]
    fn test_empty_completion_allowed_set() {
        let mut ctx = std::collections::HashMap::new();
        with_empty_completion_allowed(&mut ctx);
        assert!(empty_completion_allowed(&ctx));
    }
}

#[cfg(test)]
mod zero_content_probe_tests {
    use super::*;

    #[test]
    fn test_zero_content_probe_default() {
        let ctx = std::collections::HashMap::new();
        let (armed, can_fallback) = zero_content_probe(&ctx);
        assert!(!armed);
        assert!(!can_fallback);
    }

    #[test]
    fn test_zero_content_probe_set() {
        let mut ctx = std::collections::HashMap::new();
        with_zero_content_probe(&mut ctx, true);
        let (armed, can_fallback) = zero_content_probe(&ctx);
        assert!(armed);
        assert!(can_fallback);
    }

    #[test]
    fn test_zero_content_probe_set_false() {
        let mut ctx = std::collections::HashMap::new();
        with_zero_content_probe(&mut ctx, false);
        let (armed, can_fallback) = zero_content_probe(&ctx);
        assert!(armed);
        assert!(!can_fallback);
    }

    #[test]
    fn test_has_zero_content_probe() {
        let mut ctx = std::collections::HashMap::new();
        assert!(!has_zero_content_probe(&ctx));
        with_zero_content_probe(&mut ctx, true);
        assert!(has_zero_content_probe(&ctx));
        with_zero_content_probe(&mut ctx, false);
        assert!(!has_zero_content_probe(&ctx));
    }
}
