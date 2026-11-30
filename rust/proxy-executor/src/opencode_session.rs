//! The Rust port of `internal/proxy/executor/opencode_session.go`.
//! opencodeSessionHint resolves the upstream session a free-lane request
//! travels with.
//!
//! The client's own session wins — BuildOpenCodeHeaders translates it into the
//! canonical descending form. Without one, every request would mint a fresh
//! upstream session, and the free tier accounts its quota per session: a fresh
//! id per request burns through that budget and surfaces as 429
//! FreeUsageLimitError with a growing retry-after, while the official CLI
//! reuses one long-lived session per conversation (decolua/9router
//! stableSessionId; dsh-our-free-model sessionForConversation). A hint-less
//! request therefore falls back to one stable session per connection,
//! recycled after an idle TTL.
//!
//! Keyed lanes keep their previous per-request behavior: their quota is
//! accounted per key, not per session.

use crate::Request;
use proxy_executor_core::executor::Context;
use proxy_http::{expire_stable_open_code_session, stable_open_code_session_id};

/// opencodeSessionHint resolves the upstream session a free-lane request
/// travels with.
pub fn opencode_session_hint(req: &Request, free: bool) -> String {
    if !free || !req.session_id.is_empty() {
        return req.session_id.clone();
    }
    let key = if req.connection_id.is_empty() {
        "opencode:default".to_string()
    } else {
        format!("opencode:conn:{}", req.connection_id)
    };
    stable_open_code_session_id(&key)
}

/// opencodeStableSessionKey reports the stable-session key a free-lane request
/// resolves to when the client sent no session of its own, or "" — the marker
/// that the upstream session is the router's to rotate when its budget is
/// spent. The free flag must be the same one passed to opencodeSessionHint:
/// a keyed lane's quota is accounted per key, so its session is never rotated.
pub fn opencode_stable_session_key(req: &Request, free: bool) -> String {
    if !free || !req.session_id.is_empty() {
        return String::new();
    }
    if !req.connection_id.is_empty() {
        return format!("opencode:conn:{}", req.connection_id);
    }
    "opencode:default".to_string()
}

/// rotateOpencodeStableSession builds the rotation hook forwardOpenCodeRotating
/// calls when the gate reports the stable session's budget spent: expire the
/// session that just failed and install a freshly minted one via install. A
/// nil key (a client-supplied session) yields a nil hook, so no rotation is
/// attempted. The expiry is conditional on failed so a rotation that loses a
/// race against an already-rotated request keeps the newer session instead of
/// discarding its fresh budget.
pub fn rotate_opencode_stable_session(
    stable_key: &str,
    failed: &str,
    install: Box<dyn Fn(String) + Send + Sync>,
) -> Option<Box<dyn Fn() + Send + Sync>> {
    if stable_key.is_empty() {
        return None;
    }
    let stable_key = stable_key.to_string();
    let failed = failed.to_string();
    Some(Box::new(move || {
        expire_stable_open_code_session(&stable_key, &failed);
        let fresh = stable_open_code_session_id(&stable_key);
        if fresh != failed {
            install(fresh);
        }
    }))
}

fn test_req(session_id: &str, connection_id: &str) -> Request {
    Request {
        ctx: Context::default(),
        client: reqwest::blocking::Client::new(),
        provider: "opencode".to_string(),
        api_key: String::new(),
        body: Vec::new(),
        is_stream: false,
        claude_client: false,
        translate_resp: false,
        connection_id: connection_id.to_string(),
        auth_type: String::new(),
        session_id: session_id.to_string(),
        conn_data: std::collections::HashMap::new(),
        leases: None,
        model_name: String::new(),
        endpoint: String::new(),
        tool_name_map: std::collections::HashMap::new(),
        upstream_claude: false,
        lift_reasoning_aliases: false,
        response_buf: None,
        start_time: std::time::SystemTime::UNIX_EPOCH,
        ttft: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_opencode_session_hint_with_client_session() {
        let req = test_req("client-ses-123", "");
        let result = opencode_session_hint(&req, true);
        assert_eq!(result, "client-ses-123");
    }

    #[test]
    fn test_opencode_session_hint_free_without_session_uses_stable() {
        let req = test_req("", "conn-1");
        let result = opencode_session_hint(&req, true);
        assert!(!result.is_empty());
        assert!(result.starts_with("ses_"));
    }

    #[test]
    fn test_opencode_session_hint_keyed_uses_client_session() {
        let req = test_req("client-ses", "conn-1");
        let result = opencode_session_hint(&req, false);
        assert_eq!(result, "client-ses");
    }

    #[test]
    fn test_opencode_stable_session_key() {
        let req = test_req("", "conn-1");
        let result = opencode_stable_session_key(&req, true);
        assert_eq!(result, "opencode:conn:conn-1");

        let req = test_req("", "");
        let result = opencode_stable_session_key(&req, true);
        assert_eq!(result, "opencode:default");

        let req = test_req("client-ses", "");
        let result = opencode_stable_session_key(&req, true);
        assert_eq!(result, "");
    }

    #[test]
    fn test_rotate_opencode_stable_session_empty_key() {
        let result = rotate_opencode_stable_session("", "failed", Box::new(|_| {}));
        assert!(result.is_none());
    }

    #[test]
    fn test_rotate_opencode_stable_session_with_key() {
        let stable_key = "opencode:default";
        let failed = "ses_000000000000000000000000000000";
        let hook = rotate_opencode_stable_session(stable_key, failed, Box::new(|_fresh| {}));
        assert!(hook.is_some());
        hook.unwrap()();
    }
}
