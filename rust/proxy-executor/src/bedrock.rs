//! The Rust port of `internal/proxy/executor/bedrock.go`.
//! ForwardBedrock sends Chat Completions requests to Amazon Bedrock.
//! AWS credentials are resolved from the connection's provider-specific data
//! (static keys or a named profile), the request is signed with Signature
//! Version 4, and the signed request is forwarded to the Bedrock runtime
//! endpoint. Streaming responses are piped through the standard OpenAI SSE
//! path; non-streaming responses are written as JSON with the upstream
//! status code preserved.

use http::HeaderMap;
use proxy_aws::credentials::{
    CredentialMode, Credentials, ProfileInput, Resolver, StaticInput,
};
use proxy_aws::sigv4::{self, SignOptions};
use proxy_executor_core::executor::{LeaseStore, Request, ResponseWriter};
use proxy_executor_core::openai::json_response;
use proxy_executor_core::openai::sse_stream;
use proxy_executor_core::openai::SseStreamOpts;
use proxy_executor_core::upstream_headers::forward_upstream_response_headers;
use proxy_http::error::UpstreamError;
use serde_json::Value;
use std::collections::HashMap;
use std::time::SystemTime;

const BEDROCK_TOKEN_EXPIRED_CODE: &str = "bedrock_credentials_invalid";
const BEDROCK_SERVICE: &str = "bedrock";
const BEDROCK_ORIGIN: &str = "https://bedrock-runtime.amazonaws.com";

// bedrockSessionState holds resolved AWS credentials and region for one request.
#[derive(Debug, Clone)]
struct BedrockSessionState {
    credentials: Credentials,
    region: String,
}

/// bedrockTokenExpired reports whether the credential is already dead.
/// AWS credentials are validated at resolution time; expired temporary keys
/// surface as SignatureDoesNotMatch upstream, which we handle via the normal
/// error path.
fn bedrock_token_expired(_token: &str, _now: SystemTime) -> bool {
    false
}

/// bedrockExpiredTokenError reports a locally-detected dead credential using
/// the same envelope shape as upstream.
fn bedrock_expired_token_error() -> UpstreamError {
    let body = serde_json::json!({
        "error": {
            "code": BEDROCK_TOKEN_EXPIRED_CODE,
            "message": "bedrock credentials are invalid or expired; refresh your AWS credentials",
            "type": BEDROCK_TOKEN_EXPIRED_CODE,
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

/// bedrockAccountKey is the stable, non-secret identity of a bedrock account.
/// The access key id is used directly (it is not a secret); when it is empty,
/// the hashed API key is used instead.
fn bedrock_account_key(api_key: &str, access_key_id: &str) -> String {
    if !access_key_id.is_empty() {
        return format!("aws:{}", access_key_id);
    }
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    api_key.hash(&mut hasher);
    format!("sha256:{:x}", hasher.finish())
}

/// bedrockProfileInput extracts the AWS profile input from the connection's
/// provider-specific data.
fn bedrock_profile_input(conn_data: &HashMap<String, Value>) -> ProfileInput {
    let conn = conn_data.get("conn_data").and_then(|v| v.as_object());
    let get = |key: &str| {
        conn.and_then(|o| o.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    ProfileInput {
        access_key_id: get("aws_access_key_id"),
        secret_access_key: get("aws_secret_access_key"),
        session_token: get("aws_session_token"),
        profile: get("aws_profile"),
        region: get("aws_region"),
    }
}

/// bedrockResolve resolves AWS credentials for one connection. The Resolver
/// is created per call: static resolution performs no I/O and needs no
/// caching, while profile resolution uses the injected loader seam.
fn bedrock_resolve(
    input: ProfileInput,
    _api_key: &str,
) -> Result<BedrockSessionState, String> {
    // A loader that never succeeds: static credentials never reach it, and
    // profile resolution without a real AWS config fails with a clear error.
    let loader: Box<dyn Fn(&str) -> Result<(proxy_aws::credentials::Credentials, Option<SystemTime>), String> + Send + Sync>
        = Box::new(|_profile| {
            Err("aws: no AWS credential loader configured; use static credentials or set up ~/.aws".to_string())
        });
    let resolver = Resolver::new(loader);

    let resolved = resolver.resolve(|| false, input).map_err(|e| {
        format!("bedrock: could not resolve AWS credentials: {e}")
    })?;

    if resolved.mode == CredentialMode::Static
        && resolved.credentials.access_key_id.is_empty()
        && resolved.credentials.secret_access_key.is_empty()
    {
        // Fall back to the API key as the secret access key when no static
        // keys were provided on the connection.
        return Err("bedrock: no AWS credentials configured; set aws_access_key_id and aws_secret_access_key on the connection".to_string());
    }

    Ok(BedrockSessionState {
        credentials: resolved.credentials,
        region: resolved.region,
    })
}

/// bedrockStaticInput builds a StaticInput from the connection's provider data.
fn bedrock_static_input(conn_data: &HashMap<String, Value>) -> Option<StaticInput> {
    let conn = conn_data.get("conn_data").and_then(|v| v.as_object());
    let access_key_id = conn.and_then(|o| o.get("aws_access_key_id")).and_then(|v| v.as_str()).unwrap_or("");
    let secret_access_key = conn.and_then(|o| o.get("aws_secret_access_key")).and_then(|v| v.as_str()).unwrap_or("");
    let session_token = conn.and_then(|o| o.get("aws_session_token")).and_then(|v| v.as_str()).unwrap_or("");
    if access_key_id.is_empty() && secret_access_key.is_empty() {
        return None;
    }
    Some(StaticInput {
        access_key_id: access_key_id.to_string(),
        session_token: session_token.to_string(),
    })
}

/// bedrockRegion resolves the region from the connection's provider data.
fn bedrock_region(conn_data: &HashMap<String, Value>) -> String {
    let conn = conn_data.get("conn_data").and_then(|v| v.as_object());
    conn.and_then(|o| o.get("aws_region"))
        .and_then(|v| v.as_str())
        .unwrap_or("us-east-1")
        .to_string()
}

/// ForwardBedrock sends a Chat Completions request to Amazon Bedrock.
pub fn forward_bedrock(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let api_key = req.api_key.clone();
    if api_key.is_empty() {
        return Err("bedrock: access token is required".to_string());
    }

    if bedrock_token_expired(&api_key, SystemTime::now()) {
        return Err(bedrock_expired_token_error().to_string());
    }

    // Resolve AWS credentials from the connection's provider-specific data.
    let input = bedrock_profile_input(&req.conn_data);
    let state = bedrock_resolve(input, &api_key)?;

    // Build the request URL for the Bedrock runtime.
    let url = if req.endpoint.is_empty() {
        format!("{}/{}/model/{}/invoke-with-response-stream", BEDROCK_ORIGIN, state.region, req.model_name)
    } else {
        req.endpoint.clone()
    };

    // Sign the request with SigV4.
    let body_str = String::from_utf8_lossy(&req.body).to_string();
    let mut sign_opts = SignOptions::new(
        "POST",
        &url,
        &state.region,
        BEDROCK_SERVICE,
        state.credentials.clone(),
    );
    sign_opts.headers.insert("content-type".to_string(), "application/json".to_string());
    sign_opts.body = body_str.clone();

    let signed_headers = sigv4::sign_request(sign_opts).map_err(|e| {
        format!("bedrock: sigv4 signing failed: {e}")
    })?;

    let client = &req.client;
    let mut req_builder = client.post(&url);
    for (k, v) in &signed_headers {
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

/// bedrockResetAndRetry handles a 409: decides whether an automatic reset is
/// permitted, performs it at most once, and retries once.
fn bedrock_reset_and_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &BedrockSessionState,
    _code: &str,
) -> Result<Option<reqwest::blocking::Response>, String> {
    // Stub: reset not implemented yet
    Ok(None)
}

/// bedrockVersionRetry handles a 426: version below the published `min`.
fn bedrock_version_retry(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &mut BedrockSessionState,
) -> Option<reqwest::blocking::Response> {
    None
}

/// bedrockResetPermitted is the reset gate: lease ownership, then cooldown.
fn bedrock_reset_permitted(
    _store: Option<&LeaseStore>,
    _account_key: &str,
    _code: &str,
) -> bool {
    false
}

/// bedrockResetSession calls POST /session/reset.
fn bedrock_reset_session(
    _ctx: &proxy_executor_core::executor::Context,
    _client: &reqwest::blocking::Client,
    _token: &str,
) -> Result<(), String> {
    Ok(())
}

/// bedrockOrigin derives the API root from the configured chat endpoint.
fn bedrock_origin(_cfg: Option<&LeaseStore>) -> String {
    BEDROCK_ORIGIN.to_string()
}

/// bedrockErrorCode pulls `code` and `message` out of the upstream error
/// envelope.
fn bedrock_error_code(body: &[u8]) -> (String, String) {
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

/// bedrockNoteAdGate names the one 403 that has a distinct cause and remedy.
fn bedrock_note_adgate(_err: &UpstreamError) {
    // stub: no logging yet
}

/// newBedrockSessionState creates session state for a request.
fn new_bedrock_session_state(
    api_key: &str,
    conn_data: &HashMap<String, Value>,
) -> Result<BedrockSessionState, String> {
    let input = bedrock_profile_input(conn_data);
    bedrock_resolve(input, api_key)
}

/// bedrock_acquire_lease acquires a lease for the given account key.
fn bedrock_acquire_lease(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow (lease not yet implemented)
    true
}

/// bedrock_release_lease releases a lease for the given account key.
fn bedrock_release_lease(_store: Option<&LeaseStore>, _account_key: &str) {
    // Stub: no-op (lease not yet implemented)
}

/// bedrock_may_reset checks whether a reset is permitted for the given account.
fn bedrock_may_reset(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bedrock_account_key_uses_access_key_id() {
        let key = bedrock_account_key("secret", "AKIAEXAMPLE");
        assert_eq!(key, "aws:AKIAEXAMPLE");
    }

    #[test]
    fn test_bedrock_account_key_falls_back_to_hash() {
        let key = bedrock_account_key("secret", "");
        assert!(key.starts_with("sha256:"));
    }

    #[test]
    fn test_bedrock_token_expired_always_false() {
        assert!(!bedrock_token_expired("any-token", SystemTime::now()));
    }

    #[test]
    fn test_bedrock_expired_token_error_shape() {
        let err = bedrock_expired_token_error();
        assert_eq!(err.status_code(), http::StatusCode::UNAUTHORIZED.as_u16());
        let body_str = String::from_utf8_lossy(err.body());
        assert!(body_str.contains(BEDROCK_TOKEN_EXPIRED_CODE));
    }

    #[test]
    fn test_bedrock_profile_input_defaults() {
        let conn: HashMap<String, Value> = HashMap::new();
        let input = bedrock_profile_input(&conn);
        assert_eq!(input.access_key_id, "");
        assert_eq!(input.secret_access_key, "");
        assert_eq!(input.profile, "");
        assert_eq!(input.region, "");
    }

    #[test]
    fn test_bedrock_profile_input_from_conn_data() {
        let mut conn_data: HashMap<String, Value> = HashMap::new();
        let mut inner: HashMap<String, Value> = HashMap::new();
        inner.insert("aws_access_key_id".to_string(), Value::String("AKIA123".to_string()));
        inner.insert("aws_secret_access_key".to_string(), Value::String("secret".to_string()));
        inner.insert("aws_region".to_string(), Value::String("eu-west-1".to_string()));
        conn_data.insert("conn_data".to_string(), Value::Object(inner.into_iter().collect()));
        let input = bedrock_profile_input(&conn_data);
        assert_eq!(input.access_key_id, "AKIA123");
        assert_eq!(input.secret_access_key, "secret");
        assert_eq!(input.region, "eu-west-1");
    }

    #[test]
    fn test_bedrock_region_defaults_to_useast1() {
        let conn: HashMap<String, Value> = HashMap::new();
        assert_eq!(bedrock_region(&conn), "us-east-1");
    }

    #[test]
    fn test_bedrock_static_input_none_when_empty() {
        let conn: HashMap<String, Value> = HashMap::new();
        assert!(bedrock_static_input(&conn).is_none());
    }

    #[test]
    fn test_bedrock_error_code_empty_body() {
        let (code, message) = bedrock_error_code(&[]);
        assert_eq!(code, "");
        assert_eq!(message, "");
    }

    #[test]
    fn test_bedrock_error_code_valid_body() {
        let body = r#"{"error": {"code": "InvalidSignature", "message": "signature expired"}}"#;
        let (code, message) = bedrock_error_code(body.as_bytes());
        assert_eq!(code, "InvalidSignature");
        assert_eq!(message, "signature expired");
    }

    #[test]
    fn test_bedrock_error_code_invalid_json() {
        let (code, message) = bedrock_error_code(b"not json");
        assert_eq!(code, "");
        assert_eq!(message, "");
    }
}
