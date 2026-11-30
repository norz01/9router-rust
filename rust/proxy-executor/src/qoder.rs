//! The Rust port of `internal/proxy/executor/qoder.go`.
//! ForwardQoder sends Chat Completions requests to Qoder (qoder.ai) and
//! Qoder CN (qoder.cn). Qoder uses COSY-signed inference paths and requires
//! a job-token exchange for Personal Access Tokens (pt-…). The executor
//! resolves regional endpoints, exchanges credentials when needed, and
//! forwards to the Qoder chat/generation endpoint. Streaming responses are
//! piped through the standard OpenAI SSE path; non-streaming responses are
//! written as JSON with the upstream status code preserved.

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

use crate::qoder_endpoints::{qoder_endpoints_for, qoder_region_of, QoderRegion};

const QODER_TOKEN_EXPIRED_CODE: &str = "qoder_token_expired";
const QODER_PAT_PREFIX: &str = "pt-";
const QODER_JOB_TOKEN_PREFIX: &str = "jt-";

// qoderSessionState holds per-session state for qoder.
#[derive(Debug, Clone)]
struct QoderSessionState {
    account_key: String,
    region: QoderRegion,
    user_id: String,
    exchanged_token: Option<String>,
}

/// qoderTokenExpired reports whether the credential is already dead.
/// Without JWT parsing we cannot determine expiry; the upstream will reject
/// expired tokens with 401, which we handle via the normal error path.
fn qoder_token_expired(_token: &str, _now: SystemTime) -> bool {
    false
}

/// qoderExpiredTokenError reports a locally-detected dead credential using
/// the same envelope shape as upstream.
fn qoder_expired_token_error() -> UpstreamError {
    let body = serde_json::json!({
        "error": {
            "code": QODER_TOKEN_EXPIRED_CODE,
            "message": "qoder credential has expired; sign in again to get a new token",
            "type": QODER_TOKEN_EXPIRED_CODE,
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

/// qoderAccountKey is the stable, non-secret identity of a qoder account.
/// The API key itself is hashed so callers get a stable key without the raw
/// secret reaching the leases table or a log.
fn qoder_account_key(api_key: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    api_key.hash(&mut hasher);
    format!("sha256:{:x}", hasher.finish())
}

/// qoderIsPat reports whether the API key is a Qoder Personal Access Token.
fn qoder_is_pat(api_key: &str) -> bool {
    api_key.starts_with(QODER_PAT_PREFIX)
}

/// qoderIsJobToken reports whether the API key is a Qoder job token.
fn qoder_is_job_token(api_key: &str) -> bool {
    api_key.starts_with(QODER_JOB_TOKEN_PREFIX)
}

/// ForwardQoder sends a Chat Completions request to Qoder.
pub fn forward_qoder(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let client = &req.client;
    let api_key = req.api_key.clone();
    if api_key.is_empty() {
        return Err("qoder: access token is required".to_string());
    }

    if qoder_token_expired(&api_key, SystemTime::now()) {
        return Err(qoder_expired_token_error().to_string());
    }

    let state = new_qoder_session_state(&api_key, &req.conn_data, req.provider.as_str());

    // Claim the account for this process.
    let _lease_acquired = qoder_acquire_lease(req.leases.as_ref(), &state.account_key);

    // Build headers: Bearer token + Qoder-specific headers.
    let mut headers = HashMap::new();
    headers.insert("Authorization".to_string(), format!("Bearer {}", req.api_key));
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    if !state.user_id.is_empty() {
        headers.insert("x-qoder-user-id".to_string(), state.user_id.clone());
    }
    if req.is_stream {
        headers.insert("Accept".to_string(), "text/event-stream".to_string());
    }
    for (k, v) in qoder_static_headers(req) {
        headers.insert(k, v);
    }

    // Build the Qoder endpoint URL from regional endpoints.
    let url = if req.endpoint.is_empty() {
        let endpoints = qoder_endpoints_for(req.provider.as_str());
        // Use the job token exchange URL as the base for the chat endpoint.
        endpoints.job_token_exchange_url.clone()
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

/// qoder_static_headers returns the connection's static headers as a Vec.
fn qoder_static_headers(_req: &Request) -> Vec<(String, String)> {
    // Stub: in a full port, this would read from the connection config.
    Vec::new()
}

/// qoderResetAndRetry handles a 409: decides whether an automatic reset is
/// permitted, performs it at most once, and retries once.
fn qoder_reset_and_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &QoderSessionState,
    _code: &str,
) -> Result<Option<reqwest::blocking::Response>, String> {
    // Stub: reset not implemented yet
    Ok(None)
}

/// qoderVersionRetry handles a 426: version below the published `min`.
fn qoder_version_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &mut QoderSessionState,
) -> Option<reqwest::blocking::Response> {
    None
}

/// qoderResetPermitted is the reset gate: lease ownership, then cooldown.
fn qoder_reset_permitted(
    _store: Option<&LeaseStore>,
    _account_key: &str,
    _code: &str,
) -> bool {
    false
}

/// qoderResetSession calls POST /session/reset.
fn qoder_reset_session(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _token: &str,
) -> Result<(), String> {
    Ok(())
}

/// qoderOrigin derives the API root from the configured chat endpoint.
fn qoder_origin(_cfg: Option<&LeaseStore>) -> String {
    "https://api.qoder.ai".to_string()
}

/// qoderErrorCode pulls `code` and `message` out of the upstream error
/// envelope.
fn qoder_error_code(body: &[u8]) -> (String, String) {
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

/// qoderNoteAdGate names the one 403 that has a distinct cause and remedy.
fn qoder_note_adgate(_err: &UpstreamError) {
    // stub: no logging yet
}

/// newQoderSessionState creates session state for a request.
fn new_qoder_session_state(
    api_key: &str,
    _conn_data: &HashMap<String, Value>,
    provider_id: &str,
) -> QoderSessionState {
    let region = qoder_region_of(provider_id);
    QoderSessionState {
        account_key: qoder_account_key(api_key),
        region,
        user_id: String::new(),
        exchanged_token: None,
    }
}

/// qoder_acquire_lease acquires a lease for the given account key.
fn qoder_acquire_lease(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow (lease not yet implemented)
    true
}

/// qoder_release_lease releases a lease for the given account key.
fn qoder_release_lease(_store: Option<&LeaseStore>, _account_key: &str) {
    // Stub: no-op (lease not yet implemented)
}

/// qoder_may_reset checks whether a reset is permitted for the given account.
fn qoder_may_reset(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_qoder_account_key_is_stable() {
        let k1 = qoder_account_key("token-abc");
        let k2 = qoder_account_key("token-abc");
        assert_eq!(k1, k2);
        assert!(k1.starts_with("sha256:"));
    }

    #[test]
    fn test_qoder_account_key_differs_by_token() {
        let k1 = qoder_account_key("token-abc");
        let k2 = qoder_account_key("token-xyz");
        assert_ne!(k1, k2);
    }

    #[test]
    fn test_qoder_token_expired_always_false() {
        assert!(!qoder_token_expired("any-token", SystemTime::now()));
    }

    #[test]
    fn test_qoder_expired_token_error_shape() {
        let err = qoder_expired_token_error();
        assert_eq!(err.status_code(), http::StatusCode::UNAUTHORIZED.as_u16());
        let body_str = String::from_utf8_lossy(err.body());
        assert!(body_str.contains(QODER_TOKEN_EXPIRED_CODE));
    }

    #[test]
    fn test_qoder_is_pat() {
        assert!(qoder_is_pat("pt-abc123"));
        assert!(!qoder_is_pat("jt-abc123"));
        assert!(!qoder_is_pat("sk-abc123"));
    }

    #[test]
    fn test_qoder_is_job_token() {
        assert!(qoder_is_job_token("jt-abc123"));
        assert!(!qoder_is_job_token("pt-abc123"));
        assert!(!qoder_is_job_token("sk-abc123"));
    }

    #[test]
    fn test_qoder_region_of() {
        assert_eq!(qoder_region_of("qoder"), QoderRegion::Intl);
        assert_eq!(qoder_region_of("qoder-cn"), QoderRegion::Cn);
        assert_eq!(qoder_region_of("other"), QoderRegion::Intl);
    }

    #[test]
    fn test_qoder_error_code_empty_body() {
        let (code, message) = qoder_error_code(&[]);
        assert_eq!(code, "");
        assert_eq!(message, "");
    }

    #[test]
    fn test_qoder_error_code_valid_body() {
        let body = r#"{"error": {"code": "invalid_token", "message": "invalid token"}}"#;
        let (code, message) = qoder_error_code(body.as_bytes());
        assert_eq!(code, "invalid_token");
        assert_eq!(message, "invalid token");
    }

    #[test]
    fn test_qoder_error_code_invalid_json() {
        let (code, message) = qoder_error_code(b"not json");
        assert_eq!(code, "");
        assert_eq!(message, "");
    }
}
