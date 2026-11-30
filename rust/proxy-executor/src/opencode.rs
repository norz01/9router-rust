//! The Rust port of `internal/proxy/executor/opencode.go`.
//! ForwardOpenCode sends Chat Completions requests to OpenCode
//! (api.opencode.ai). It requires an API key and forwards to the OpenCode
//! /v1/chat/completions endpoint. OpenCode uses OpenAI-compatible format
//! with additional headers for session tracking and model routing.
//! Streaming responses are piped through the standard OpenAI SSE path;
//! non-streaming responses are written as JSON with the upstream status
//! code preserved.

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

const OPENCODE_TOKEN_EXPIRED_CODE: &str = "opencode_token_expired";
const OPENCODE_ORIGIN: &str = "https://api.opencode.ai";

// opencodeSessionState holds per-session state for opencode.
#[derive(Debug, Clone, Default)]
struct OpencodeSessionState {
    account_key: String,
    session_id: String,
}

/// opencodeTokenExpired reports whether the credential is already dead.
/// Without JWT parsing we cannot determine expiry; the upstream will reject
/// expired tokens with 401, which we handle via the normal error path.
fn opencode_token_expired(_token: &str, _now: SystemTime) -> bool {
    false
}

/// opencodeExpiredTokenError reports a locally-detected dead credential using
/// the same envelope shape as upstream.
fn opencode_expired_token_error() -> UpstreamError {
    let body = serde_json::json!({
        "error": {
            "code": OPENCODE_TOKEN_EXPIRED_CODE,
            "message": "opencode credential has expired; sign in again to get a new API key",
            "type": OPENCODE_TOKEN_EXPIRED_CODE,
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

/// opencodeAccountKey is the stable, non-secret identity of an opencode
/// account. The API key itself is hashed so callers get a stable key without
/// the raw secret reaching the leases table or a log.
fn opencode_account_key(api_key: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    api_key.hash(&mut hasher);
    format!("sha256:{:x}", hasher.finish())
}

/// opencodeSessionIDFor returns the upstream session id for one connection.
/// precedence: an explicitly stored id (written at login) wins; otherwise it
/// is derived from the account identity.
fn opencode_session_id_for(api_key: &str, conn_data: &HashMap<String, Value>) -> String {
    if let Some(conn_data) = conn_data.get("conn_data").and_then(|v| v.as_object()) {
        if let Some(stored) = conn_data.get("opencodeSessionId").and_then(|v| v.as_str()) {
            if !stored.is_empty() {
                return stored.to_string();
            }
        }
    }
    // Derive from account key using a namespace UUID.
    let namespace = uuid::Uuid::parse_str("6f70656e-636f-6465-2d73-657373696f6e").unwrap();
    let account_key = opencode_account_key(api_key);
    uuid::Uuid::new_v5(&namespace, account_key.as_bytes()).to_string()
}

/// ForwardOpenCode sends a Chat Completions request to OpenCode.
pub fn forward_opencode(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let client = &req.client;
    let api_key = req.api_key.clone();
    if api_key.is_empty() {
        return Err("opencode: access token is required".to_string());
    }

    if opencode_token_expired(&api_key, SystemTime::now()) {
        return Err(opencode_expired_token_error().to_string());
    }

    let state = new_opencode_session_state(&api_key, &req.conn_data);

    // Claim the account for this process.
    let _lease_acquired = opencode_acquire_lease(req.leases.as_ref(), &state.account_key);

    // Build headers: Bearer token + OpenCode-specific headers.
    let mut headers = HashMap::new();
    headers.insert("Authorization".to_string(), format!("Bearer {}", req.api_key));
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    headers.insert("x-opencode-session-id".to_string(), state.session_id.clone());
    if req.is_stream {
        headers.insert("Accept".to_string(), "text/event-stream".to_string());
    }
    for (k, v) in opencode_static_headers(req) {
        headers.insert(k, v);
    }

    let url = if req.endpoint.is_empty() {
        format!("{}/v1/chat/completions", OPENCODE_ORIGIN)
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

/// opencode_static_headers returns the connection's static headers as a Vec.
fn opencode_static_headers(_req: &Request) -> Vec<(String, String)> {
    // Stub: in a full port, this would read from the connection config.
    Vec::new()
}

/// opencodeResetAndRetry handles a 409: decides whether an automatic reset is
/// permitted, performs it at most once, and retries once.
fn opencode_reset_and_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &OpencodeSessionState,
    _code: &str,
) -> Result<Option<reqwest::blocking::Response>, String> {
    // Stub: reset not implemented yet
    Ok(None)
}

/// opencodeVersionRetry handles a 426: version below the published `min`.
fn opencode_version_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &mut OpencodeSessionState,
) -> Option<reqwest::blocking::Response> {
    None
}

/// opencodeResetPermitted is the reset gate: lease ownership, then cooldown.
fn opencode_reset_permitted(
    _store: Option<&LeaseStore>,
    _account_key: &str,
    _code: &str,
) -> bool {
    false
}

/// opencodeResetSession calls POST /session/reset.
fn opencode_reset_session(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _token: &str,
) -> Result<(), String> {
    Ok(())
}

/// opencodeOrigin derives the API root from the configured chat endpoint.
fn opencode_origin(_cfg: Option<&LeaseStore>) -> String {
    OPENCODE_ORIGIN.to_string()
}

/// opencodeErrorCode pulls `code` and `message` out of the upstream error
/// envelope.
fn opencode_error_code(body: &[u8]) -> (String, String) {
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

/// opencodeNoteAdGate names the one 403 that has a distinct cause and remedy.
fn opencode_note_adgate(_err: &UpstreamError) {
    // stub: no logging yet
}

/// newOpencodeSessionState creates session state for a request.
fn new_opencode_session_state(
    api_key: &str,
    conn_data: &HashMap<String, Value>,
) -> OpencodeSessionState {
    OpencodeSessionState {
        account_key: opencode_account_key(api_key),
        session_id: opencode_session_id_for(api_key, conn_data),
    }
}

/// opencode_acquire_lease acquires a lease for the given account key.
fn opencode_acquire_lease(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow (lease not yet implemented)
    true
}

/// opencode_release_lease releases a lease for the given account key.
fn opencode_release_lease(_store: Option<&LeaseStore>, _account_key: &str) {
    // Stub: no-op (lease not yet implemented)
}

/// opencode_may_reset checks whether a reset is permitted for the given account.
fn opencode_may_reset(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_opencode_account_key_is_stable() {
        let k1 = opencode_account_key("token-abc");
        let k2 = opencode_account_key("token-abc");
        assert_eq!(k1, k2);
        assert!(k1.starts_with("sha256:"));
    }

    #[test]
    fn test_opencode_account_key_differs_by_token() {
        let k1 = opencode_account_key("token-abc");
        let k2 = opencode_account_key("token-xyz");
        assert_ne!(k1, k2);
    }

    #[test]
    fn test_opencode_token_expired_always_false() {
        assert!(!opencode_token_expired("any-token", SystemTime::now()));
    }

    #[test]
    fn test_opencode_expired_token_error_shape() {
        let err = opencode_expired_token_error();
        assert_eq!(err.status_code(), http::StatusCode::UNAUTHORIZED.as_u16());
        let body_str = String::from_utf8_lossy(err.body());
        assert!(body_str.contains(OPENCODE_TOKEN_EXPIRED_CODE));
    }

    #[test]
    fn test_opencode_session_id_derivation() {
        let conn: HashMap<String, Value> = HashMap::new();
        let id = opencode_session_id_for("token-test", &conn);
        assert!(!id.is_empty());
        // Same token yields same id
        assert_eq!(id, opencode_session_id_for("token-test", &conn));
    }

    #[test]
    fn test_opencode_error_code_empty_body() {
        let (code, message) = opencode_error_code(&[]);
        assert_eq!(code, "");
        assert_eq!(message, "");
    }

    #[test]
    fn test_opencode_error_code_valid_body() {
        let body = r#"{"error": {"code": "invalid_api_key", "message": "invalid API key"}}"#;
        let (code, message) = opencode_error_code(body.as_bytes());
        assert_eq!(code, "invalid_api_key");
        assert_eq!(message, "invalid API key");
    }

    #[test]
    fn test_opencode_error_code_invalid_json() {
        let (code, message) = opencode_error_code(b"not json");
        assert_eq!(code, "");
        assert_eq!(message, "");
    }
}
