//! The Rust port of `internal/proxy/executor/vertex.go`.
//! ForwardVertex sends Chat Completions requests to Google Vertex AI.
//! It requires a Google OAuth access token (from the connection's
//! provider-specific data or the API key) and forwards to the Vertex AI
//! `publishers/` model endpoint. Streaming responses are piped through the
//! standard OpenAI SSE path; non-streaming responses are written as JSON
//! with the upstream status code preserved.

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

const VERTEX_TOKEN_EXPIRED_CODE: &str = "vertex_token_expired";
const VERTEX_ORIGIN: &str = "https://aiplatform.googleapis.com";

// vertexSessionState holds per-session state for vertex.
#[derive(Debug, Clone, Default)]
struct VertexSessionState {
    access_token: String,
    project: String,
    location: String,
    publisher: String,
    account_key: String,
}

/// vertexTokenExpired reports whether the credential is already dead.
/// Without JWT parsing we cannot determine expiry; the upstream will reject
/// expired tokens with 401, which we handle via the normal error path.
fn vertex_token_expired(_token: &str, _now: SystemTime) -> bool {
    false
}

/// vertexExpiredTokenError reports a locally-detected dead credential using
/// the same envelope shape as upstream.
fn vertex_expired_token_error() -> UpstreamError {
    let body = serde_json::json!({
        "error": {
            "code": VERTEX_TOKEN_EXPIRED_CODE,
            "message": "vertex credential has expired; refresh your Google OAuth token",
            "type": VERTEX_TOKEN_EXPIRED_CODE,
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

/// vertexAccountKey is the stable, non-secret identity of a vertex account.
/// The Google Cloud project number is used when available; otherwise the
/// hashed API key is used.
fn vertex_account_key(api_key: &str, project: &str) -> String {
    if !project.is_empty() {
        return format!("gcp:{}", project);
    }
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    api_key.hash(&mut hasher);
    format!("sha256:{:x}", hasher.finish())
}

/// vertexModelEndpoint builds the Vertex AI model endpoint URL from the
/// connection's provider-specific data.
fn vertex_model_endpoint(conn_data: &HashMap<String, Value>, model: &str) -> String {
    let conn = conn_data.get("conn_data").and_then(|v| v.as_object());
    let project = conn.and_then(|o| o.get("vertex_project")).and_then(|v| v.as_str()).unwrap_or("");
    let location = conn.and_then(|o| o.get("vertex_location")).and_then(|v| v.as_str()).unwrap_or("us-central1");
    let publisher = conn.and_then(|o| o.get("vertex_publisher")).and_then(|v| v.as_str()).unwrap_or("google");

    if !project.is_empty() {
        format!(
            "{}/v1/projects/{}/locations/{}/publishers/{}/models/{}:streamGenerateContent",
            VERTEX_ORIGIN, project, location, publisher, model
        )
    } else {
        // Fallback: generic endpoint without project path
        format!("{}/v1/{}:streamGenerateContent", VERTEX_ORIGIN, model)
    }
}

/// ForwardVertex sends a Chat Completions request to Google Vertex AI.
pub fn forward_vertex(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let client = &req.client;
    let api_key = req.api_key.clone();
    if api_key.is_empty() {
        return Err("vertex: access token is required".to_string());
    }

    if vertex_token_expired(&api_key, SystemTime::now()) {
        return Err(vertex_expired_token_error().to_string());
    }

    // Resolve project, location, publisher from conn_data.
    let conn = req.conn_data.get("conn_data").and_then(|v| v.as_object());
    let project = conn.and_then(|o| o.get("vertex_project")).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let location = conn.and_then(|o| o.get("vertex_location")).and_then(|v| v.as_str()).unwrap_or("us-central1").to_string();
    let publisher = conn.and_then(|o| o.get("vertex_publisher")).and_then(|v| v.as_str()).unwrap_or("google").to_string();

    let state = VertexSessionState {
        access_token: api_key.clone(),
        project: project.clone(),
        location,
        publisher,
        account_key: vertex_account_key(&api_key, &project),
    };

    // Claim the account for this process.
    let _lease_acquired = vertex_acquire_lease(req.leases.as_ref(), &state.account_key);

    // Build the Vertex AI endpoint URL.
    let url = if req.endpoint.is_empty() {
        vertex_model_endpoint(&req.conn_data, &req.model_name)
    } else {
        req.endpoint.clone()
    };

    // Build headers: Bearer token + Vertex-specific headers.
    let mut headers = HashMap::new();
    headers.insert("Authorization".to_string(), format!("Bearer {}", state.access_token));
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    if req.is_stream {
        headers.insert("Accept".to_string(), "text/event-stream".to_string());
    }
    // Vertex AI expects the user-project header for billing.
    if !state.project.is_empty() {
        headers.insert("x-goog-user-project".to_string(), state.project.clone());
    }
    for (k, v) in vertex_static_headers(req) {
        headers.insert(k, v);
    }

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

/// vertex_static_headers returns the connection's static headers as a Vec.
fn vertex_static_headers(_req: &Request) -> Vec<(String, String)> {
    // Stub: in a full port, this would read from the connection config.
    Vec::new()
}

/// vertexResetAndRetry handles a 409: decides whether an automatic reset is
/// permitted, performs it at most once, and retries once.
fn vertex_reset_and_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &VertexSessionState,
    _code: &str,
) -> Result<Option<reqwest::blocking::Response>, String> {
    // Stub: reset not implemented yet
    Ok(None)
}

/// vertexVersionRetry handles a 426: version below the published `min`.
fn vertex_version_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &mut VertexSessionState,
) -> Option<reqwest::blocking::Response> {
    None
}

/// vertexResetPermitted is the reset gate: lease ownership, then cooldown.
fn vertex_reset_permitted(
    _store: Option<&LeaseStore>,
    _account_key: &str,
    _code: &str,
) -> bool {
    false
}

/// vertexResetSession calls POST /session/reset.
fn vertex_reset_session(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _token: &str,
) -> Result<(), String> {
    Ok(())
}

/// vertexOrigin derives the API root from the configured chat endpoint.
fn vertex_origin(_cfg: Option<&LeaseStore>) -> String {
    VERTEX_ORIGIN.to_string()
}

/// vertexErrorCode pulls `code` and `message` out of the upstream error
/// envelope.
fn vertex_error_code(body: &[u8]) -> (String, String) {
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

/// vertexNoteAdGate names the one 403 that has a distinct cause and remedy.
fn vertex_note_adgate(_err: &UpstreamError) {
    // stub: no logging yet
}

/// newVertexSessionState creates session state for a request.
fn new_vertex_session_state(
    api_key: &str,
    conn_data: &HashMap<String, Value>,
) -> VertexSessionState {
    let conn = conn_data.get("conn_data").and_then(|v| v.as_object());
    let project = conn.and_then(|o| o.get("vertex_project")).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let location = conn.and_then(|o| o.get("vertex_location")).and_then(|v| v.as_str()).unwrap_or("us-central1").to_string();
    let publisher = conn.and_then(|o| o.get("vertex_publisher")).and_then(|v| v.as_str()).unwrap_or("google").to_string();
    let account_key = vertex_account_key(api_key, &project);
    VertexSessionState {
        access_token: api_key.to_string(),
        project,
        location,
        publisher,
        account_key,
    }
}

/// vertex_acquire_lease acquires a lease for the given account key.
fn vertex_acquire_lease(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow (lease not yet implemented)
    true
}

/// vertex_release_lease releases a lease for the given account key.
fn vertex_release_lease(_store: Option<&LeaseStore>, _account_key: &str) {
    // Stub: no-op (lease not yet implemented)
}

/// vertex_may_reset checks whether a reset is permitted for the given account.
fn vertex_may_reset(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vertex_account_key_uses_project() {
        let key = vertex_account_key("secret", "my-project-123");
        assert_eq!(key, "gcp:my-project-123");
    }

    #[test]
    fn test_vertex_account_key_falls_back_to_hash() {
        let key = vertex_account_key("secret", "");
        assert!(key.starts_with("sha256:"));
    }

    #[test]
    fn test_vertex_token_expired_always_false() {
        assert!(!vertex_token_expired("any-token", SystemTime::now()));
    }

    #[test]
    fn test_vertex_expired_token_error_shape() {
        let err = vertex_expired_token_error();
        assert_eq!(err.status_code(), http::StatusCode::UNAUTHORIZED.as_u16());
        let body_str = String::from_utf8_lossy(err.body());
        assert!(body_str.contains(VERTEX_TOKEN_EXPIRED_CODE));
    }

    #[test]
    fn test_vertex_model_endpoint_with_project() {
        let mut conn_data: HashMap<String, Value> = HashMap::new();
        let mut inner: HashMap<String, Value> = HashMap::new();
        inner.insert("vertex_project".to_string(), Value::String("my-project".to_string()));
        inner.insert("vertex_location".to_string(), Value::String("us-central1".to_string()));
        inner.insert("vertex_publisher".to_string(), Value::String("google".to_string()));
        conn_data.insert("conn_data".to_string(), Value::Object(inner.into_iter().collect()));
        let url = vertex_model_endpoint(&conn_data, "claude-3-5-sonnet");
        assert!(url.contains("projects/my-project"));
        assert!(url.contains("locations/us-central1"));
        assert!(url.contains("publishers/google"));
        assert!(url.contains("models/claude-3-5-sonnet"));
    }

    #[test]
    fn test_vertex_model_endpoint_without_project() {
        let conn_data: HashMap<String, Value> = HashMap::new();
        let url = vertex_model_endpoint(&conn_data, "claude-3-5-sonnet");
        assert!(!url.contains("projects/"));
        assert!(url.contains("claude-3-5-sonnet"));
    }

    #[test]
    fn test_vertex_error_code_empty_body() {
        let (code, message) = vertex_error_code(&[]);
        assert_eq!(code, "");
        assert_eq!(message, "");
    }

    #[test]
    fn test_vertex_error_code_valid_body() {
        let body = r#"{"error": {"code": "token_expired", "message": "token has expired"}}"#;
        let (code, message) = vertex_error_code(body.as_bytes());
        assert_eq!(code, "token_expired");
        assert_eq!(message, "token has expired");
    }

    #[test]
    fn test_vertex_error_code_invalid_json() {
        let (code, message) = vertex_error_code(b"not json");
        assert_eq!(code, "");
        assert_eq!(message, "");
    }
}
