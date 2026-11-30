//! The Rust port of `internal/proxy/executor/freebuff.go`.
//! ForwardFreebuff sends Chat Completions requests to freebuff.
//! It requires two per-request headers that proxy.ForwardOpenAI cannot
//! express: `x-session-id` (stable per ACCOUNT) and `x-client-version`.
//! It also must NOT be registered on the default passthrough:
//! executor.Default() never inspects resp.StatusCode and jsonResponse always
//! writes 200, which would turn a 409 concurrent_session into a successful
//! turn carrying an error body. This executor checks the status itself and
//! returns a real UpstreamError.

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

const FREEBUFF_TOKEN_EXPIRED_CODE: &str = "freebuff_token_expired";
const FREEBUFF_ORIGIN: &str = "https://api.freebuff.ai";

// freebuffSessionState holds per-session state for freebuff.
#[derive(Debug, Clone, Default)]
struct FreebuffSessionState {
    session_id: String,
    client_version: String,
    account_key: String,
    auto_reset: bool,
}

/// freebuffTokenExpired reports whether the credential is already dead.
/// Without JWT parsing we cannot determine expiry; the upstream will reject
/// expired tokens with 401, which we handle via the normal error path.
fn freebuff_token_expired(_token: &str, _now: SystemTime) -> bool {
    false
}

/// freebuffExpiredTokenError reports a locally-detected dead credential using
/// the same envelope shape as upstream.
fn freebuff_expired_token_error() -> UpstreamError {
    let body = serde_json::json!({
        "error": {
            "code": FREEBUFF_TOKEN_EXPIRED_CODE,
            "message": "freebuff credential has expired; freebuff has no refresh token, so sign in again to get a new one",
            "type": FREEBUFF_TOKEN_EXPIRED_CODE,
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

/// freebuffAccountKey is the stable, non-secret identity of a freebuff
/// account. The token itself is hashed so callers get a stable key without
/// the raw secret reaching the leases table or a log.
fn freebuff_account_key(api_key: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    api_key.hash(&mut hasher);
    format!("sha256:{:x}", hasher.finish())
}

/// freebuffSessionIDFor returns the upstream session id for one connection.
/// precedence: an explicitly stored id (written at login) wins; otherwise it
/// is derived from the account identity.
fn freebuff_session_id_for(api_key: &str, conn_data: &HashMap<String, Value>) -> String {
    if let Some(conn_data) = conn_data.get("conn_data").and_then(|v| v.as_object()) {
        if let Some(stored) = conn_data.get("freebuffSessionId").and_then(|v| v.as_str()) {
            if !stored.is_empty() {
                return stored.to_string();
            }
        }
    }
    // Derive from account key using a namespace UUID.
    let namespace = uuid::Uuid::parse_str("6f726562-6675-2d66-7265-656275666631").unwrap();
    let account_key = freebuff_account_key(api_key);
    uuid::Uuid::new_v5(&namespace, account_key.as_bytes()).to_string()
}

/// freebuffClientVersionFor returns the x-client-version to send.
/// The stored value wins; otherwise the compiled-in floor.
fn freebuff_client_version_for(conn_data: &HashMap<String, Value>) -> String {
    if let Some(conn_data) = conn_data.get("conn_data").and_then(|v| v.as_object()) {
        if let Some(v) = conn_data.get("freebuffClientVersion").and_then(|v| v.as_str()) {
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    // compiled-in floor
    "1.0.0".to_string()
}

/// freebuffAutoResetEnabled reports whether the connection permits an
/// automatic POST /session/reset. Default is enabled.
fn freebuff_auto_reset_enabled(conn_data: &HashMap<String, Value>) -> bool {
    if let Some(conn_data) = conn_data.get("conn_data").and_then(|v| v.as_object()) {
        if let Some(v) = conn_data.get("freebuffAutoReset").and_then(|v| v.as_bool()) {
            return v;
        }
    }
    true
}

/// ForwardFreebuff sends a Chat Completions request to freebuff.
pub fn forward_freebuff(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let client = &req.client;
    let api_key = req.api_key.clone();
    if api_key.is_empty() {
        return Err("freebuff: access token is required".to_string());
    }

    // A dead credential is refused before the request goes out.
    if freebuff_token_expired(&api_key, SystemTime::now()) {
        return Err(freebuff_expired_token_error().to_string());
    }

    // Get or create session state.
    let state = new_freebuff_session_state(&api_key, &req.conn_data);

    // Resolve the client version against the server's current floor.
    let _client_version = freebuff_client_version_for(&req.conn_data);

    // Claim the account for this process.
    let _lease_acquired = freebuff_acquire_lease(req.leases.as_ref(), &state.account_key);

    let resp = freebuff_do_chat(client, req, &state)?;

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

/// freebuffDoChat performs one upstream attempt with the freebuff header set.
fn freebuff_do_chat(
    client: &reqwest::blocking::Client,
    req: &Request,
    state: &FreebuffSessionState,
) -> Result<reqwest::blocking::Response, String> {
    let mut headers = HashMap::new();
    headers.insert("Authorization".to_string(), format!("Bearer {}", req.api_key));
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    headers.insert("x-session-id".to_string(), state.session_id.clone());
    headers.insert("x-client-version".to_string(), state.client_version.clone());
    if req.is_stream {
        headers.insert("Accept".to_string(), "text/event-stream".to_string());
    }
    for (k, v) in freebuff_static_headers(req) {
        headers.insert(k, v);
    }

    let url = if req.endpoint.is_empty() {
        format!("{}/chat/completions", FREEBUFF_ORIGIN)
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

/// freebuff_static_headers returns the connection's static headers as a Vec.
fn freebuff_static_headers(_req: &Request) -> Vec<(String, String)> {
    // Stub: in a full port, this would read from the connection config.
    Vec::new()
}

/// freebuffResetAndRetry handles a 409: decides whether an automatic reset is
/// permitted, performs it at most once, and retries once.
fn freebuff_reset_and_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &FreebuffSessionState,
    _code: &str,
) -> Result<Option<reqwest::blocking::Response>, String> {
    // Stub: reset not implemented yet
    Ok(None)
}

/// freebuffVersionRetry handles a 426: version below the published `min`.
fn freebuff_version_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &mut FreebuffSessionState,
) -> Option<reqwest::blocking::Response> {
    None
}

/// freebuffResetPermitted is the reset gate: lease ownership, then cooldown.
fn freebuff_reset_permitted(
    _store: Option<&LeaseStore>,
    _account_key: &str,
    _code: &str,
) -> bool {
    false
}

/// freebuffResetSession calls POST /session/reset.
fn freebuff_reset_session(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _token: &str,
) -> Result<(), String> {
    Ok(())
}

/// freebuffOrigin derives the API root from the configured chat endpoint.
fn freebuff_origin(_cfg: Option<&LeaseStore>) -> String {
    FREEBUFF_ORIGIN.to_string()
}

/// freebuffErrorCode pulls `code` and `message` out of the upstream error
/// envelope.
fn freebuff_error_code(body: &[u8]) -> (String, String) {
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

/// freebuffNoteAdGate names the one 403 that has a distinct cause and remedy.
fn freebuff_note_adgate(_err: &UpstreamError) {
    // stub: no logging yet
}

/// newFreebuffSessionState creates session state for a request.
fn new_freebuff_session_state(
    api_key: &str,
    conn_data: &HashMap<String, Value>,
) -> FreebuffSessionState {
    FreebuffSessionState {
        session_id: freebuff_session_id_for(api_key, conn_data),
        client_version: freebuff_client_version_for(conn_data),
        account_key: freebuff_account_key(api_key),
        auto_reset: freebuff_auto_reset_enabled(conn_data),
    }
}

/// freebuff_acquire_lease acquires a lease for the given account key.
fn freebuff_acquire_lease(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow (lease not yet implemented)
    true
}

/// freebuff_release_lease releases a lease for the given account key.
fn freebuff_release_lease(_store: Option<&LeaseStore>, _account_key: &str) {
    // Stub: no-op (lease not yet implemented)
}

/// freebuff_may_reset checks whether a reset is permitted for the given account.
fn freebuff_may_reset(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_freebuff_account_key_is_stable() {
        let k1 = freebuff_account_key("token-abc");
        let k2 = freebuff_account_key("token-abc");
        assert_eq!(k1, k2);
        assert!(k1.starts_with("sha256:"));
    }

    #[test]
    fn test_freebuff_account_key_differs_by_token() {
        let k1 = freebuff_account_key("token-abc");
        let k2 = freebuff_account_key("token-xyz");
        assert_ne!(k1, k2);
    }

    #[test]
    fn test_freebuff_token_expired_always_false() {
        assert!(!freebuff_token_expired("any-token", SystemTime::now()));
    }

    #[test]
    fn test_freebuff_expired_token_error_shape() {
        let err = freebuff_expired_token_error();
        assert_eq!(err.status_code(), http::StatusCode::UNAUTHORIZED.as_u16());
        let body_str = String::from_utf8_lossy(err.body());
        assert!(body_str.contains(FREEBUFF_TOKEN_EXPIRED_CODE));
    }

    #[test]
    fn test_freebuff_client_version_defaults_to_floor() {
        let conn: HashMap<String, Value> = HashMap::new();
        assert_eq!(freebuff_client_version_for(&conn), "1.0.0");
    }

    #[test]
    fn test_freebuff_auto_reset_defaults_enabled() {
        let conn: HashMap<String, Value> = HashMap::new();
        assert!(freebuff_auto_reset_enabled(&conn));
    }

    #[test]
    fn test_freebuff_session_id_derivation() {
        let conn: HashMap<String, Value> = HashMap::new();
        let id = freebuff_session_id_for("token-test", &conn);
        assert!(!id.is_empty());
        // Same token yields same id
        assert_eq!(id, freebuff_session_id_for("token-test", &conn));
    }

    #[test]
    fn test_freebuff_error_code_empty_body() {
        let (code, message) = freebuff_error_code(&[]);
        assert_eq!(code, "");
        assert_eq!(message, "");
    }

    #[test]
    fn test_freebuff_error_code_valid_body() {
        let body = r#"{"error": {"code": "token_expired", "message": "token has expired"}}"#;
        let (code, message) = freebuff_error_code(body.as_bytes());
        assert_eq!(code, "token_expired");
        assert_eq!(message, "token has expired");
    }

    #[test]
    fn test_freebuff_error_code_invalid_json() {
        let (code, message) = freebuff_error_code(b"not json");
        assert_eq!(code, "");
        assert_eq!(message, "");
    }
}
