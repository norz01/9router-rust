//! The Rust port of `internal/middleware/auth.go`.
//! API key authentication middleware.

use axum::http::{HeaderMap, Request, StatusCode};
use db_rs::Repo;
use handlerutil_rs::write_json_error;
use keikey_rs::{default_auth_cache, lookup_hash, verify};
use models_rs::APIKey;
use std::time::SystemTime;

/// ExtractApiKey extracts the client API key from request headers/path.
pub fn extract_api_key(headers: &HeaderMap, _path: &str) -> String {
    // 1. Try Authorization header
    if let Some(auth_header) = headers.get("authorization") {
        if let Ok(auth_str) = auth_header.to_str() {
            let parts: Vec<&str> = auth_str.splitn(2, ' ').collect();
            if parts.len() == 2 && parts[0].to_lowercase() == "bearer" {
                return parts[1].trim().to_string();
            }
        }
    }

    // 2. Try custom X-API-Key header
    if let Some(x_api_key) = headers.get("x-api-key") {
        if let Ok(key_str) = x_api_key.to_str() {
            if !key_str.is_empty() {
                return key_str.trim().to_string();
            }
        }
    }

    String::new()
}

/// Extracts API key from query string for SSE endpoints.
pub fn extract_api_key_from_query(query: &str) -> String {
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if (k == "key" || k == "apiKey") && !v.is_empty() {
            return v.to_string();
        }
    }
    String::new()
}

/// RequireApiKey authenticates a request using a client API key.
/// Returns Ok(Request) with the API key injected into extensions, or
/// Err(Response) with a 401/500 error.
pub fn require_api_key(
    repo: &Repo,
    req: Request<()>,
) -> Result<Request<()>, axum::http::Response<Vec<u8>>> {
    let api_key_string = extract_api_key(req.headers(), req.uri().path());
    if api_key_string.is_empty() {
        return Err(write_json_error_response(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Provide an API key via Authorization: Bearer <key> header or ?key=<key> query parameter.",
        ));
    }

    let lookup = lookup_hash(&api_key_string);
    let api_key_obj = resolve_api_key(repo, &lookup, &api_key_string).map_err(|err| {
        eprintln!("auth: DB lookup error: {err}");
        write_json_error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
    })?;
    let Some(api_key_obj) = api_key_obj else {
        return Err(write_json_error_response(
            StatusCode::UNAUTHORIZED,
            "Invalid API key.",
        ));
    };

    if !verify_api_key(&api_key_string, &api_key_obj) {
        return Err(write_json_error_response(
            StatusCode::UNAUTHORIZED,
            "Invalid API key.",
        ));
    }

    // Only a verified key enters the cache, and only for 5s.
    if !lookup.is_empty() {
        default_auth_cache().set(&lookup, std::sync::Arc::new(api_key_obj.clone()));
    }

    if api_key_obj.is_active != 1 {
        return Err(write_json_error_response(
            StatusCode::UNAUTHORIZED,
            "Invalid or inactive API key.",
        ));
    }

    // F-14: Check key expiry
    if let Some(ref expires_at) = api_key_obj.expires_at {
        if !expires_at.is_empty() {
            if let Ok(expires) = parse_rfc3339(expires_at) {
                if SystemTime::now() > expires {
                    return Err(write_json_error_response(
                        StatusCode::UNAUTHORIZED,
                        "API key expired.",
                    ));
                }
            }
        }
    }

    // F-14 usage accounting. Best-effort.
    if !api_key_obj.id.is_empty() {
        if let Err(uerr) = repo.update_api_key_usage(&api_key_obj.id) {
            eprintln!(
                "auth: api key usage update failed: key={} error={uerr}",
                api_key_obj.id
            );
        }
    }

    // Inject API Key info into request extensions.
    let mut ext = req.extensions().clone();
    ext.insert(api_key_obj);

    let (mut parts, body) = req.into_parts();
    parts.extensions = ext;
    let new_req = Request::from_parts(parts, body);

    Ok(new_req)
}

/// resolve_api_key finds the row for an incoming key.
fn resolve_api_key(repo: &Repo, lookup: &str, plaintext: &str) -> db_rs::Result<Option<APIKey>> {
    let cache = default_auth_cache();
    if !lookup.is_empty() {
        if let Some(cached) = cache.get(lookup) {
            if let Some(key_obj) = cached.downcast_ref::<APIKey>() {
                return Ok(Some(key_obj.clone()));
            }
        }
    }
    match repo.get_api_key_by_key(plaintext) {
        Ok(Some(api_key)) => Ok(Some(api_key)),
        Ok(None) => repo.find_api_key_by_lookup(lookup),
        Err(err) => Err(err),
    }
}

/// verify_api_key checks the secret against the row.
fn verify_api_key(plaintext: &str, api_key: &APIKey) -> bool {
    if api_key.key_hash.is_none() || api_key.key_hash.as_deref() == Some("") {
        return true;
    }
    api_key
        .key_hash
        .as_deref()
        .is_some_and(|hash| verify(plaintext, hash))
}

/// GetAuthenticatedApiKey retrieves the authenticated APIKey object from the
/// request extensions.
pub fn get_authenticated_api_key_extensions(ext: &axum::http::Extensions) -> Option<APIKey> {
    ext.get::<APIKey>().cloned()
}

/// Parse an RFC3339 timestamp to a SystemTime.
fn parse_rfc3339(s: &str) -> std::io::Result<SystemTime> {
    let s = s.trim_end_matches('Z');
    let parts: Vec<&str> = s.splitn(2, 'T').collect();
    if parts.len() != 2 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bad timestamp",
        ));
    }
    let date_part = parts[0];
    let time_part = parts[1];
    let date_parts: Vec<&str> = date_part.split('-').collect();
    if date_parts.len() != 3 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bad date",
        ));
    }
    let year: i64 = date_parts[0]
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad year"))?;
    let month: u32 = date_parts[1]
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad month"))?;
    let day: u32 = date_parts[2]
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad day"))?;
    let time_parts: Vec<&str> = time_part.split(':').collect();
    if time_parts.len() < 3 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bad time",
        ));
    }
    let hour: u32 = time_parts[0]
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad hour"))?;
    let minute: u32 = time_parts[1]
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad minute"))?;
    let second: u32 = time_parts[2]
        .split('.')
        .next()
        .unwrap_or(time_parts[2])
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad second"))?;

    let mut days = 0i64;
    for y in 1970..year {
        days += if is_leap_year(y) { 366 } else { 365 };
    }
    let month_days = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    for m in 1..month {
        days += month_days[(m - 1) as usize] as i64;
        if m == 2 && is_leap_year(year) {
            days += 1;
        }
    }
    days += (day - 1) as i64;

    let secs = days * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64;
    Ok(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs as u64))
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Writes a JSON error response.
fn write_json_error_response(status: StatusCode, message: &str) -> axum::http::Response<Vec<u8>> {
    let mut body = String::new();
    write_json_error(&mut body, status.as_u16(), message, "application/json");
    axum::http::Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(body.into_bytes())
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_api_key_bearer() {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer sk-abc123".parse().unwrap());
        assert_eq!(extract_api_key(&headers, "/api/chat"), "sk-abc123");
    }

    #[test]
    fn test_extract_api_key_x_api_key() {
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", "sk-xyz789".parse().unwrap());
        assert_eq!(extract_api_key(&headers, "/api/chat"), "sk-xyz789");
    }

    #[test]
    fn test_extract_api_key_empty() {
        let headers = HeaderMap::new();
        assert_eq!(extract_api_key(&headers, "/api/chat"), "");
    }

    #[test]
    fn test_extract_api_key_from_query() {
        assert_eq!(extract_api_key_from_query("key=abc123"), "abc123");
        assert_eq!(extract_api_key_from_query("apiKey=xyz789"), "xyz789");
        assert_eq!(extract_api_key_from_query("other=1&key=abc"), "abc");
        assert_eq!(extract_api_key_from_query(""), "");
    }

    #[test]
    fn test_verify_api_key_no_hash() {
        let key = APIKey {
            id: "key1".to_string(),
            key: "sk-test".to_string(),
            name: None,
            machine_id: None,
            is_active: 1,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            rate_limit_rpm: None,
            rate_limit_tpm: None,
            rate_limit_concurrency: None,
            token_quota: None,
            queue_timeout_ms: None,
            context_limit: None,
            key_hash: None,
            lookup_hash: None,
            key_display: None,
            expires_at: None,
            last_used_at: None,
            used_count: None,
            metadata: None,
            plan_id: None,
            limit_micros: 0,
            limit_tokens: 0,
            budget_period: String::new(),
            alert_pct: 0,
            hard_cutoff: false,
        };
        assert!(verify_api_key("anything", &key));
    }

    #[test]
    fn test_parse_rfc3339() {
        let t = parse_rfc3339("2026-01-01T00:00:00Z").unwrap();
        let now = SystemTime::now();
        assert!(t <= now, "2026-01-01 should be before now");
    }
}
