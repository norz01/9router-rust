//! The Rust port of `internal/proxy/oauth/standard.go`.
//! NewStandardRefresher, truncate_body, do_form_refresh.

//! NewStandardRefresher, truncate_body, do_form_refresh.
/// NewStandardRefresher creates a refresher for a standard OAuth2 refresh_token grant.
pub fn new_standard_refresher(
    token_url: &str,
    client_id: &str,
    client_secret: &str,
) -> Box<
    dyn Fn(&dyn std::any::Any, &crate::Params) -> Result<crate::TokenResult, String> + Send + Sync,
> {
    let token_url = token_url.to_string();
    let client_id = client_id.to_string();
    let client_secret = client_secret.to_string();

    Box::new(
        move |_ctx, p: &crate::Params| -> Result<crate::TokenResult, String> {
            do_form_refresh(
                _ctx,
                &p.client,
                &token_url,
                &client_id,
                if client_secret.is_empty() {
                    None
                } else {
                    Some(&client_secret)
                },
                &p.refresh_token,
            )
        },
    )
}

/// truncate_body caps an upstream body used in error messages so credentials
/// echoed back by a token endpoint cannot leak into logs.
pub fn truncate_body(b: &[u8]) -> String {
    if b.len() > 200 {
        return String::from_utf8_lossy(&b[..200]).to_string();
    }
    String::from_utf8_lossy(b).to_string()
}

/// do_form_refresh performs a standard form-urlencoded POST to a token endpoint
/// and returns the parsed TokenResult.
pub fn do_form_refresh(
    _ctx: &dyn std::any::Any,
    client: &reqwest::blocking::Client,
    token_url: &str,
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: &str,
) -> Result<crate::TokenResult, String> {
    // Build form-urlencoded body manually
    let mut body = format!(
        "grant_type=refresh_token&client_id={}&refresh_token={}",
        urlencoding::encode(client_id),
        urlencoding::encode(refresh_token)
    );
    if let Some(cs) = client_secret {
        body.push_str(&format!("&client_secret={}", urlencoding::encode(cs)));
    }

    let resp = client
        .post(token_url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(body)
        .send()
        .map_err(|e| format!("POST: {}", e))?;

    let status = resp.status().as_u16();
    let body = resp.bytes().map_err(|e| format!("read response: {}", e))?;

    if status != reqwest::StatusCode::OK.as_u16() {
        // Truncate the body so a token endpoint that echoes the request
        // (including refresh_token/client_secret) cannot leak it into logs.
        return Err(format!(
            "token refresh rejected with status {}: {}",
            status,
            truncate_body(&body)
        ));
    }

    let result: serde_json::Value =
        serde_json::from_slice(&body).map_err(|e| format!("parse response: {}", e))?;

    let access_token = result
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let refresh_token_out = result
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
        return Err("empty access token".to_string());
    }

    Ok(crate::TokenResult {
        access_token,
        refresh_token: refresh_token_out,
        expires_in,
        scope,
        project_id: String::new(),
        api_key: String::new(),
    })
}
