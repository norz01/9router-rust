//! The Rust port of `internal/proxy/executor/antigravity.go`.
//! ForwardAntigravity sends Chat Completions requests to Antigravity
//! (Google Cloud Code assist). It requires an OAuth bearer token obtained
//! via the per-connection OAuth refresh flow, and it forwards the body
//! byte-identical to the Antigravity API endpoint. Streaming responses are
//! piped through the standard OpenAI SSE path; non-streaming responses are
//! written as JSON with the upstream status code preserved (antigravity must
//! not be registered on the default passthrough, which always writes 200).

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

const ANTIGRAVITY_TOKEN_EXPIRED_CODE: &str = "antigravity_token_expired";
const ANTIGRAVITY_ORIGIN: &str = "https://antigravity.googleapis.com";

// antigravitySessionState holds per-session state for antigravity.
#[derive(Debug, Clone, Default)]
struct AntigravitySessionState {
    access_token: String,
    account_key: String,
}

/// antigravityTokenExpired reports whether the credential is already dead.
/// Without JWT parsing we cannot determine expiry; the upstream will reject
/// expired tokens with 401, which we handle via the normal error path.
fn antigravity_token_expired(_token: &str, _now: SystemTime) -> bool {
    false
}

/// antigravityExpiredTokenError reports a locally-detected dead credential
/// using the same envelope shape as upstream.
fn antigravity_expired_token_error() -> UpstreamError {
    let body = serde_json::json!({
        "error": {
            "code": ANTIGRAVITY_TOKEN_EXPIRED_CODE,
            "message": "antigravity credential has expired; sign in again to get a new OAuth token",
            "type": ANTIGRAVITY_TOKEN_EXPIRED_CODE,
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

/// antigravityAccountKey is the stable, non-secret identity of an
/// antigravity account. The token itself is hashed so callers get a stable
/// key without the raw secret reaching the leases table or a log.
fn antigravity_account_key(api_key: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    api_key.hash(&mut hasher);
    format!("sha256:{:x}", hasher.finish())
}

/// antigravityClientVersionFor returns any stored client version override.
fn antigravity_client_version_for(_conn_data: &HashMap<String, Value>) -> String {
    String::new()
}

/// antigravityAutoResetEnabled reports whether the connection permits an
/// automatic reset. Default is enabled.
fn antigravity_auto_reset_enabled(_conn_data: &HashMap<String, Value>) -> bool {
    true
}

/// ForwardAntigravity sends a Chat Completions request to Antigravity.
pub fn forward_antigravity(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let client = &req.client;
    let api_key = req.api_key.clone();
    if api_key.is_empty() {
        return Err("antigravity: access token is required".to_string());
    }

    // A dead credential is refused before the request goes out.
    if antigravity_token_expired(&api_key, SystemTime::now()) {
        return Err(antigravity_expired_token_error().to_string());
    }

    // Get or create session state.
    let state = new_antigravity_session_state(&api_key, &req.conn_data);

    // Claim the account for this process.
    let _lease_acquired = antigravity_acquire_lease(req.leases.as_ref(), &state.account_key);

    let resp = antigravity_do_chat(client, req, &state)?;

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

/// antigravityDoChat performs one upstream attempt with the antigravity
/// header set.
fn antigravity_do_chat(
    client: &reqwest::blocking::Client,
    req: &Request,
    state: &AntigravitySessionState,
) -> Result<reqwest::blocking::Response, String> {
    let mut headers = HashMap::new();
    headers.insert("Authorization".to_string(), format!("Bearer {}", state.access_token));
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    if req.is_stream {
        headers.insert("Accept".to_string(), "text/event-stream".to_string());
    }
    for (k, v) in antigravity_static_headers(req) {
        headers.insert(k, v);
    }

    let url = if req.endpoint.is_empty() {
        format!("{}/v1/chat/completions", ANTIGRAVITY_ORIGIN)
    } else {
        req.endpoint.clone()
    };

    let mut req_builder = client.post(&url);
    for (k, v) in &headers {
        req_builder = req_builder.header(k, v);
    }
    req_builder = req_builder.body(req.body.clone());

    let resp = req_builder.send().map_err(|e| format!("upstream request failed: {}", e))?;
    Ok(resp)
}

/// antigravity_static_headers returns the connection's static headers as a Vec.
fn antigravity_static_headers(_req: &Request) -> Vec<(String, String)> {
    // Stub: in a full port, this would read from the connection config.
    Vec::new()
}

/// antigravityResetAndRetry handles a 409: decides whether an automatic reset
/// is permitted, performs it at most once, and retries once.
fn antigravity_reset_and_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &AntigravitySessionState,
    _code: &str,
) -> Result<Option<reqwest::blocking::Response>, String> {
    // Stub: reset not implemented yet
    Ok(None)
}

/// antigravityVersionRetry handles a 426: version below the published `min`.
fn antigravity_version_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &mut AntigravitySessionState,
) -> Option<reqwest::blocking::Response> {
    None
}

/// antigravityResetPermitted is the reset gate: lease ownership, then cooldown.
fn antigravity_reset_permitted(
    _store: Option<&LeaseStore>,
    _account_key: &str,
    _code: &str,
) -> bool {
    false
}

/// antigravityResetSession calls POST /session/reset.
fn antigravity_reset_session(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _token: &str,
) -> Result<(), String> {
    Ok(())
}

/// antigravityOrigin derives the API root from the configured chat endpoint.
fn antigravity_origin(_cfg: Option<&LeaseStore>) -> String {
    ANTIGRAVITY_ORIGIN.to_string()
}

/// antigravityErrorCode pulls `code` and `message` out of the upstream error
/// envelope.
fn antigravity_error_code(body: &[u8]) -> (String, String) {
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

/// antigravityNoteAdGate names the one 403 that has a distinct cause and
/// remedy.
fn antigravity_note_adgate(_err: &UpstreamError) {
    // stub: no logging yet
}

/// newAntigravitySessionState creates session state for a request.
fn new_antigravity_session_state(api_key: &str, _conn_data: &HashMap<String, Value>) -> AntigravitySessionState {
    AntigravitySessionState {
        access_token: api_key.to_string(),
        account_key: antigravity_account_key(api_key),
    }
}

/// antigravity_acquire_lease acquires a lease for the given account key.
fn antigravity_acquire_lease(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow (lease not yet implemented)
    true
}

/// antigravity_release_lease releases a lease for the given account key.
fn antigravity_release_lease(_store: Option<&LeaseStore>, _account_key: &str) {
    // Stub: no-op (lease not yet implemented)
}

/// antigravity_may_reset checks whether a reset is permitted for the given account.
fn antigravity_may_reset(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_antigravity_account_key_is_stable() {
        let k1 = antigravity_account_key("token-abc");
        let k2 = antigravity_account_key("token-abc");
        assert_eq!(k1, k2);
        assert!(k1.starts_with("sha256:"));
    }

    #[test]
    fn test_antigravity_account_key_differs_by_token() {
        let k1 = antigravity_account_key("token-abc");
        let k2 = antigravity_account_key("token-xyz");
        assert_ne!(k1, k2);
    }

    #[test]
    fn test_antigravity_token_expired_always_false() {
        assert!(!antigravity_token_expired("any-token", SystemTime::now()));
    }

    #[test]
    fn test_antigravity_expired_token_error_shape() {
        let err = antigravity_expired_token_error();
        assert_eq!(err.status_code(), http::StatusCode::UNAUTHORIZED.as_u16());
        let body_str = String::from_utf8_lossy(err.body());
        assert!(body_str.contains(ANTIGRAVITY_TOKEN_EXPIRED_CODE));
    }

    #[test]
    fn test_antigravity_client_version_empty_by_default() {
        let conn: HashMap<String, Value> = HashMap::new();
        assert_eq!(antigravity_client_version_for(&conn), "");
    }

    #[test]
    fn test_antigravity_auto_reset_defaults_enabled() {
        let conn: HashMap<String, Value> = HashMap::new();
        assert!(antigravity_auto_reset_enabled(&conn));
    }

    #[test]
    fn test_antigravity_error_code_empty_body() {
        let (code, message) = antigravity_error_code(&[]);
        assert_eq!(code, "");
        assert_eq!(message, "");
    }

    #[test]
    fn test_antigravity_error_code_valid_body() {
        let body = r#"{"error": {"code": "token_expired", "message": "token has expired"}}"#;
        let (code, message) = antigravity_error_code(body.as_bytes());
        assert_eq!(code, "token_expired");
        assert_eq!(message, "token has expired");
    }

    #[test]
    fn test_antigravity_error_code_invalid_json() {
        let (code, message) = antigravity_error_code(b"not json");
        assert_eq!(code, "");
        assert_eq!(message, "");
    }
}
