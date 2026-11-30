//! The Rust port of `internal/proxy/oauth/nous.go`.
//! refreshNous - Nous Research OAuth refresh with agent key minting.

use serde_json::json;
use std::sync::Arc;

const NOUS_TOKEN_URL: &str = "https://portal.nousresearch.com/api/oauth/token";
const NOUS_AGENT_KEY_URL: &str = "https://portal.nousresearch.com/api/oauth/agent-key";
const NOUS_CLIENT_ID: &str = "hermes-cli";

/// Register Nous refresher. Called from init.
pub fn register_nous() {
    crate::refresher::register(
        "nous",
        Arc::new(
            |_ctx, p: &crate::Params| -> Result<crate::TokenResult, String> {
                refresh_nous(_ctx, p)
            },
        ),
    );
}

/// refreshNous refreshes a Nous Research OAuth token.
pub fn refresh_nous(
    _ctx: &dyn std::any::Any,
    p: &crate::Params,
) -> Result<crate::TokenResult, String> {
    if p.refresh_token.is_empty() {
        return Err("missing refresh token".to_string());
    }

    let client = &p.client;

    let form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", &p.refresh_token),
        ("client_id", NOUS_CLIENT_ID),
    ];

    let resp = client
        .post(NOUS_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .header("x-nous-refresh-token", &p.refresh_token)
        .form(&form)
        .send()
        .map_err(|e| format!("nous token refresh failed: {}", e))?;

    let status = resp.status().as_u16();
    if status < reqwest::StatusCode::OK.as_u16()
        || status >= reqwest::StatusCode::BAD_REQUEST.as_u16()
    {
        let body = resp
            .bytes()
            .map_err(|e| format!("nous read body: {}", e))?
            .to_vec();
        let body_str = String::from_utf8_lossy(&body).to_string();
        return Err(format!(
            "nous token refresh returned {}: {}",
            status, body_str
        ));
    }

    let body_bytes = resp
        .bytes()
        .map_err(|e| format!("read Nous token response: {}", e))?;

    let token_data: serde_json::Value = serde_json::from_slice(&body_bytes)
        .map_err(|e| format!("decode Nous token response: {}", e))?;

    let access_token = token_data
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let refresh_token = token_data
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let expires_in = token_data
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    if access_token.is_empty() {
        return Err("nous token refresh returned no access_token".to_string());
    }

    let new_refresh_token = if refresh_token.is_empty() {
        p.refresh_token.clone()
    } else {
        refresh_token
    };
    let expires_in = if expires_in <= 0 { 3600 } else { expires_in };

    // Mint agent key with fallback to access token
    let agent_key = mint_nous_agent_key(client, &access_token);
    let api_key = if agent_key.is_empty() {
        access_token.clone()
    } else {
        agent_key
    };

    Ok(crate::TokenResult {
        access_token,
        refresh_token: new_refresh_token,
        expires_in,
        scope: String::new(),
        project_id: String::new(),
        api_key,
    })
}

/// mintNousAgentKey mints a Nous agent key using the access token.
pub fn mint_nous_agent_key(client: &reqwest::blocking::Client, access_token: &str) -> String {
    let payload = json!({"min_ttl_seconds": 7200});

    let resp = client
        .post(NOUS_AGENT_KEY_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("Authorization", format!("Bearer {}", access_token))
        .json(&payload)
        .send();

    let resp = match resp {
        Ok(r) => r,
        Err(_) => return String::new(),
    };

    if resp.status() < reqwest::StatusCode::OK || resp.status() >= reqwest::StatusCode::BAD_REQUEST
    {
        return String::new();
    }

    let out = match resp.bytes() {
        Ok(b) => b.to_vec(),
        Err(_) => return String::new(),
    };

    let data: serde_json::Value = match serde_json::from_slice(&out) {
        Ok(v) => v,
        Err(_) => return String::new(),
    };

    data.get("api_key")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}
