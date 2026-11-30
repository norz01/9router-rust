//! The Rust port of `internal/proxy/oauth/zcode.go`.
//! RefreshZcode - ZCode plan JWT refresh using stored device-flow refresh token.

const ZCODE_OAUTH_BASE: &str = "https://zcode.z.ai";

use std::sync::Arc;

/// Register Zcode refresher. Called from init.
pub fn register_zcode() {
    crate::refresher::register(
        "zcode",
        Arc::new(
            |_ctx, p: &crate::Params| -> Result<crate::TokenResult, String> {
                refresh_zcode(_ctx, p)
            },
        ),
    );
}

/// RefreshZcode refreshes a ZCode plan JWT using the stored device-flow refresh
/// token.
pub fn refresh_zcode(
    _ctx: &dyn std::any::Any,
    p: &crate::Params,
) -> Result<crate::TokenResult, String> {
    refresh_zcode_jwt(_ctx, p, ZCODE_OAUTH_BASE)
}

pub fn refresh_zcode_jwt(
    _ctx: &dyn std::any::Any,
    p: &crate::Params,
    oauth_base: &str,
) -> Result<crate::TokenResult, String> {
    let oauth_base = if oauth_base.is_empty() {
        ZCODE_OAUTH_BASE
    } else {
        oauth_base
    };
    let rt = p.refresh_token.trim();
    if rt.is_empty() {
        return Err("zcode: no refresh token stored; re-login via the dashboard".to_string());
    }

    let token_url = format!("{}/api/v1/oauth/token", oauth_base.trim_end_matches('/'));

    let payload = serde_json::json!({
        "provider": "zai",
        "grant_type": "refresh_token",
        "refresh_token": rt,
    });

    let client = p.client.clone();

    let resp = client
        .post(&token_url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .body(
            serde_json::to_vec(&payload)
                .map_err(|e| format!("zcode: marshal refresh request: {}", e))?,
        )
        .send()
        .map_err(|e| format!("zcode: refresh request failed: {}", e))?;

    let resp_status = resp.status().as_u16();
    let body = resp
        .bytes()
        .map_err(|e| format!("zcode: read response: {}", e))?
        .to_vec();

    let out: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return Err(format!(
                "zcode: refresh rejected (re-login required): status={} body={}",
                resp_status,
                first_n(String::from_utf8_lossy(&body).as_ref(), 300)
            ));
        }
    };

    let data = match out.get("data") {
        Some(d) => d,
        None => {
            return Err(format!(
                "zcode: refresh rejected (re-login required): status={} body={}",
                resp_status,
                first_n(String::from_utf8_lossy(&body).as_ref(), 300)
            ));
        }
    };

    let jwt = data
        .get("token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if jwt.is_empty() {
        return Err("zcode: refresh response missing plan JWT".to_string());
    }

    let (new_access, new_refresh) = if let Some(zai) = data.get("zai") {
        (
            zai.get("access_token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            zai.get("refresh_token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        )
    } else if let Some(bigmodel) = data.get("bigmodel") {
        (
            bigmodel
                .get("access_token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            bigmodel
                .get("refresh_token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        )
    } else {
        (String::new(), String::new())
    };

    let new_refresh = if new_refresh.is_empty() {
        rt.to_string()
    } else {
        new_refresh
    };

    // The plan JWT carries no exp claim, so there is nothing to schedule from:
    // a token ends when the account's token_version is bumped (a re-login), and
    // that surfaces as a 401 on the next request. Report no expiry rather than
    // inventing one, so the refresher never re-runs a grant that cannot work.
    Ok(crate::TokenResult {
        access_token: jwt,
        refresh_token: new_refresh,
        expires_in: 0,
        scope: new_access,
        project_id: String::new(),
        api_key: String::new(),
    })
}

pub fn first_n(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}…", &s[..n])
    }
}
