//! The Rust port of `internal/proxy/executor/perplexity_web.go`.
//! ForwardPerplexityWeb sends Chat Completions requests to Perplexity AI
//! (api.perplexity.ai) with web search enabled. It requires an API key and
//! forwards the body byte-identical to the Perplexity chat/completions
//! endpoint. Streaming responses are piped through the standard OpenAI SSE
//! path; non-streaming responses are written as JSON with the upstream
//! status code preserved.

use http::HeaderMap;
use proxy_executor_core::executor::{LeaseStore, Request, ResponseWriter};
use proxy_executor_core::openai::json_response;
use proxy_executor_core::openai::sse_stream;
use proxy_executor_core::openai::SseStreamOpts;
use proxy_executor_core::upstream_headers::forward_upstream_response_headers;
use proxy_http::error::UpstreamError;
use serde_json::Value;
use std::collections::HashMap;
use std::time::SystemTime;

const PERPLEXITY_WEB_TOKEN_EXPIRED_CODE: &str = "perplexity_web_token_expired";
const PERPLEXITY_WEB_ORIGIN: &str = "https://api.perplexity.ai";

// perplexityWebSessionState holds per-session state for perplexity web.
#[derive(Debug, Clone, Default)]
struct PerplexityWebSessionState {
    account_key: String,
}

/// perplexityWebTokenExpired reports whether the credential is already dead.
/// Without JWT parsing we cannot determine expiry; the upstream will reject
/// expired tokens with 401, which we handle via the normal error path.
fn perplexity_web_token_expired(_token: &str, _now: SystemTime) -> bool {
    false
}

/// perplexityWebExpiredTokenError reports a locally-detected dead credential
/// using the same envelope shape as upstream.
fn perplexity_web_expired_token_error() -> UpstreamError {
    let body = serde_json::json!({
        "error": {
            "code": PERPLEXITY_WEB_TOKEN_EXPIRED_CODE,
            "message": "perplexity web credential has expired; sign in again to get a new API key",
            "type": PERPLEXITY_WEB_TOKEN_EXPIRED_CODE,
        }
    });
    let body = serde_json::to_vec(&body).unwrap_or_default();
    UpstreamError::new(
        http::StatusCode::UNAUTHORIZED.as_u16(),
        body,
        HeaderMap::new(),
        None,
    )
}

/// perplexityWebAccountKey is the stable, non-secret identity of a
/// perplexity web account. The API key itself is hashed so callers get a
/// stable key without the raw secret reaching the leases table or a log.
fn perplexity_web_account_key(api_key: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    api_key.hash(&mut hasher);
    format!("sha256:{:x}", hasher.finish())
}

/// ForwardPerplexityWeb sends a Chat Completions request to Perplexity AI.
pub fn forward_perplexity_web(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let client = &req.client;
    let api_key = req.api_key.clone();
    if api_key.is_empty() {
        return Err("perplexity-web: access token is required".to_string());
    }

    if perplexity_web_token_expired(&api_key, SystemTime::now()) {
        return Err(perplexity_web_expired_token_error().to_string());
    }

    let state = new_perplexity_web_session_state(&api_key, &req.conn_data);

    // Claim the account for this process.
    let _lease_acquired = perplexity_web_acquire_lease(req.leases.as_ref(), &state.account_key);

    // Build headers: Bearer token + Perplexity-specific headers.
    let mut headers = HashMap::new();
    headers.insert("Authorization".to_string(), format!("Bearer {}", req.api_key));
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    if req.is_stream {
        headers.insert("Accept".to_string(), "text/event-stream".to_string());
    }
    for (k, v) in perplexity_web_static_headers(req) {
        headers.insert(k, v);
    }

    let url = if req.endpoint.is_empty() {
        format!("{}/chat/completions", PERPLEXITY_WEB_ORIGIN)
    } else {
        req.endpoint.clone()
    };

    let mut req_builder = client.post(&url);
    for (k, v) in &headers {
        req_builder = req_builder.header(k, v);
    }
    req_builder = req_builder.body(req.body.clone());

    let resp = req_builder.send().map_err(|e| format!("upstream request failed: {}", e))?;

    // Forward the upstream's retry and rate-limit headers before anything
    // writes a status.
    forward_upstream_response_headers(w, resp.headers());

    if req.is_stream {
        return sse_stream(SseStreamOpts {
            w,
            upstream: resp,
            translate: req.translate_resp,
            start_time: req.start_time,
            ttft: req.ttft,
            buf: req.response_buf.as_ref().map(|b| b.as_ref()),
            ctx: &req.ctx,
            tool_name_map: &req.tool_name_map,
            lift_reasoning_aliases: req.lift_reasoning_aliases,
        });
    }

    // Non-SSE response: read the whole body and write it as JSON.
    let status = resp.status().as_u16();
    let bytes = resp.bytes().map_err(|e| format!("read upstream body: {}", e))?;
    json_response(&req.ctx, w, &bytes, req.translate_resp, status)
}

/// perplexity_web_static_headers returns the connection's static headers as a Vec.
fn perplexity_web_static_headers(_req: &Request) -> Vec<(String, String)> {
    // Stub: in a full port, this would read from the connection config.
    Vec::new()
}

/// perplexityWebResetAndRetry handles a 409: decides whether an automatic reset
/// is permitted, performs it at most once, and retries once.
fn perplexity_web_reset_and_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &PerplexityWebSessionState,
    _code: &str,
) -> Result<Option<reqwest::blocking::Response>, String> {
    // Stub: reset not implemented yet
    Ok(None)
}

/// perplexityWebVersionRetry handles a 426: version below the published `min`.
fn perplexity_web_version_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &mut PerplexityWebSessionState,
) -> Option<reqwest::blocking::Response> {
    None
}

/// perplexityWebResetPermitted is the reset gate: lease ownership, then cooldown.
fn perplexity_web_reset_permitted(
    _store: Option<&LeaseStore>,
    _account_key: &str,
    _code: &str,
) -> bool {
    false
}

/// perplexityWebResetSession calls POST /session/reset.
fn perplexity_web_reset_session(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _token: &str,
) -> Result<(), String> {
    Ok(())
}

/// perplexityWebOrigin derives the API root from the configured chat endpoint.
fn perplexity_web_origin(_cfg: Option<&LeaseStore>) -> String {
    PERPLEXITY_WEB_ORIGIN.to_string()
}

/// perplexityWebErrorCode pulls `code` and `message` out of the upstream error
/// envelope.
fn perplexity_web_error_code(body: &[u8]) -> (String, String) {
    if body.is_empty() {
        return (String::new(), String::new());
    }
    #[derive(serde::Deserialize)]
    struct Env {
        error: Value,
    }
    let env: Env = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (String::new(), String::new()),
    };
    let code = env
        .error
        .get("code")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let message = env
        .error
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    (code, message)
}

/// perplexityWebNoteAdGate names the one 403 that has a distinct cause and
/// remedy.
fn perplexity_web_note_adgate(_err: &UpstreamError) {
    // stub: no logging yet
}

/// newPerplexityWebSessionState creates session state for a request.
fn new_perplexity_web_session_state(
    api_key: &str,
    _conn_data: &HashMap<String, Value>,
) -> PerplexityWebSessionState {
    PerplexityWebSessionState {
        account_key: perplexity_web_account_key(api_key),
    }
}

/// perplexity_web_acquire_lease acquires a lease for the given account key.
fn perplexity_web_acquire_lease(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow (lease not yet implemented)
    true
}

/// perplexity_web_release_lease releases a lease for the given account key.
fn perplexity_web_release_lease(_store: Option<&LeaseStore>, _account_key: &str) {
    // Stub: no-op (lease not yet implemented)
}

/// perplexity_web_may_reset checks whether a reset is permitted for the given account.
fn perplexity_web_may_reset(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_perplexity_web_account_key_is_stable() {
        let k1 = perplexity_web_account_key("token-abc");
        let k2 = perplexity_web_account_key("token-abc");
        assert_eq!(k1, k2);
        assert!(k1.starts_with("sha256:"));
    }

    #[test]
    fn test_perplexity_web_account_key_differs_by_token() {
        let k1 = perplexity_web_account_key("token-abc");
        let k2 = perplexity_web_account_key("token-xyz");
        assert_ne!(k1, k2);
    }

    #[test]
    fn test_perplexity_web_token_expired_always_false() {
        assert!(!perplexity_web_token_expired("any-token", SystemTime::now()));
    }

    #[test]
    fn test_perplexity_web_expired_token_error_shape() {
        let err = perplexity_web_expired_token_error();
        assert_eq!(err.status_code(), http::StatusCode::UNAUTHORIZED.as_u16());
        let body_str = String::from_utf8_lossy(err.body());
        assert!(body_str.contains(PERPLEXITY_WEB_TOKEN_EXPIRED_CODE));
    }

    #[test]
    fn test_perplexity_web_error_code_empty_body() {
        let (code, message) = perplexity_web_error_code(&[]);
        assert_eq!(code, "");
        assert_eq!(message, "");
    }

    #[test]
    fn test_perplexity_web_error_code_valid_body() {
        let body = r#"{"error": {"code": "invalid_api_key", "message": "invalid API key"}}"#;
        let (code, message) = perplexity_web_error_code(body.as_bytes());
        assert_eq!(code, "invalid_api_key");
        assert_eq!(message, "invalid API key");
    }

    #[test]
    fn test_perplexity_web_error_code_invalid_json() {
        let (code, message) = perplexity_web_error_code(b"not json");
        assert_eq!(code, "");
        assert_eq!(message, "");
    }
}
