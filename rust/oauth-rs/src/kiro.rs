//! The Rust port of `internal/proxy/oauth/kiro.go`.
//! refreshKiro - AWS SSO OIDC and social token refresh for Kiro.

use serde_json::json;
use std::sync::Arc;

const KIRO_SOCIAL_UA: &str = "kiro-cli/1.0.0";
const KIRO_REGION_PATTERN: &str = r"^[a-z]{2}-[a-z]+-[0-9]+$";

/// Register Kiro refresher. Called from init.
pub fn register_kiro() {
    crate::refresher::register(
        "kiro",
        Arc::new(
            |_ctx, p: &crate::Params| -> Result<crate::TokenResult, String> {
                refresh_kiro(_ctx, p)
            },
        ),
    );
}

/// refreshKiro ports upstream refreshKiroToken:
/// AWS SSO OIDC device-code tokens refresh via the per-account clientId/clientSecret
/// against https://oidc.<region>.amazonaws.com/token (camelCase JSON contract);
/// Kiro social tokens refresh via the desktop refresh endpoint (upstream tokenUrl).
pub fn refresh_kiro(
    _ctx: &dyn std::any::Any,
    p: &crate::Params,
) -> Result<crate::TokenResult, String> {
    if p.refresh_token.is_empty() {
        return Err("kiro: refresh_token is required".to_string());
    }

    let client = &p.client;

    if let Some(psd) = p.provider_specific_data.get("clientId") {
        let empty_string = String::new();
        let client_secret = p
            .provider_specific_data
            .get("clientSecret")
            .unwrap_or(&empty_string);
        if !psd.is_empty() && !client_secret.is_empty() {
            return refresh_kiro_aws(
                client,
                &p.refresh_token,
                psd,
                client_secret,
                p.provider_specific_data
                    .get("region")
                    .unwrap_or(&empty_string),
            );
        }
    }
    refresh_kiro_social(client, &p.refresh_token)
}

/// refreshKiroAWS refreshes an AWS SSO OIDC token via the per-account client
/// credentials stored at login time (upstream kiro device branch).
fn refresh_kiro_aws(
    client: &reqwest::blocking::Client,
    refresh_token: &str,
    client_id: &str,
    client_secret: &str,
    region: &str,
) -> Result<crate::TokenResult, String> {
    let region = if region.is_empty() {
        "us-east-1"
    } else {
        region
    };

    let re = regex::Regex::new(KIRO_REGION_PATTERN)
        .map_err(|e| format!("kiro: regex compile: {}", e))?;
    if !re.is_match(region) {
        return Err(format!("kiro: invalid region {}", region));
    }

    let req_body = json!({
        "clientId": client_id,
        "clientSecret": client_secret,
        "refreshToken": refresh_token,
        "grantType": "refresh_token",
    });

    let resp = client
        .post(format!("https://oidc.{}.amazonaws.com/token", region))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&req_body)
        .send()
        .map_err(|e| format!("kiro: refresh request failed: {}", e))?;

    let status = resp.status().as_u16();
    let body = resp
        .bytes()
        .map_err(|e| format!("kiro: read refresh response: {}", e))?;

    if status != reqwest::StatusCode::OK.as_u16() {
        return Err(format!("kiro: {}", crate::standard::truncate_body(&body)));
    }

    let tokens: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| format!("kiro: parse refresh response: {}", e))?;

    let access_token = tokens
        .get("accessToken")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let refresh_token_out = tokens
        .get("refreshToken")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let expires_in = tokens
        .get("expiresIn")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    if access_token.is_empty() {
        return Err("kiro: empty access token in refresh response".to_string());
    }

    let out_refresh_token = if refresh_token_out.is_empty() {
        refresh_token.to_string()
    } else {
        refresh_token_out
    };

    Ok(crate::TokenResult {
        access_token,
        refresh_token: out_refresh_token,
        expires_in,
        scope: String::new(),
        project_id: String::new(),
        api_key: String::new(),
    })
}

/// refreshKiroSocial refreshes a Kiro social token via the desktop refresh
/// endpoint (upstream PROVIDERS.kiro.tokenUrl).
fn refresh_kiro_social(
    client: &reqwest::blocking::Client,
    refresh_token: &str,
) -> Result<crate::TokenResult, String> {
    let req_body = json!({"refreshToken": refresh_token});

    let resp = client
        .post("https://prod.us-east-1.auth.desktop.kiro.dev/refreshToken")
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", KIRO_SOCIAL_UA)
        .json(&req_body)
        .send()
        .map_err(|e| format!("kiro: social refresh request failed: {}", e))?;

    let status = resp.status().as_u16();
    let body = resp
        .bytes()
        .map_err(|e| format!("kiro: read social refresh response: {}", e))?;

    if status != reqwest::StatusCode::OK.as_u16() {
        return Err(format!(
            "kiro: social {}",
            crate::standard::truncate_body(&body)
        ));
    }

    let tokens: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| format!("kiro: parse social refresh response: {}", e))?;

    let access_token = tokens
        .get("accessToken")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let refresh_token_out = tokens
        .get("refreshToken")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let expires_in = tokens
        .get("expiresIn")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    if access_token.is_empty() {
        return Err("kiro: empty access token in social refresh response".to_string());
    }

    let out_refresh_token = if refresh_token_out.is_empty() {
        refresh_token.to_string()
    } else {
        refresh_token_out
    };

    Ok(crate::TokenResult {
        access_token,
        refresh_token: out_refresh_token,
        expires_in,
        scope: String::new(),
        project_id: String::new(),
        api_key: String::new(),
    })
}
