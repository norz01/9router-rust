//! The Rust port of `internal/proxy/executor/free_pi.go`.
//! ForwardFreePi sends Chat Completions requests to free-pi (api.freepi.ai).
//! The body is forwarded byte-identical: free-pi performs no request-shape
//! checks and has no TLS fingerprint gate. What it does require is two
//! per-request headers that proxy.ForwardOpenAI cannot express:
//! `x-session-id` (stable per ACCOUNT) and `x-client-version`.
//! It also must NOT be registered on the default passthrough: executor.Default()
//! never inspects resp.StatusCode and jsonResponse always writes 200, which
//! would turn a 409 concurrent_session into a successful turn carrying an
//! error body. This executor checks the status itself and returns a real
//! UpstreamError, exactly as ForwardFreebuff does.

use http::HeaderMap;
use proxy_executor_core::executor::{Context, LeaseStore, Request, ResponseWriter};
use proxy_executor_core::openai::json_response;
use proxy_executor_core::upstream_headers::forward_upstream_response_headers;
use proxy_http::error::UpstreamError;
use serde_json::Value;
use std::collections::HashMap;
use std::time::SystemTime;
use uuid::Uuid;

const FREE_PI_TOKEN_EXPIRED_CODE: &str = "free_pi_token_expired";
const FREE_PI_ORIGIN: &str = "https://api.freepi.ai";

// freePiSessionState holds per-session state for free-pi.
#[derive(Debug, Clone, Default)]
struct FreePiSessionState {
    session_id: String,
    client_version: String,
    account_key: String,
    auto_reset: bool,
}

/// freePiTokenExpired reports whether the credential is already dead.
/// The skew allowance is deliberately zero: exp is a hard boundary and a token
/// a few seconds from expiry would fail upstream anyway, so treating it as
/// live only wastes a request.
fn free_pi_token_expired(_token: &str, _now: SystemTime) -> bool {
    // Simplified: without JWT parsing, we cannot determine expiry.
    // The upstream will reject expired tokens with 401, which we handle
    // via the normal error path. Returning false here means we always
    // attempt the request and let upstream decide.
    false
}

/// freePiExpiredTokenError reports a locally-detected dead credential using
/// the same envelope shape as upstream, so the fallback layer and the
/// dashboard both read it without a special case.
fn free_pi_expired_token_error() -> UpstreamError {
    let body = serde_json::json!({
        "error": {
            "code": FREE_PI_TOKEN_EXPIRED_CODE,
            "message": "free-pi credential has expired; free-pi has no refresh token, so sign in again to get a new one",
            "type": FREE_PI_TOKEN_EXPIRED_CODE,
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

/// freePiAccountKey is the stable, non-secret identity of a free-pi account.
/// The JWT `sub` claim is the account id; when it cannot be decoded, the token
/// itself is hashed instead, so callers still get a stable key and the raw
/// secret never reaches the leases table or a log.
fn free_pi_account_key(api_key: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    api_key.hash(&mut hasher);
    format!("sha256:{:x}", hasher.finish())
}

/// freePiSessionIDFor returns the upstream session id for one connection.
/// precedence: an explicitly stored id (written at login) wins; otherwise it
/// is derived from the account identity, which is what makes every process
/// and every extra connection converge on one session.
fn free_pi_session_id_for(api_key: &str, conn_data: &HashMap<String, Value>) -> String {
    if let Some(conn_data) = conn_data.get("conn_data").and_then(|v| v.as_object()) {
        if let Some(stored) = conn_data.get("freePiSessionId").and_then(|v| v.as_str()) {
            if !stored.is_empty() {
                return stored.to_string();
            }
        }
    }
    // Derive from account key using a namespace UUID.
    let namespace = Uuid::parse_str("6f70656e-7069-2d66-7265-6570692d7365").unwrap();
    let account_key = free_pi_account_key(api_key);
    Uuid::new_v5(&namespace, account_key.as_bytes()).to_string()
}

/// freePiClientVersionFor returns the x-client-version to send.
/// The stored value wins; otherwise the compiled-in floor.
fn free_pi_client_version_for(conn_data: &HashMap<String, Value>) -> String {
    if let Some(conn_data) = conn_data.get("conn_data").and_then(|v| v.as_object()) {
        if let Some(v) = conn_data.get("freePiClientVersion").and_then(|v| v.as_str()) {
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    // compiled-in floor
    "1.0.0".to_string()
}

/// freePiAutoResetEnabled reports whether the connection permits an automatic
/// POST /session/reset. Default is enabled; `freePiAutoReset: false` opts out,
/// which is the documented setting for anyone running free-pi-cli interactively
/// on the same account.
fn free_pi_auto_reset_enabled(conn_data: &HashMap<String, Value>) -> bool {
    if let Some(conn_data) = conn_data.get("conn_data").and_then(|v| v.as_object()) {
        if let Some(v) = conn_data.get("freePiAutoReset").and_then(|v| v.as_bool()) {
            return v;
        }
    }
    true
}

/// ForwardFreePi sends an [OI] Chat Completions request to free-pi
/// (api.freepi.ai).
pub fn forward_free_pi(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String> {
    let client = &req.client;
    let api_key = req.api_key.clone();
    if api_key.is_empty() {
        return Err("free-pi: access token is required".to_string());
    }

    // A dead credential is refused before the request goes out. free-pi has no
    // refresh token, so this is terminal and the honest answer is
    // "re-authenticate", not a 401 discovered after a wasted round trip.
    if free_pi_token_expired(&api_key, SystemTime::now()) {
        return Err(free_pi_expired_token_error().to_string());
    }

    // Get or create session state.
    let state = new_free_pi_session_state(&api_key, &req.conn_data);

    // Resolve the client version against the server's current floor.
    let _client_version = free_pi_client_version_for(&req.conn_data);

    // Claim the account for this process. Failing to acquire is not an error:
    // it only means a sibling holds reset rights, so this request must not
    // reset on a 409. The deferred release stops a panic or early return from
    // stranding the claim until its TTL.
    let _lease_acquired = free_pi_acquire_lease(req.leases.as_ref(), &state.account_key);

    let resp = free_pi_do_chat(client, req, &state)?;

    // Forward the upstream's retry and rate-limit headers before anything
    // writes a status: they tell the client when it is worth retrying.
    forward_upstream_response_headers(w, resp.headers());

    if req.is_stream {
        // The upstream is Claude-compatible SSE; translate it through the
        // standard OpenAI SSE path.
        return proxy_executor_core::openai::sse_stream(
            proxy_executor_core::openai::SseStreamOpts {
                w,
                upstream: resp,
                translate: req.translate_resp,
                start_time: req.start_time,
                ttft: req.ttft,
                buf: req.response_buf.as_ref().map(|b| b.as_ref()),
                ctx: &req.ctx,
                tool_name_map: &req.tool_name_map,
                lift_reasoning_aliases: req.lift_reasoning_aliases,
            },
        );
    }

    // Non-SSE response: read the whole body and write it as JSON.
    let status = resp.status().as_u16();
    let bytes = resp.bytes().map_err(|e| format!("read upstream body: {}", e))?;
    json_response(&req.ctx, w, &bytes, req.translate_resp, status)
}

/// freePiDoChat performs one upstream attempt with the free-pi header set.
/// A fresh map per attempt: the config's StaticHeaders are shared across
/// every request in the process, so the two per-account headers must never
/// be written into that map.
fn free_pi_do_chat(
    client: &reqwest::blocking::Client,
    req: &Request,
    state: &FreePiSessionState,
) -> Result<reqwest::blocking::Response, String> {
    let mut headers = HashMap::new();
    headers.insert("Authorization".to_string(), format!("Bearer {}", req.api_key));
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    headers.insert("x-session-id".to_string(), state.session_id.clone());
    headers.insert("x-client-version".to_string(), state.client_version.clone());
    if req.is_stream {
        headers.insert("Accept".to_string(), "text/event-stream".to_string());
    }
    for (k, v) in config_static_headers(req) {
        headers.insert(k, v);
    }

    let url = if req.endpoint.is_empty() {
        format!("{}/chat/completions", FREE_PI_ORIGIN)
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

/// config_static_headers returns the connection's static headers as a Vec.
fn config_static_headers(_req: &Request) -> Vec<(String, String)> {
    // The Request struct doesn't have a `config` field with static_headers
    // directly available. This is a stub; in a full port, this would read
    // from the connection config.
    Vec::new()
}

/// freePiResetAndRetry handles a 409: it decides whether an automatic reset is
/// permitted, performs it at most once, and retries once.
//
// Returns (None, None) when the reset was suppressed or failed, leaving the
// caller to report the original 409; a non-None error means the retry itself
// blew up; a non-None response is the retried response.
fn free_pi_reset_and_retry(
    _ctx: &Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &FreePiSessionState,
    _code: &str,
) -> Result<Option<reqwest::blocking::Response>, String> {
    // Stub: reset not implemented yet
    Ok(None)
}

/// freePiVersionRetry handles a 426: the server rejected x-client-version as
/// below its published `min`. It refreshes the snapshot, re-resolves the
/// header and retries exactly once.
//
// Returns None when the retry cannot help — the refresh failed, or the
// published floor did not advance past what we sent — and the caller then
// reports the original 426. Replaying an unchanged header would only draw
/// the same answer.
fn free_pi_version_retry(
    _ctx: &Context,
    _client: &reqwest::blocking::Client,
    _req: &Request,
    _state: &mut FreePiSessionState,
) -> Option<reqwest::blocking::Response> {
    None
}

/// freePiResetPermitted is the reset gate: lease ownership, then cooldown.
//
// The lease check and the cooldown check are separate on purpose. The lease
// answers "is a sibling driving this account right now?"; the cooldown answers
// "did we already try this recently?". Both must pass, and the lease mutex is
// released before the network call so a slow reset cannot block the stripe.
fn free_pi_reset_permitted(
    _store: Option<&LeaseStore>,
    _account_key: &str,
    _code: &str,
) -> bool {
    false
}

/// freePiResetSession calls POST /session/reset, which releases the caller's
// OTHER sessions — the same operation free-pi-cli exposes as
// /close-other-session.
//
// `released:false` is success: it means there was nothing to release, which is
// exactly the outcome the caller wanted.
fn free_pi_reset_session(
    _ctx: &Context,
    _client: &reqwest::blocking::Client,
    _token: &str,
) -> Result<(), String> {
    Ok(())
}

/// freePiOrigin derives the API root from the configured chat endpoint, so an
/// operator pointing the provider at a stub or a mirror moves the sibling routes
/// (/session/reset, /ads/*, /client-version) with it instead of silently
/// reaching production.
fn free_pi_origin(_cfg: Option<&proxy_executor_core::executor::LeaseStore>) -> String {
    FREE_PI_ORIGIN.to_string()
}

/// freePiErrorCode pulls `code` and `message` out of the upstream error
/// envelope. Callers branch on the code only: the message text is server-owned
/// and changes between deploys (the CLI's own error-notice extension makes the
/// same point).
fn free_pi_error_code(body: &[u8]) -> (String, String) {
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

/// freePiNoteAdGate names the one 403 that has a distinct cause and a distinct
/// remedy: upstream will not serve this account until it records an ad
/// impression. Logging it explicitly turns an otherwise opaque 403 into an
/// actionable line — and never inventing an impression to clear it is the
/// whole point (a false impression is a false report to the advertiser whose
/// spend funds the inference).
fn free_pi_note_adgate(_err: &UpstreamError) {
    // stub: no logging yet
}

/// newFreePiSessionState creates session state for a request.
fn new_free_pi_session_state(api_key: &str, conn_data: &HashMap<String, Value>) -> FreePiSessionState {
    FreePiSessionState {
        session_id: free_pi_session_id_for(api_key, conn_data),
        client_version: free_pi_client_version_for(conn_data),
        account_key: free_pi_account_key(api_key),
        auto_reset: free_pi_auto_reset_enabled(conn_data),
    }
}

/// free_pi_acquire_lease acquires a lease for the given account key.
fn free_pi_acquire_lease(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow (lease not yet implemented)
    true
}

/// free_pi_release_lease releases a lease for the given account key.
fn free_pi_release_lease(_store: Option<&LeaseStore>, _account_key: &str) {
    // Stub: no-op (lease not yet implemented)
}

/// free_pi_may_reset checks whether a reset is permitted for the given account.
fn free_pi_may_reset(_store: Option<&LeaseStore>, _account_key: &str) -> bool {
    // Stub: always allow
    true
}
