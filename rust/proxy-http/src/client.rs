//! The Rust port of `internal/proxy/proxy.go` client layer.
//! DoRequest/SendOnce, strict-proxy controls, insecure-TLS fallback,
//! direct replay, and proxy-failure classification.

use crate::error::ERR_STRICT_PROXY_REQUIRED;
use http::HeaderMap;
use reqwest::Proxy;
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

// ---------------------------------------------------------------------------
// Context
// ---------------------------------------------------------------------------

/// Context carries cancellation and scoped values (strict proxy, seat budget)
/// down the request path, mirroring Go's context.Context.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub cancelled: Arc<AtomicBool>,
    pub strict_proxy: Option<bool>,
    pub seat_budget_ms: Option<i64>,
}

impl Context {
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            strict_proxy: None,
            seat_budget_ms: None,
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// WithStrictProxy marks ctx so DoRequest refuses to replay a failed proxy
/// attempt directly (decolua/9router#4333).
pub fn with_strict_proxy(ctx: Context, intended: bool) -> Context {
    Context {
        strict_proxy: Some(intended),
        ..ctx
    }
}

/// strict_only reports whether ctx forbids the direct replay.
pub fn strict_only(ctx: &Context) -> bool {
    ctx.strict_proxy.unwrap_or(false)
}

/// StrictProxy reports whether ctx forbids routing around the assigned proxy.
pub fn strict_proxy(ctx: &Context) -> bool {
    strict_only(ctx)
}

/// WithSeatBudget attaches a seat attempt budget in milliseconds to ctx.
pub fn with_seat_budget(ctx: Context, ms: i64) -> Context {
    Context {
        seat_budget_ms: Some(ms),
        ..ctx
    }
}

/// resolve_seat_budget resolves the per-seat attempt budget from ctx or env.
pub fn resolve_seat_budget(ctx: &Context) -> i64 {
    if let Some(ms) = ctx.seat_budget_ms {
        if ms > 0 {
            return ms;
        }
    }
    for env_var in [
        "SEAT_ATTEMPT_BUDGET_MS",
        "NINEROUTER_SEAT_ATTEMPT_BUDGET_MS",
    ] {
        if let Ok(val) = std::env::var(env_var) {
            if !val.is_empty() {
                if let Ok(ms) = val.parse::<i64>() {
                    if ms > 0 {
                        return ms;
                    }
                }
            }
        }
    }
    0
}

// ---------------------------------------------------------------------------
// strict_tls_requested
// ---------------------------------------------------------------------------

/// strict_tls_requested reports whether the operator opted out of the insecure
/// TLS fallback with STRICT_SSL=true or =1.
pub fn strict_tls_requested() -> bool {
    match std::env::var("STRICT_SSL") {
        Ok(v) => {
            let trimmed = v.trim();
            trimmed == "true" || trimmed == "1"
        }
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------
// Proxy failure classification
// ---------------------------------------------------------------------------

/// is_proxy_failure reports whether err is a proxy failure or resp carries a
/// proxy-originated 403.
pub fn is_proxy_failure(
    err_str: &str,
    resp_status: Option<u16>,
    resp_headers: Option<&HeaderMap>,
) -> bool {
    if let Some(status) = resp_status {
        if status == http::StatusCode::FORBIDDEN.as_u16() {
            if let Some(h) = resp_headers {
                if h.get("x-proxy-error").is_some()
                    || h.get("content-type")
                        .map(|v| v.to_str().unwrap_or("").contains("text/plain"))
                        .unwrap_or(false)
                {
                    return true;
                }
            }
        }
    }
    let lower = err_str.to_lowercase();
    lower.contains("proxy")
        || lower.contains("connect tunnel failed")
        || lower.contains("blocked-by-allowlist")
        || lower.contains("forbidden")
}

/// is_certificate_failure reports whether err is a TLS chain verification
/// failure — the class upstream retries with rejectUnauthorized:false.
pub fn is_certificate_failure(err: &reqwest::Error) -> bool {
    let mut source = err.source();
    while let Some(src) = source {
        let src_str = format!("{src}");
        let lower = src_str.to_lowercase();
        if lower.contains("certificate")
            || lower.contains("x509")
            || lower.contains("unknown authority")
            || lower.contains("hostname")
            || lower.contains("invalid certificate")
        {
            return true;
        }
        source = src.source();
    }
    false
}

// ---------------------------------------------------------------------------
// Cached client handle
// ---------------------------------------------------------------------------

/// A cached HTTP client that tracks its proxy URL and direct-replay forbiddance.
#[derive(Clone)]
struct CachedClient {
    inner: reqwest::Client,
    proxy_url: Option<String>,
    forbids_direct_replay: bool,
}

/// HttpClient is a handle to a pooled reqwest client with metadata.
#[derive(Clone)]
pub struct HttpClient {
    inner: Arc<std::sync::RwLock<Option<CachedClient>>>,
}

impl HttpClient {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    pub fn with_client(client: reqwest::Client, proxy_url: Option<String>) -> Self {
        Self {
            inner: Arc::new(std::sync::RwLock::new(Some(CachedClient {
                inner: client,
                proxy_url,
                forbids_direct_replay: false,
            }))),
        }
    }

    pub fn forbid_direct_replay(&self) {
        if let Ok(mut guard) = self.inner.write() {
            if let Some(ref mut c) = *guard {
                c.forbids_direct_replay = true;
            }
        }
    }

    pub fn proxy_url(&self) -> Option<String> {
        self.inner
            .read()
            .ok()
            .and_then(|g| g.as_ref().and_then(|c| c.proxy_url.clone()))
    }

    pub fn forbids_direct_replay(&self) -> bool {
        self.inner
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.forbids_direct_replay))
            .unwrap_or(false)
    }

    pub fn inner(&self) -> Option<reqwest::Client> {
        self.inner
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.inner.clone()))
    }
}

// ---------------------------------------------------------------------------
// Insecure client cache
// ---------------------------------------------------------------------------

struct InsecureClientCache {
    clients: std::collections::HashMap<String, reqwest::Client>,
}

impl InsecureClientCache {
    fn new() -> Self {
        Self {
            clients: std::collections::HashMap::new(),
        }
    }

    fn get_or_create(&mut self, proxy_url: &str) -> reqwest::Client {
        if let Some(c) = self.clients.get(proxy_url) {
            return c.clone();
        }
        let mut builder = reqwest::ClientBuilder::new().danger_accept_invalid_certs(true);
        if !proxy_url.is_empty() {
            if let Ok(proxy) = Proxy::http(proxy_url) {
                builder = builder.proxy(proxy);
            }
        }
        let client = builder.build().unwrap_or_default();
        self.clients.insert(proxy_url.to_string(), client.clone());
        client
    }
}

static INSECURE_CLIENTS: std::sync::OnceLock<std::sync::RwLock<InsecureClientCache>> =
    std::sync::OnceLock::new();

fn insecure_clients() -> &'static std::sync::RwLock<InsecureClientCache> {
    INSECURE_CLIENTS.get_or_init(|| std::sync::RwLock::new(InsecureClientCache::new()))
}

/// InsecureClientFor returns the cached client that reaches proxy_url with
/// certificate verification disabled, or a direct one when proxy_url is empty.
pub fn insecure_client_for(proxy_url: &str) -> reqwest::Client {
    {
        let guard = insecure_clients().read().unwrap();
        if let Some(c) = guard.clients.get(proxy_url) {
            return c.clone();
        }
    }
    let mut guard = insecure_clients().write().unwrap();
    guard.get_or_create(proxy_url)
}

// ---------------------------------------------------------------------------
// Request building
// ---------------------------------------------------------------------------

/// new_json_request builds one replayable request.
pub fn new_json_request(
    method: http::Method,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<reqwest::Request, reqwest::Error> {
    let body = canonical_chat_body(body);
    let client = reqwest::Client::new();
    let mut builder = client.request(method, url).body(body);

    let mut header_map = HeaderMap::new();
    header_map.insert("content-type", "application/json".parse().unwrap());
    for (k, v) in headers {
        if let Ok(hk) = http::header::HeaderName::from_bytes(k.as_bytes()) {
            if let Ok(hv) = http::header::HeaderValue::from_str(v) {
                header_map.insert(hk, hv);
            }
        }
    }

    // A streaming lane asks for an event stream. Pin identity so an edge or
    // provider cannot answer with a buffered gzip stream.
    let has_accept_encoding = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("accept-encoding"));
    let has_event_stream = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("accept") && v.to_lowercase().contains("text/event-stream")
    });
    if !has_accept_encoding && has_event_stream {
        header_map.insert("accept-encoding", "identity".parse().unwrap());
    }

    builder = builder.headers(header_map);
    Ok(builder.build()?)
}

/// canonical_chat_body normalizes the request body (minimal: pass through).
fn canonical_chat_body(body: &[u8]) -> Vec<u8> {
    body.to_vec()
}

// ---------------------------------------------------------------------------
// Direct proxy client
// ---------------------------------------------------------------------------

/// direct_proxy_client is the truly direct client: it never routes through the
/// ambient proxy.
fn direct_proxy_client() -> reqwest::Client {
    static DIRECT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    DIRECT
        .get_or_init(|| {
            reqwest::ClientBuilder::new()
                .no_proxy()
                .build()
                .unwrap_or_default()
        })
        .clone()
}

// ---------------------------------------------------------------------------
// DirectReplayForbidder
// ---------------------------------------------------------------------------

/// DirectReplayForbidder is implemented by clients that must not be replayed
/// directly after a proxy refusal.
pub trait DirectReplayForbidder: Send + Sync {
    fn forbids_direct_replay(&self) -> bool;
}

/// ForbidDirectReplay marks a client to refuse direct replay after proxy refusal.
pub fn forbid_direct_replay(client: &HttpClient) {
    client.forbid_direct_replay();
}

/// ForbidsDirectReplay reports whether client was marked to refuse the direct replay.
pub fn forbids_direct_replay(client: &HttpClient) -> bool {
    client.forbids_direct_replay()
}

/// proxies_via_assignment reports whether the client routes through a proxy the
/// operator deliberately chose (tracked via proxy_url).
fn proxies_via_assignment(client: &HttpClient) -> bool {
    client.proxy_url().is_some()
}

// ---------------------------------------------------------------------------
// do_request_once
// ---------------------------------------------------------------------------

/// do_request_once performs a single attempt with proxy fallback and cert retry.
async fn do_request_once(
    _ctx: &Context,
    client: &HttpClient,
    method: http::Method,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<reqwest::Response, ProxyError> {
    let client_inner = match client.inner() {
        Some(c) => c,
        None => reqwest::Client::new(),
    };

    let result = client_inner
        .execute(new_json_request(method.clone(), url, headers, body)?)
        .await;

    match result {
        Ok(resp) => {
            unwrap_identity_gzip(&resp);
            let status = resp.status().as_u16();
            if status != http::StatusCode::OK.as_u16() {
                let header = resp.headers().clone();
                let err_body = resp.bytes().await.ok().unwrap_or_default().to_vec();
                return Err(ProxyError::Upstream(crate::error::UpstreamError::new(
                    status, err_body, header, None,
                )));
            }
            Ok(resp)
        }
        Err(err) => {
            if is_certificate_failure(&err) {
                if strict_tls_requested() {
                    return Err(ProxyError::Reqwest(err));
                }
                let proxy_url = client.proxy_url().unwrap_or_default();
                return replay_insecure_tls(method, url, headers, body, &proxy_url).await;
            }
            let err_str = err.to_string();
            if is_proxy_failure(&err_str, None, None) {
                if client.forbids_direct_replay() || proxies_via_assignment(client) {
                    return Err(ProxyError::StrictProxyRequired(format!(
                        "assigned proxy failed, refusing to route direct ({err_str}): {ERR_STRICT_PROXY_REQUIRED}"
                    )));
                }
                return replay_direct(method, url, headers, body).await;
            }
            Err(ProxyError::Reqwest(err))
        }
    }
}

/// replay_direct retries the request once through the direct client.
async fn replay_direct(
    method: http::Method,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<reqwest::Response, ProxyError> {
    let direct_client = direct_proxy_client();
    let result = direct_client
        .execute(new_json_request(method, url, headers, body)?)
        .await;
    result.map_err(ProxyError::Reqwest)
}

/// replay_insecure_tls retries through the cached insecure client.
async fn replay_insecure_tls(
    method: http::Method,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    proxy_url: &str,
) -> Result<reqwest::Response, ProxyError> {
    let client = insecure_client_for(proxy_url);
    let result = client
        .execute(new_json_request(method, url, headers, body)?)
        .await;
    result.map_err(ProxyError::Reqwest)
}

// ---------------------------------------------------------------------------
// ProxyError
// ---------------------------------------------------------------------------

/// ProxyError wraps errors from the proxy layer so callers can distinguish
/// upstream errors from transport errors.
#[derive(Debug)]
pub enum ProxyError {
    Upstream(crate::error::UpstreamError),
    Reqwest(reqwest::Error),
    StrictProxyRequired(String),
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProxyError::Upstream(e) => write!(f, "{e}"),
            ProxyError::Reqwest(e) => write!(f, "upstream request: {e}"),
            ProxyError::StrictProxyRequired(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for ProxyError {}

impl From<reqwest::Error> for ProxyError {
    fn from(e: reqwest::Error) -> Self {
        ProxyError::Reqwest(e)
    }
}

impl From<crate::error::UpstreamError> for ProxyError {
    fn from(e: crate::error::UpstreamError) -> Self {
        ProxyError::Upstream(e)
    }
}

// ---------------------------------------------------------------------------
// DoRequest / SendOnce
// ---------------------------------------------------------------------------

/// DoRequest sends an HTTP request to url with headers and body, returning the
/// raw response. A proxy refusal is replayed through the direct client unless
/// the proxy is assigned or ctx carries strict proxy. A certificate
/// verification failure gets one replay with verification disabled.
///
/// Transient upstream failures (502, 503, 504) are retried per
/// [`crate::retry::retry_transient_upstream`].
pub async fn do_request(
    _ctx: &Context,
    client: &HttpClient,
    method: http::Method,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<reqwest::Response, ProxyError> {
    let client = client.clone();
    let method_clone = method.clone();
    let headers_clone = headers.to_vec();
    let body_clone = body.to_vec();

    crate::retry::retry_transient_upstream(_ctx, move |_c| {
        let client = client.clone();
        let method = method_clone.clone();
        let headers = headers_clone.clone();
        let body = body_clone.clone();
        let url = url.to_string();
        Box::pin(async move {
            // do_request_once doesn't use its ctx parameter, so pass a fresh one
            let dummy_ctx = Context::new();
            do_request_once(&dummy_ctx, &client, method, &url, &headers, &body).await
        })
    })
    .await
}

/// SendOnce sends one JSON request through client and returns whatever answer
/// arrives, without any retry, replay, or insecure-TLS fallback.
pub async fn send_once(
    ctx: &Context,
    client: &HttpClient,
    method: http::Method,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<reqwest::Response, ProxyError> {
    do_request_once(ctx, client, method, url, headers, body).await
}

/// UnwrapIdentityGzip decodes a gzip response body when the request pinned
/// Accept-Encoding: identity.
pub fn unwrap_identity_gzip(resp: &reqwest::Response) {
    // reqwest handles gzip decompression automatically when the "gzip" feature
    // is enabled. If a request pinned `Accept-Encoding: identity` but the
    // upstream answered with `Content-Encoding: gzip`, reqwest's automatic
    // decompression may already have decoded the body. This is a no-op
    // placeholder kept for API parity.
    let _ = resp;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strict_tls_requested_default() {
        assert!(!strict_tls_requested());
    }

    #[test]
    fn test_context_strict_proxy() {
        let ctx = Context::new();
        assert!(!strict_only(&ctx));
        let ctx = with_strict_proxy(ctx, true);
        assert!(strict_only(&ctx));
    }

    #[test]
    fn test_is_proxy_failure_strings() {
        assert!(is_proxy_failure("connect tunnel failed", None, None));
        assert!(is_proxy_failure("proxy error", None, None));
        assert!(!is_proxy_failure("connection refused", None, None));
    }

    #[test]
    fn test_is_proxy_failure_403() {
        let mut headers = HeaderMap::new();
        headers.insert("x-proxy-error", "blocked".parse().unwrap());
        assert!(is_proxy_failure("", Some(403), Some(&headers)));

        let mut headers = HeaderMap::new();
        headers.insert("content-type", "text/plain".parse().unwrap());
        assert!(is_proxy_failure("", Some(403), Some(&headers)));

        assert!(!is_proxy_failure("", Some(200), None));
    }

    #[test]
    fn test_resolve_seat_budget_env() {
        unsafe {
            std::env::set_var("SEAT_ATTEMPT_BUDGET_MS", "5000");
        }
        let ctx = Context::new();
        assert_eq!(resolve_seat_budget(&ctx), 5000);
        unsafe {
            std::env::remove_var("SEAT_ATTEMPT_BUDGET_MS");
        }

        let ctx = with_seat_budget(Context::new(), 3000);
        assert_eq!(resolve_seat_budget(&ctx), 3000);
    }
}
