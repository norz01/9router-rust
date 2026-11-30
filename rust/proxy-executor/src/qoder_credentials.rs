//! The Rust port of `internal/proxy/executor/qoder_credentials.go`.
//! Qoder credential helpers — port of open-sse/shared/qoder/cosy.js
//! (isQoderPat, resolveQoderCredentials, exchangeJobToken) and the userinfo
//! lookup upstream uses to recover a job token's user id.
//!
//! A Personal Access Token (pt-…) is stored on the connection like any other
//! credential but cannot sign COSY requests, so both the dashboard's model list
//! and chat have to exchange it first. The exchange is a plain JSON POST, not
//! COSY-signed.

use std::time::Duration;

/// QoderDoer performs one outbound request and returns its status plus a
/// truncated body.
//
// It exists so the dashboard can route these calls through its own probe seam
// (which honours a connection's proxy-bound client and is stubbed in tests)
// while chat routes them through the proxied transport. One implementation of
// the exchange, two transports.
pub type QoderDoer = Box<
    dyn Fn(
            &std::collections::HashMap<String, String>,
            &str,
            &str,
            &std::collections::HashMap<String, String>,
            &[u8],
        ) -> (i32, Vec<u8>, Result<(), String>)
        + Send
        + Sync,
>;

/// qoderCredentialTimeout bounds one credential exchange when no doer supplies
/// its own deadline.
pub const QODER_CREDENTIAL_TIMEOUT: Duration = Duration::from_secs(20);

/// qoderProbeUserAgent is what the official CLI announces. Qoder's WAF answers a
/// default Go User-Agent with a bare 403.
pub const QODER_PROBE_USER_AGENT: &str = "qodercli/1.0.0";

/// qoderUserInfoResponse is the subset of /api/v1/userinfo that matters here.
/// Qoder has shipped more than one spelling of the id field.
#[derive(Debug, serde::Deserialize)]
pub struct QoderUserInfoResponse {
    pub id: Option<String>,
    #[serde(alias = "userId")]
    pub user_id_primary: Option<String>,
    #[serde(alias = "user_id")]
    pub user_id_alt: Option<String>,
}

/// ExchangeQoderJobToken trades a Personal Access Token for a short-lived job
/// token (jt-…).
pub fn exchange_qoder_job_token(
    ctx: &std::collections::HashMap<String, String>,
    do_: &QoderDoer,
    exchange_url: &str,
    pat: &str,
) -> Result<String, String> {
    let _ = ctx;
    let payload = serde_json::to_vec(&serde_json::json!({"personal_token": pat}))
        .map_err(|e| format!("qoder PAT exchange: {}", e))?;
    let mut headers = std::collections::HashMap::new();
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    headers.insert("Accept".to_string(), "application/json".to_string());
    headers.insert("User-Agent".to_string(), QODER_PROBE_USER_AGENT.to_string());
    headers.insert("Cosy-Version".to_string(), "1.0.0".to_string());
    headers.insert("Cosy-ClientType".to_string(), "5".to_string());
    let (status, body, err) = do_(ctx, "POST", exchange_url, &headers, &payload);
    if let Err(e) = err {
        return Err(format!("qoder PAT exchange failed: {}", e));
    }
    if !(200..300).contains(&status) {
        return Err(format!(
            "qoder PAT exchange failed: {} {}",
            status,
            qoder_truncate(&String::from_utf8_lossy(&body), 200)
        ));
    }
    let out: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|_| "qoder PAT exchange returned non-JSON".to_string())?;
    let token = out.get("token").and_then(|v| v.as_str()).unwrap_or("");
    if token.trim().is_empty() {
        return Err("qoder PAT exchange returned no job token".to_string());
    }
    Ok(token.to_string())
}

/// FetchQoderUserID resolves the userId a job token belongs to. Best-effort, as
/// upstream: it returns "" on any failure and the caller falls back to the id
/// already stored on the connection.
pub fn fetch_qoder_user_id(
    ctx: &std::collections::HashMap<String, String>,
    do_: &QoderDoer,
    userinfo_url: &str,
    job_token: &str,
) -> String {
    let _ = ctx;
    let mut headers = std::collections::HashMap::new();
    headers.insert("Authorization".to_string(), format!("Bearer {}", job_token));
    headers.insert("Accept".to_string(), "application/json".to_string());
    headers.insert("User-Agent".to_string(), QODER_PROBE_USER_AGENT.to_string());
    let (status, body, err) = do_(ctx, "GET", userinfo_url, &headers, &[]);
    if err.is_err() || !(200..300).contains(&status) {
        return String::new();
    }
    let out: QoderUserInfoResponse = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return String::new(),
    };
    for candidate in [out.id, out.user_id_primary, out.user_id_alt] {
        if let Some(trimmed) = candidate.map(|s| s.trim().to_string()) {
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    String::new()
}

/// qoderTruncate truncates a string to maxLen bytes for error messages.
fn qoder_truncate(s: &str, max_len: usize) -> String {
    if s.len() <= max_len {
        return s.to_string();
    }
    s[..max_len].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_qoder_truncate() {
        assert_eq!(qoder_truncate("hello", 10), "hello");
        assert_eq!(qoder_truncate("hello world", 5), "hello");
        assert_eq!(qoder_truncate("", 5), "");
    }

    #[test]
    fn test_fetch_qoder_user_id_id_field() {
        let doer: QoderDoer = Box::new(|_ctx, _method, _url, _headers, _body| {
            (200, br#"{"id":"user-123"}"#.to_vec(), Ok(()))
        });
        let result = fetch_qoder_user_id(
            &std::collections::HashMap::new(),
            &doer,
            "http://example.com/userinfo",
            "jt-abc",
        );
        assert_eq!(result, "user-123");
    }

    #[test]
    fn test_fetch_qoder_user_id_userid_field() {
        let doer: QoderDoer = Box::new(|_ctx, _method, _url, _headers, _body| {
            (200, br#"{"userId":"user-456"}"#.to_vec(), Ok(()))
        });
        let result = fetch_qoder_user_id(
            &std::collections::HashMap::new(),
            &doer,
            "http://example.com/userinfo",
            "jt-abc",
        );
        assert_eq!(result, "user-456");
    }

    #[test]
    fn test_fetch_qoder_user_id_userid_alt_field() {
        let doer: QoderDoer = Box::new(|_ctx, _method, _url, _headers, _body| {
            (200, br#"{"user_id":"user-789"}"#.to_vec(), Ok(()))
        });
        let result = fetch_qoder_user_id(
            &std::collections::HashMap::new(),
            &doer,
            "http://example.com/userinfo",
            "jt-abc",
        );
        assert_eq!(result, "user-789");
    }

    #[test]
    fn test_fetch_qoder_user_id_error() {
        let doer: QoderDoer =
            Box::new(|_ctx, _method, _url, _headers, _body| (500, b"".to_vec(), Ok(())));
        let result = fetch_qoder_user_id(
            &std::collections::HashMap::new(),
            &doer,
            "http://example.com/userinfo",
            "jt-abc",
        );
        assert_eq!(result, "");
    }

    #[test]
    fn test_exchange_qoder_job_token() {
        let doer: QoderDoer = Box::new(|_ctx, _method, _url, _headers, body| {
            let _ = body;
            (200, br#"{"token":"jt-abc123"}"#.to_vec(), Ok(()))
        });
        let result = exchange_qoder_job_token(
            &std::collections::HashMap::new(),
            &doer,
            "http://example.com/exchange",
            "pt-secret",
        );
        assert_eq!(result, Ok("jt-abc123".to_string()));
    }

    #[test]
    fn test_exchange_qoder_job_token_non_json() {
        let doer: QoderDoer =
            Box::new(|_ctx, _method, _url, _headers, _body| (200, b"not json".to_vec(), Ok(())));
        let result = exchange_qoder_job_token(
            &std::collections::HashMap::new(),
            &doer,
            "http://example.com/exchange",
            "pt-secret",
        );
        assert!(result.is_err());
    }
}
