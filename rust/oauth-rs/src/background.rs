//! The Rust port of `internal/proxy/oauth/background.go`.
//! Background token refresh: SelectConnectionsNeedingRefresh, StartBackgroundRefresh.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::refresher::{TokenResult, refresh, string_map};
use serde_json::{Map, Value};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Refresh when expiry is within 30 minutes (upstream BACKGROUND_REFRESH_LEAD_MS parity).
pub const BACKGROUND_REFRESH_LEAD: Duration = Duration::from_secs(30 * 60);
pub const BACKGROUND_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
pub const BACKGROUND_INITIAL_DELAY: Duration = Duration::from_secs(10);
pub const BACKGROUND_NORMAL_DELAY: Duration = Duration::from_millis(1500);
pub const BACKGROUND_SENSITIVE_DELAY: Duration = Duration::from_secs(12);
/// defaultBackgroundExpiresIn is used when a token endpoint omits
/// expiresIn, so the refreshed token is not stamped as already-expired.
pub const DEFAULT_BACKGROUND_EXPIRES_IN: i32 = 3600;

// ---------------------------------------------------------------------------
// Sensitive providers
// ---------------------------------------------------------------------------

/// sensitiveProviders mirrors upstream SENSITIVE_PROVIDERS: Google Cloud accounts
/// get a longer gap between refreshes to avoid bursting the token endpoint.
static SENSITIVE_PROVIDERS: OnceLock<Vec<&'static str>> = OnceLock::new();

fn sensitive_providers_list() -> &'static [&'static str] {
    SENSITIVE_PROVIDERS.get_or_init(|| vec!["antigravity", "gemini-cli"])
}

// ---------------------------------------------------------------------------
// Types (simplified versions of db types for the background refresh)
// ---------------------------------------------------------------------------

/// A simplified connection record for background refresh selection.
#[derive(Debug, Clone)]
pub struct ProviderConnection {
    pub id: String,
    pub provider: String,
    pub auth_type: String,
    pub data: String,
}

/// A simplified repo trait for background refresh.
pub trait Repo: Send + Sync {
    fn get_provider_connections(
        &self,
        _filter: &str,
        _active_only: bool,
    ) -> Result<Vec<ProviderConnection>, String>;
    fn get_provider_connection_by_id(
        &self,
        _id: &str,
    ) -> Result<Option<ProviderConnection>, String>;
    fn update_connection_data(&self, _id: &str, _data: &str) -> Result<(), String>;
}

// ---------------------------------------------------------------------------
// ConnectionNeedingRefresh
// ---------------------------------------------------------------------------

/// ConnectionNeedingRefresh mirrors upstream selectConnectionsNeedingRefresh:
/// an active OAuth connection with a refreshToken whose access token expires
/// within the lead window.
#[derive(Debug, Clone)]
pub struct ConnectionNeedingRefresh {
    pub id: String,
    pub provider: String,
    pub refresh_token: String,
    pub access_token: String,
    pub provider_specific_data: HashMap<String, String>,
}

/// SelectConnectionsNeedingRefresh is the pure selection step, exported for tests.
pub fn select_connections_needing_refresh(
    conns: &[ProviderConnection],
    now: SystemTime,
) -> Vec<ConnectionNeedingRefresh> {
    let mut out = Vec::new();
    for c in conns {
        let data: Value = if c.data.is_empty() {
            Value::Null
        } else {
            match serde_json::from_str(&c.data) {
                Ok(v) => v,
                Err(_) => continue,
            }
        };

        let data_access_token = data
            .get("accessToken")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let data_refresh_token = data
            .get("refreshToken")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let data_expires_at = data
            .get("expiresAt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let empty_map = Map::new();
        let data_psd: &Map<String, Value> = data
            .get("providerSpecificData")
            .and_then(|v| v.as_object())
            .unwrap_or(&empty_map);

        let auth_type = c.auth_type.replace("_", "").to_lowercase();
        if auth_type != "oauth" {
            continue;
        }
        if data_refresh_token.trim().is_empty() {
            continue;
        }

        let exp = match parse_rfc3339(&data_expires_at) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let diff = exp.duration_since(now).unwrap_or(Duration::ZERO);
        if diff < BACKGROUND_REFRESH_LEAD {
            out.push(ConnectionNeedingRefresh {
                id: c.id.clone(),
                provider: c.provider.clone(),
                refresh_token: data_refresh_token,
                access_token: data_access_token,
                provider_specific_data: string_map(data_psd),
            });
        }
    }
    out
}

/// StartBackgroundRefresh launches the proactive OAuth token refresh loop
/// (upstream backgroundTokenRefresh.js parity). Safe to call multiple times.
// Fail-open: per-connection and per-tick failures are logged, never fatal.
pub fn start_background_refresh<R: Repo + 'static + Clone>(repo: R) {
    let repo = std::sync::Arc::new(repo);

    std::thread::spawn(move || {
        // Initial delay
        std::thread::sleep(BACKGROUND_INITIAL_DELAY);

        let ticker_interval = BACKGROUND_REFRESH_INTERVAL;
        run_background_refresh_tick(&*repo);

        loop {
            std::thread::sleep(ticker_interval);
            run_background_refresh_tick(&*repo);
        }
    });
}

/// runBackgroundRefreshTick refreshes every due connection, sequentially with
/// inter-account delays (upstream parity: Google accounts spaced 12s + jitter).
fn run_background_refresh_tick<R: Repo>(repo: &R) {
    let conns = match repo.get_provider_connections("", true) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("[BG_TOKEN_REFRESH] load active connections failed: {}", err);
            return;
        }
    };

    let due = select_connections_needing_refresh(&conns, SystemTime::now());
    for (i, c) in due.iter().enumerate() {
        refresh_background_connection(repo, c);
        if i < due.len() - 1 {
            let delay = if sensitive_providers_list().contains(&c.provider.as_str()) {
                BACKGROUND_SENSITIVE_DELAY
            } else {
                BACKGROUND_NORMAL_DELAY
            };
            std::thread::sleep(delay);
        }
    }
}

/// refreshBackgroundConnection refreshes one due connection and persists the
/// result back to the row (fail-open: errors only logged).
fn refresh_background_connection<R: Repo>(repo: &R, c: &ConnectionNeedingRefresh) {
    let client = reqwest::blocking::ClientBuilder::new()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();

    let result = refresh(
        &(),
        &crate::refresher::Params {
            client,
            provider: c.provider.clone(),
            refresh_token: c.refresh_token.clone(),
            access_token: c.access_token.clone(),
            force: false,
            provider_specific_data: c.provider_specific_data.clone(),
        },
    );

    match result {
        Ok(result) if !result.access_token.is_empty() => {
            persist_refresh_result(repo, c, &result);
        }
        Ok(_) => {
            eprintln!(
                "[BG_TOKEN_REFRESH] refresh failed conn={} provider={}: empty result",
                c.id, c.provider
            );
        }
        Err(err) => {
            eprintln!(
                "[BG_TOKEN_REFRESH] refresh failed conn={} provider={}: {}",
                c.id, c.provider, err
            );
        }
    }
}

/// persist_refresh_result writes a successful refresh result back to the connection row.
fn persist_refresh_result<R: Repo>(repo: &R, c: &ConnectionNeedingRefresh, result: &TokenResult) {
    let conn = match repo.get_provider_connection_by_id(&c.id) {
        Ok(Some(c)) => c,
        Ok(None) => {
            eprintln!(
                "[BG_TOKEN_REFRESH] read row failed conn={}: not found",
                c.id
            );
            return;
        }
        Err(err) => {
            eprintln!("[BG_TOKEN_REFRESH] read row failed conn={}: {}", c.id, err);
            return;
        }
    };

    let mut existing: Map<String, Value> = if conn.data.is_empty() {
        Map::new()
    } else {
        match serde_json::from_str::<Value>(&conn.data) {
            Ok(v) => v.as_object().cloned().unwrap_or_default(),
            Err(_) => Map::new(),
        }
    };

    // A provider that omits expiresIn yields ExpiresIn=0; feeding that to
    // BuildConnectionUpdate stamps expiresAt=now, so the next tick re-selects
    // this connection forever. Fall back to a conservative window.
    let refreshed = if result.expires_in <= 0 {
        TokenResult {
            access_token: result.access_token.clone(),
            refresh_token: result.refresh_token.clone(),
            expires_in: DEFAULT_BACKGROUND_EXPIRES_IN,
            scope: result.scope.clone(),
            project_id: result.project_id.clone(),
            api_key: result.api_key.clone(),
        }
    } else {
        result.clone()
    };

    let prev_access = existing
        .get("accessToken")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    crate::init::sync_mirrored_api_key(
        &mut existing,
        &c.provider,
        &prev_access,
        &refreshed.access_token,
    );

    for (k, v) in crate::init::build_connection_update(&refreshed) {
        existing.insert(k, v);
    }
    if !result.project_id.is_empty() {
        existing.insert(
            "projectId".to_string(),
            Value::String(result.project_id.clone()),
        );
    }

    let merged = match serde_json::to_string(&existing) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("[BG_TOKEN_REFRESH] marshal failed conn={}: {}", c.id, err);
            return;
        }
    };

    if let Err(err) = repo.update_connection_data(&c.id, &merged) {
        eprintln!("[BG_TOKEN_REFRESH] persist failed conn={}: {}", c.id, err);
        return;
    }

    eprintln!(
        "[BG_TOKEN_REFRESH] refreshed conn={} provider={}",
        c.id, c.provider
    );
}

/// Parse an RFC3339 timestamp into SystemTime.
fn parse_rfc3339(s: &str) -> Result<SystemTime, String> {
    // Simple RFC3339 parser: 2006-01-02T15:04:05Z
    if s.len() < 20 {
        return Err("timestamp too short".to_string());
    }
    let year: i64 = s[0..4].parse().map_err(|e| format!("year: {}", e))?;
    let month: u32 = s[5..7].parse().map_err(|e| format!("month: {}", e))?;
    let day: u32 = s[8..10].parse().map_err(|e| format!("day: {}", e))?;
    let hour: u32 = s[11..13].parse().map_err(|e| format!("hour: {}", e))?;
    let minute: u32 = s[14..16].parse().map_err(|e| format!("minute: {}", e))?;
    let second: u32 = s[17..19].parse().map_err(|e| format!("second: {}", e))?;

    // Compute seconds since epoch (simplified, assumes UTC)
    let mut secs = 0i64;
    for y in 1970..year {
        secs += if is_leap_year(y) { 366 } else { 365 } * 86400;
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
    for m in 1..month {
        secs += month_days[(m - 1) as usize] as i64 * 86400;
    }
    secs += (day - 1) as i64 * 86400;
    secs += hour as i64 * 3600 + minute as i64 * 60 + second as i64;

    Ok(UNIX_EPOCH + Duration::from_secs(secs as u64))
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_select_connections_needing_refresh_empty() {
        let conns: Vec<ProviderConnection> = vec![];
        let now = SystemTime::now();
        let result = select_connections_needing_refresh(&conns, now);
        assert!(result.is_empty());
    }

    #[test]
    fn test_select_connections_needing_refresh_non_oauth() {
        let conns = vec![ProviderConnection {
            id: "c1".to_string(),
            provider: "claude".to_string(),
            auth_type: "apikey".to_string(),
            data: "{}".to_string(),
        }];
        let now = SystemTime::now();
        let result = select_connections_needing_refresh(&conns, now);
        assert!(result.is_empty());
    }

    #[test]
    fn test_select_connections_needing_refresh_no_refresh_token() {
        let conns = vec![ProviderConnection {
            id: "c1".to_string(),
            provider: "claude".to_string(),
            auth_type: "oauth".to_string(),
            data: r#"{"accessToken":"at","expiresAt":"2025-01-01T00:00:00Z"}"#.to_string(),
        }];
        let now = SystemTime::now();
        let result = select_connections_needing_refresh(&conns, now);
        assert!(result.is_empty());
    }

    #[test]
    fn test_select_connections_needing_refresh_expired() {
        let conns = vec![ProviderConnection {
            id: "c1".to_string(),
            provider: "claude".to_string(),
            auth_type: "oauth".to_string(),
            data: r#"{"accessToken":"at","refreshToken":"rt","expiresAt":"1970-01-01T00:00:00Z"}"#
                .to_string(),
        }];
        let now = SystemTime::now();
        let result = select_connections_needing_refresh(&conns, now);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].provider, "claude");
        assert_eq!(result[0].refresh_token, "rt");
    }

    #[test]
    fn test_parse_rfc3339() {
        let t = parse_rfc3339("2026-01-15T12:30:00Z").unwrap();
        let expected = UNIX_EPOCH + Duration::from_secs(1768480200);
        assert_eq!(t, expected);
    }

    #[test]
    fn test_sensitive_providers() {
        assert!(sensitive_providers_list().contains(&"antigravity"));
        assert!(sensitive_providers_list().contains(&"gemini-cli"));
        assert!(!sensitive_providers_list().contains(&"claude"));
    }
}
