//! The Rust port of `internal/proxy/oauth/claude.go`.
//! refreshClaude - Anthropic Claude OAuth refresh (JSON body, not form-urlencoded).
use std::sync::Arc;

const CLAUDE_TOKEN_URL: &str = "https://api.anthropic.com/v1/oauth/token";
const CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

/// Register Claude refresher. Called from init.
pub fn register_claude() {
    crate::refresher::register(
        "claude",
        Arc::new(
            |_ctx, p: &crate::Params| -> Result<crate::TokenResult, String> {
                refresh_claude(_ctx, p)
            },
        ),
    );
}

/// refreshClaude refreshes an Anthropic Claude OAuth token.
/// Claude uses JSON body encoding for refresh (not form-urlencoded).
pub fn refresh_claude(
    _ctx: &dyn std::any::Any,
    p: &crate::Params,
) -> Result<crate::TokenResult, String> {
    let body = serde_json::json!({
        "grant_type": "refresh_token",
        "client_id": CLAUDE_CLIENT_ID,
        "refresh_token": p.refresh_token,
    });

    let json_body = serde_json::to_vec(&body).map_err(|e| format!("claude marshal: {}", e))?;

    let client = &p.client;

    let resp = client
        .post(CLAUDE_TOKEN_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .body(json_body)
        .send()
        .map_err(|e| format!("claude POST: {}", e))?;

    let status = resp.status().as_u16();
    let resp_body = resp
        .bytes()
        .map_err(|e| format!("claude read response: {}", e))?;

    if status != reqwest::StatusCode::OK.as_u16() {
        return Err(format!(
            "claude {}",
            crate::standard::truncate_body(&resp_body)
        ));
    }

    let result: serde_json::Value =
        serde_json::from_slice(&resp_body).map_err(|e| format!("claude parse: {}", e))?;

    let access_token = result
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let refresh_token = result
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let expires_in = result
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    let scope = result
        .get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if access_token.is_empty() {
        return Err("claude empty access token".to_string());
    }

    let ref_token = if refresh_token.is_empty() {
        p.refresh_token.clone()
    } else {
        refresh_token
    };

    Ok(crate::TokenResult {
        access_token,
        refresh_token: ref_token,
        expires_in,
        scope,
        project_id: String::new(),
        api_key: String::new(),
    })
}
