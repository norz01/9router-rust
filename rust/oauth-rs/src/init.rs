//! The Rust port of `internal/proxy/oauth/init.go`.
//! RegisterAll, accessTokenOnlyProviders, IsAccessTokenOnlyProvider,
//! SyncMirroredAPIKey, BuildConnectionUpdate.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::refresher::TokenResult;

/// RegisterAll registers all built-in OAuth refreshers.
/// Standard OAuth2 providers (with client_id + token_url) are registered from KnownOAuthConfigs.
pub fn register_all() {
    for (name, cfg) in known_oauth_configs() {
        if cfg.client_id.is_empty() || cfg.token_url.is_empty() {
            continue;
        }
        // Skip providers that have their own custom refresher
        if crate::refresher::get(name.as_str()).is_some() {
            continue;
        }
        crate::refresher::register(
            name.as_str(),
            Arc::new(crate::standard::new_standard_refresher(
                &cfg.token_url,
                &cfg.client_id,
                &cfg.client_secret,
            )),
        );
    }
}

/// accessTokenOnlyProviders authenticate with the OAuth access token alone.
/// Their login handlers also copy that token into apiKey, so a stored apiKey is
/// never an independent credential there — only a copy that can go stale.
static ACCESS_TOKEN_ONLY_PROVIDERS: std::sync::OnceLock<Vec<&'static str>> =
    std::sync::OnceLock::new();

fn access_token_only_providers_list() -> &'static [&'static str] {
    ACCESS_TOKEN_ONLY_PROVIDERS.get_or_init(|| vec!["antigravity", "gemini-cli"])
}

/// IsAccessTokenOnlyProvider reports whether a provider's apiKey field is only
/// a mirror of its OAuth access token.
pub fn is_access_token_only_provider(provider: &str) -> bool {
    access_token_only_providers_list().contains(&provider)
}

/// SyncMirroredAPIKey keeps a connection's apiKey in step with a refreshed
/// access token when apiKey is just a copy of it. Login handlers write the
/// first access token into both fields; a refresh that rotates only
/// accessToken left every reader that prefers apiKey (extractAPIKey) sending
/// the stale token, so each request answered 401 and forced another refresh.
//
// An apiKey that differs from the previous access token is an independent
/// credential (iflow's HMAC platform key, a Kiro api_key connection) and is
// left alone — except on access-token-only providers, where it can only be a
// stale copy and is overwritten so rows that already drifted heal themselves.
//
// Call it before the new accessToken is written: prevAccess is the value the
// row held until now.
pub fn sync_mirrored_api_key(
    existing: &mut serde_json::Map<String, serde_json::Value>,
    provider: &str,
    prev_access: &str,
    new_access: &str,
) {
    if existing.is_empty() || new_access.is_empty() {
        return;
    }
    let api_key = existing
        .get("apiKey")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if api_key.is_empty() || api_key == new_access {
        return;
    }
    if api_key == prev_access || is_access_token_only_provider(provider) {
        existing.insert(
            "apiKey".to_string(),
            serde_json::Value::String(new_access.to_string()),
        );
    }
}

/// BuildConnectionUpdate builds a DB update map from a refresh result.
pub fn build_connection_update(result: &TokenResult) -> serde_json::Map<String, serde_json::Value> {
    let expires_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        + result.expires_in as u64;
    // Convert to RFC3339
    let expires_at_rfc3339 = format_rfc3339(expires_at);

    let mut m = serde_json::Map::new();
    m.insert(
        "accessToken".to_string(),
        serde_json::Value::String(result.access_token.clone()),
    );
    m.insert(
        "expiresAt".to_string(),
        serde_json::Value::String(expires_at_rfc3339),
    );
    if !result.refresh_token.is_empty() {
        m.insert(
            "refreshToken".to_string(),
            serde_json::Value::String(result.refresh_token.clone()),
        );
    }
    m
}

/// KnownOAuthConfigs maps provider IDs to their OAuth client configuration.
#[derive(Clone)]
pub struct OAuthClientConfig {
    pub client_id: String,
    pub client_secret: String,
    pub token_url: String,
}

fn known_oauth_configs() -> Vec<(String, OAuthClientConfig)> {
    vec![
        (
            "antigravity".to_string(),
            OAuthClientConfig {
                client_id: env_or(
                    "ANTIGRAVITY_OAUTH_CLIENT_ID",
                    "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com",
                ),
                client_secret: env_or(
                    "ANTIGRAVITY_OAUTH_CLIENT_SECRET",
                    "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",
                ),
                token_url: "https://oauth2.googleapis.com/token".to_string(),
            },
        ),
        (
            "xai".to_string(),
            OAuthClientConfig {
                client_id: env_or(
                    "XAI_OAUTH_CLIENT_ID",
                    "b1a00492-073a-47ea-816f-4c329264a828",
                ),
                client_secret: env_or("XAI_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://auth.x.ai/oauth2/token".to_string(),
            },
        ),
        (
            "codex".to_string(),
            OAuthClientConfig {
                client_id: env_or("CODEX_OAUTH_CLIENT_ID", "app_EMoamEEZ73f0CkXaXp7hrann"),
                client_secret: env_or("CODEX_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://auth.openai.com/oauth/token".to_string(),
            },
        ),
        (
            "github".to_string(),
            OAuthClientConfig {
                client_id: env_or("GITHUB_OAUTH_CLIENT_ID", "Iv1.b507a08c87ecfe98"),
                client_secret: env_or("GITHUB_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://github.com/login/oauth/access_token".to_string(),
            },
        ),
        (
            "iflow".to_string(),
            OAuthClientConfig {
                client_id: env_or("IFLOW_OAUTH_CLIENT_ID", "10009311001"),
                client_secret: env_or(
                    "IFLOW_OAUTH_CLIENT_SECRET",
                    "4Z3YjXycVsQvyGF1etiNlIBB4RsqSDtW",
                ),
                token_url: "https://iflow.cn/oauth/token".to_string(),
            },
        ),
        (
            "gemini-cli".to_string(),
            OAuthClientConfig {
                client_id: env_or(
                    "GEMINI_CLI_OAUTH_CLIENT_ID",
                    "681255809395-oo8ft2oprdrnp9e3aqf6av3hmdib135j.apps.googleusercontent.com",
                ),
                client_secret: env_or(
                    "GEMINI_CLI_OAUTH_CLIENT_SECRET",
                    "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",
                ),
                token_url: "https://oauth2.googleapis.com/token".to_string(),
            },
        ),
        (
            "kimi-coding".to_string(),
            OAuthClientConfig {
                client_id: env_or("KIMI_CODING_OAUTH_CLIENT_ID", ""),
                client_secret: env_or("KIMI_CODING_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://auth.kimi.com/api/oauth/token".to_string(),
            },
        ),
        (
            "qoder".to_string(),
            OAuthClientConfig {
                client_id: env_or("QODER_OAUTH_CLIENT_ID", ""),
                client_secret: env_or("QODER_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://center.qoder.sh/algo/api/v3/user/refresh_token".to_string(),
            },
        ),
        (
            "qoder-cn".to_string(),
            OAuthClientConfig {
                client_id: env_or("QODER_CN_OAUTH_CLIENT_ID", ""),
                client_secret: env_or("QODER_CN_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://gateway.qoder.com.cn/algo/api/v3/user/refresh_token"
                    .to_string(),
            },
        ),
        (
            "codebuddy-cn".to_string(),
            OAuthClientConfig {
                client_id: env_or("CODEBUDDY_CN_OAUTH_CLIENT_ID", ""),
                client_secret: env_or("CODEBUDDY_CN_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://copilot.tencent.com/v2/plugin/auth/token/refresh".to_string(),
            },
        ),
        (
            "codebuddy-intl".to_string(),
            OAuthClientConfig {
                client_id: env_or("CODEBUDDY_INTL_OAUTH_CLIENT_ID", ""),
                client_secret: env_or("CODEBUDDY_INTL_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://copilot.tencent.com/v2/plugin/auth/token/refresh".to_string(),
            },
        ),
        (
            "cline".to_string(),
            OAuthClientConfig {
                client_id: env_or("CLINE_OAUTH_CLIENT_ID", ""),
                client_secret: env_or("CLINE_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://api.cline.bot/api/v1/auth/refresh".to_string(),
            },
        ),
        (
            "clinepass".to_string(),
            OAuthClientConfig {
                client_id: env_or("CLINE_OAUTH_CLIENT_ID", ""),
                client_secret: env_or("CLINE_OAUTH_CLIENT_SECRET", ""),
                token_url: "https://api.cline.bot/api/v1/auth/refresh".to_string(),
            },
        ),
    ]
}

fn env_or(key: &str, fallback: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| fallback.to_string())
}

fn format_rfc3339(secs_since_epoch: u64) -> String {
    let days = secs_since_epoch / 86400;
    let secs_of_day = secs_since_epoch % 86400;
    let mut year = 1970i64;
    let mut remaining_days = days;
    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if remaining_days < days_in_year {
            break;
        }
        remaining_days -= days_in_year;
        year += 1;
    }
    let month_days = [
        31,
        if is_leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 1u64;
    for &md in &month_days {
        if remaining_days < md {
            break;
        }
        remaining_days -= md;
        month += 1;
    }
    let day = remaining_days + 1;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, minute, second
    )
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_access_token_only_provider() {
        assert!(is_access_token_only_provider("antigravity"));
        assert!(is_access_token_only_provider("gemini-cli"));
        assert!(!is_access_token_only_provider("claude"));
        assert!(!is_access_token_only_provider("xai"));
    }

    #[test]
    fn test_build_connection_update() {
        let result = TokenResult {
            access_token: "at-123".to_string(),
            refresh_token: "rt-456".to_string(),
            expires_in: 3600,
            scope: "read".to_string(),
            project_id: String::new(),
            api_key: String::new(),
        };
        let update = build_connection_update(&result);
        assert_eq!(
            update.get("accessToken").and_then(|v| v.as_str()),
            Some("at-123")
        );
        assert_eq!(
            update.get("refreshToken").and_then(|v| v.as_str()),
            Some("rt-456")
        );
        assert!(update.get("expiresAt").is_some());
    }

    #[test]
    fn test_sync_mirrored_api_key_same() {
        let mut existing = serde_json::Map::new();
        existing.insert(
            "apiKey".to_string(),
            serde_json::Value::String("old-token".to_string()),
        );
        sync_mirrored_api_key(&mut existing, "claude", "old-token", "new-token");
        // apiKey == prevAccess, so it should be updated
        assert_eq!(
            existing.get("apiKey").and_then(|v| v.as_str()),
            Some("new-token")
        );
    }

    #[test]
    fn test_sync_mirrored_api_key_access_token_only() {
        let mut existing = serde_json::Map::new();
        existing.insert(
            "apiKey".to_string(),
            serde_json::Value::String("stale-token".to_string()),
        );
        sync_mirrored_api_key(&mut existing, "antigravity", "old-token", "new-token");
        // access token only provider, apiKey is stale copy, should be updated
        assert_eq!(
            existing.get("apiKey").and_then(|v| v.as_str()),
            Some("new-token")
        );
    }

    #[test]
    fn test_sync_mirrored_api_key_independent() {
        let mut existing = serde_json::Map::new();
        existing.insert(
            "apiKey".to_string(),
            serde_json::Value::String("independent-key".to_string()),
        );
        sync_mirrored_api_key(&mut existing, "claude", "old-token", "new-token");
        // apiKey != prevAccess and not access-token-only, should be left alone
        assert_eq!(
            existing.get("apiKey").and_then(|v| v.as_str()),
            Some("independent-key")
        );
    }
}
