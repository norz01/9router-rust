//! Header building: build Cookie headers from cookie rows.
//! Port of `internal/browsercookies/header.go`.

use crate::types::Cookie;

pub const session_cookie_names: [&str; 16] = [
    "SID",
    "HSID",
    "SSID",
    "APISID",
    "SAPISID",
    "__Secure-1PSID",
    "__Secure-1PAPISID",
    "__Secure-3PSID",
    "__Secure-3PAPISID",
    "__Secure-1PSIDTS",
    "__Secure-3PSIDTS",
    "SIDCC",
    "__Secure-1PSIDCC",
    "__Secure-3PSIDCC",
    "NID",
    "AEC",
];

pub const session_cookie_set: [&str; 16] = [
    "SID",
    "HSID",
    "SSID",
    "APISID",
    "SAPISID",
    "__Secure-1PSID",
    "__Secure-1PAPISID",
    "__Secure-3PSID",
    "__Secure-3PAPISID",
    "__Secure-1PSIDTS",
    "__Secure-3PSIDTS",
    "SIDCC",
    "__Secure-1PSIDCC",
    "__Secure-3PSIDCC",
    "NID",
    "AEC",
];

pub const deepseek_session_cookie_names: [&str; 3] = ["aws-waf-token", "ds_session_id", "smidV2"];

pub const deepseek_session_cookie_set: [&str; 3] = ["aws-waf-token", "ds_session_id", "smidV2"];

/// buildHeader builds a Cookie header from cookies, preferring the cookie
/// that covers every host and the latest expiry.
pub fn build_header(cookies: &[Cookie], allowed: &[&str], order: &[&str]) -> String {
    fn host_score(host: &str) -> i32 {
        if host.starts_with('.') {
            3
        } else if host.contains('.') {
            2
        } else {
            1
        }
    }

    let mut best: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut best_score: std::collections::HashMap<String, i32> = std::collections::HashMap::new();
    let mut best_expiry: std::collections::HashMap<String, i64> = std::collections::HashMap::new();

    for cookie in cookies.iter() {
        if !allowed.contains(&cookie.name.as_str()) || cookie.value.is_empty() {
            continue;
        }
        let score = host_score(&cookie.host);
        let prev_score = best_score.get(cookie.name.as_str()).unwrap_or(&0);
        let prev_expiry = best_expiry.get(cookie.name.as_str()).unwrap_or(&0);
        if score > *prev_score || (score == *prev_score && cookie.expires_at > *prev_expiry) {
            best.insert(cookie.name.clone(), cookie.value.clone());
            best_score.insert(cookie.name.clone(), score);
            best_expiry.insert(cookie.name.clone(), cookie.expires_at);
        }
    }

    let mut parts: Vec<String> = Vec::new();
    for name in order.iter() {
        if let Some(value) = best.get(*name) {
            parts.push(format!("{}={}", name, value));
        }
    }
    parts.join("; ")
}

/// buildGoogleHeader builds a Google session Cookie header.
pub fn build_google_header(cookies: &[Cookie]) -> String {
    build_header(cookies, &session_cookie_set, &session_cookie_names)
}

/// buildDeepSeekHeader builds a DeepSeek session Cookie header.
pub fn build_deepseek_header(cookies: &[Cookie]) -> String {
    build_header(
        cookies,
        &deepseek_session_cookie_set,
        &deepseek_session_cookie_names,
    )
}

/// build_domain_header selects the right header builder for a domain.
pub fn build_domain_header(cookies: &[Cookie], domain: &str) -> String {
    match domain {
        "google" => build_google_header(cookies),
        "deepseek" => build_deepseek_header(cookies),
        _ => {
            let mut allowed: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut order: Vec<String> = Vec::new();
            for cookie in cookies.iter() {
                if cookie.value.is_empty() {
                    continue;
                }
                if !allowed.contains(cookie.name.as_str()) {
                    allowed.insert(cookie.name.clone());
                    order.push(cookie.name.clone());
                }
            }
            let allowed_refs: Vec<&str> = allowed.iter().map(|s| s.as_str()).collect();
            let order_refs: Vec<&str> = order.iter().map(|s| s.as_str()).collect();
            build_header(cookies, &allowed_refs, &order_refs)
        }
    }
}

/// NormalizeCookieHeaderInput turns a pasted Muse Web credential into a Cookie
/// header.
pub fn normalize_cookie_header_input(raw: &str) -> Result<String, String> {
    let stripped = strip_cookie_input_prefix(raw);
    match parse_json_cookies_to_header(&stripped) {
        Ok(header) => Ok(header),
        Err(false) => {
            let stripped = stripped.trim();
            if stripped.starts_with('[') || stripped.starts_with('{') {
                return Err(
                    "invalid cookie JSON: expected an array of cookie objects or an object with a cookies array"
                        .to_string(),
                );
            }
            Ok(stripped.to_string())
        }
        Err(true) => Err(
            "invalid cookie JSON: expected an array of cookie objects or an object with a cookies array"
                .to_string(),
        ),
    }
}

/// stripCookieInputPrefix removes the decorations a paste sometimes carries.
fn strip_cookie_input_prefix(raw: &str) -> String {
    let mut trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.len() >= "bearer ".len()
        && trimmed[.."bearer ".len()].eq_ignore_ascii_case("bearer ")
    {
        trimmed = trimmed["bearer ".len()..].trim();
    }
    if trimmed.len() >= "cookie:".len()
        && trimmed[.."cookie:".len()].eq_ignore_ascii_case("cookie:")
    {
        trimmed = trimmed["cookie:".len()..].trim();
    }
    trimmed.to_string()
}

/// parseJSONCookiesToHeader parses JSON cookie exports into a header.
/// Returns Ok(header) for valid JSON, Err(false) for non-JSON input,
/// Err(true) for invalid JSON structure.
fn parse_json_cookies_to_header(raw: &str) -> Result<String, bool> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || (!trimmed.starts_with('[') && !trimmed.starts_with('{')) {
        return Err(false);
    }

    let parsed: serde_json::Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(_) => return Err(false),
    };

    let entries = match parsed {
        serde_json::Value::Array(arr) => arr,
        serde_json::Value::Object(obj) => match obj.get("cookies") {
            Some(serde_json::Value::Array(arr)) => arr.clone(),
            _ => return Err(true),
        },
        _ => return Err(true),
    };

    if entries.is_empty() {
        return Ok(String::new());
    }

    let mut parts: Vec<String> = Vec::new();
    for entry in entries.iter() {
        let obj = match entry.as_object() {
            Some(o) => o,
            None => return Err(true),
        };
        let name = match obj.get("name").and_then(|v| v.as_str()) {
            Some(n) if !n.is_empty() => n.to_string(),
            _ => return Err(true),
        };
        let value = match obj.get("value").and_then(|v| v.as_str()) {
            Some(v) => v.to_string(),
            _ => return Err(true),
        };
        parts.push(format!("{}={}", name, value));
    }
    Ok(parts.join("; "))
}
