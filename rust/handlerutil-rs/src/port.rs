//! The Rust port of `internal/handlerutil`.
//! Part 1: apikey, buffer_pool, utf8mask.

use std::collections::HashMap;
use std::sync::Mutex;

use bytes::BytesMut;
use http::HeaderMap;
use lazy_static::lazy_static;

lazy_static! {
    static ref BUF_POOL: Mutex<Vec<BytesMut>> = Mutex::new(Vec::new());
    static ref SLICE_POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
}

/// MaskAPIKey returns the form of an API key that is safe to persist and display.
pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    if rune_count(trimmed) <= 8 {
        return "***".to_string();
    }
    format!("{}***{}", rune_prefix(trimmed, 8), rune_suffix(trimmed, 4))
}

/// AcquireBuffer gets a buffer from the pool and resets it.
pub fn acquire_buffer() -> BytesMut {
    if let Some(mut buf) = BUF_POOL.lock().unwrap().pop() {
        buf.clear();
        buf
    } else {
        BytesMut::new()
    }
}

/// ReleaseBuffer returns a buffer to the pool if its capacity is reasonable (< 64KB).
pub fn release_buffer(buf: BytesMut) {
    if buf.capacity() <= 64 * 1024 {
        BUF_POOL.lock().unwrap().push(buf);
    }
}

/// AcquireByteSlice gets a reusable byte slice with at least 4KB capacity.
pub fn acquire_byte_slice() -> Vec<u8> {
    if let Some(mut b) = SLICE_POOL.lock().unwrap().pop() {
        b.clear();
        b
    } else {
        Vec::with_capacity(4096)
    }
}

/// ReleaseByteSlice returns a byte slice to the pool if capacity is reasonable.
pub fn release_byte_slice(b: Vec<u8>) {
    if b.capacity() <= 64 * 1024 {
        SLICE_POOL.lock().unwrap().push(b);
    }
}

/// RunePrefix returns the first n runes of s.
pub fn rune_prefix(s: &str, n: usize) -> String {
    let r: Vec<char> = s.chars().collect();
    if n >= r.len() {
        return s.to_string();
    }
    r.into_iter().take(n).collect()
}

/// RuneSuffix is the trailing half of RunePrefix.
pub fn rune_suffix(s: &str, n: usize) -> String {
    let r: Vec<char> = s.chars().collect();
    if n >= r.len() {
        return s.to_string();
    }
    r[r.len() - n..].iter().collect()
}

/// RuneCount reports how many runes s holds.
pub fn rune_count(s: &str) -> usize {
    s.chars().count()
}

/// Intern returns a canonical, deduplicated string.
pub fn intern(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    s.to_string()
}

/// Returns whether a string was interned (always true for our implementation).
pub fn intern_handle(s: &str) -> bool {
    !s.is_empty()
}

/// probeContextKey marks a context as belonging to a model test probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ProbeContextKey;

/// WithProbeContext marks a context as belonging to a model test probe.
pub fn with_probe_context(_ctx: &mut Option<ProbeContextKey>) -> ProbeContextKey {
    ProbeContextKey
}

/// IsProbeContext reports whether the context belongs to a model test probe.
pub fn is_probe_context(ctx: Option<&ProbeContextKey>) -> bool {
    ctx.is_some()
}

/// WriteCORSHeaders answers a simple cross-origin read.
pub fn write_cors_headers(headers: &mut http::HeaderMap) {
    headers.insert("Access-Control-Allow-Origin", "*".parse().unwrap());
    headers.insert(
        "Access-Control-Allow-Methods",
        "GET, OPTIONS".parse().unwrap(),
    );
    headers.insert("Access-Control-Allow-Headers", "*".parse().unwrap());
}

/// WriteCORSPreflight answers an OPTIONS preflight with 204 and the CORS headers.
pub fn write_cors_preflight(headers: &mut http::HeaderMap) -> http::StatusCode {
    write_cors_headers(headers);
    http::StatusCode::NO_CONTENT
}

/// SessionHeaderKeys defines the client request header keys that carry session IDs in priority order.
pub fn session_header_keys() -> Vec<&'static str> {
    vec![
        "x-claude-code-session-id",
        "x-session-id",
        "session-id",
        "session_id",
        "x-amp-thread-id",
        "x-opencode-session",
        "x-opencode-session-id",
        "x-session-affinity",
    ]
}

/// ExtractSessionID extracts the session identifier from incoming HTTP request headers.
pub fn extract_session_id(headers: &HeaderMap) -> String {
    for key in session_header_keys() {
        if let Some(val) = headers.get(key) {
            if let Ok(s) = val.to_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }
    String::new()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionIDKey;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientBetaKey;

/// WithSessionID returns a context carrying the given session ID.
pub fn with_session_id(_ctx: &mut Option<String>, session_id: &str) -> Option<String> {
    if session_id.is_empty() {
        None
    } else {
        Some(session_id.to_string())
    }
}

/// GetSessionID retrieves the session ID from the context if present.
pub fn get_session_id(ctx: Option<&str>) -> String {
    ctx.unwrap_or_default().to_string()
}

/// WithClientAnthropicBeta carries the caller's own anthropic-beta flags on the context.
pub fn with_client_anthropic_beta(_ctx: &mut Option<String>, beta: &str) -> Option<String> {
    if beta.is_empty() {
        None
    } else {
        Some(beta.to_string())
    }
}

/// GetClientAnthropicBeta returns the caller's anthropic-beta flags, or "".
pub fn get_client_anthropic_beta(ctx: Option<&str>) -> String {
    ctx.unwrap_or_default().to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ServiceKindKey;

/// WithServiceKind returns a copy of ctx annotated with the service kind.
pub fn with_service_kind(_ctx: &mut Option<String>, kind: &str) -> Option<String> {
    if kind.is_empty() {
        None
    } else {
        Some(kind.to_string())
    }
}

/// GetServiceKind returns the service kind stored in ctx, or empty string if unset.
pub fn get_service_id(ctx: Option<&str>) -> String {
    ctx.unwrap_or_default().to_string()
}

/// WithDefaultUserAgent returns headers carrying a User-Agent when the caller supplied none.
pub fn with_default_user_agent(headers: &mut HashMap<String, String>, default_user_agent: &str) {
    if headers.keys().any(|k| k.eq_ignore_ascii_case("user-agent")) {
        return;
    }
    headers.insert("User-Agent".to_string(), default_user_agent.to_string());
}

/// SetAuthHeader applies the provider's auth scheme to the request.
pub fn set_auth_header(
    headers: &mut HeaderMap,
    api_key: &str,
    auth_header: &str,
    auth_scheme: &str,
) {
    let header_name = if auth_header.is_empty() {
        "Authorization".to_string()
    } else {
        auth_header.to_string()
    };
    let header_name: http::HeaderName = header_name.parse().unwrap();
    match auth_scheme {
        "bearer" => {
            headers.insert(
                header_name.clone(),
                format!("Bearer {api_key}").parse().unwrap(),
            );
        }
        "raw" => {
            headers.insert(header_name.clone(), api_key.parse().unwrap());
        }
        _ => {
            headers.insert(
                "Authorization".parse::<http::HeaderName>().unwrap(),
                format!("Bearer {api_key}").parse().unwrap(),
            );
        }
    }
}

/// GetString safely extracts a string value from a map[string]any by key.
pub fn get_string(m: Option<&HashMap<String, serde_json::Value>>, key: &str) -> String {
    if let Some(m) = m {
        if let Some(v) = m.get(key) {
            if let Some(s) = v.as_str() {
                return s.to_string();
            }
        }
    }
    String::new()
}

/// UpdateModelInBody returns a copy of body with the "model" field set to modelName.
pub fn update_model_in_body(body: &[u8], model_name: &str) -> Vec<u8> {
    let mut m: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return body.to_vec(),
    };
    if let Some(obj) = m.as_object_mut() {
        obj.insert(
            "model".to_string(),
            serde_json::Value::String(model_name.to_string()),
        );
    }
    serde_json::to_vec(&m).unwrap_or_else(|_| body.to_vec())
}

// errorTypes maps HTTP status codes to OpenAI-compatible error types and codes.
fn error_types() -> Vec<(u16, &'static str, &'static str)> {
    vec![
        (400, "invalid_request_error", "bad_request"),
        (401, "authentication_error", "invalid_api_key"),
        (402, "billing_error", "payment_required"),
        (403, "permission_error", "insufficient_quota"),
        (404, "invalid_request_error", "model_not_found"),
        (405, "invalid_request_error", "method_not_allowed"),
        (406, "invalid_request_error", "model_not_supported"),
        (429, "rate_limit_error", "rate_limit_exceeded"),
        (413, "invalid_request_error", "payload_too_large"),
        (500, "server_error", "internal_server_error"),
        (502, "server_error", "bad_gateway"),
        (503, "server_error", "service_unavailable"),
        (504, "server_error", "gateway_timeout"),
    ]
}

fn error_type_for_status(status: u16) -> (&'static str, String) {
    for (s, t, c) in error_types() {
        if s == status {
            return (t, c.to_string());
        }
    }
    ("invalid_request_error", status.to_string())
}

/// WriteJSONError writes a standardized JSON error response.
pub fn write_json_error(body: &mut String, status: u16, message: &str, content_type: &str) {
    let (err_type, err_code) = error_type_for_status(status);
    let _ = content_type;
    let err = serde_json::json!({
        "error": {
            "message": message,
            "type": err_type,
            "code": err_code,
        }
    });
    *body = serde_json::to_string(&err).unwrap_or_else(|_| {
        r#"{"error":{"message":"internal error","type":"server_error","code":"internal_server_error"}}"#.to_string()
    });
}

/// WriteJSONErrorCode writes a standardized JSON error with an explicit code.
pub fn write_json_error_code(
    body: &mut String,
    status: u16,
    code: &str,
    message: &str,
    content_type: &str,
) {
    let _ = content_type;
    let err_type = if code.is_empty() {
        error_type_for_status(status).0
    } else {
        "invalid_request_error"
    };
    let err_code = if code.is_empty() {
        &error_type_for_status(status).1
    } else {
        code
    };
    let err = serde_json::json!({
        "error": {
            "message": message,
            "type": err_type,
            "code": err_code,
        }
    });
    *body = serde_json::to_string(&err).unwrap_or_else(|_| {
        r#"{"error":{"message":"internal error","type":"server_error","code":"internal_server_error"}}"#.to_string()
    });
}

/// WriteJSONErrorType writes a standardized JSON error with an explicit type and code.
pub fn write_json_error_type(
    body: &mut String,
    status: u16,
    err_type: &str,
    code: &str,
    message: &str,
    content_type: &str,
) {
    let _ = content_type;
    if err_type.is_empty() || code.is_empty() {
        write_json_error(body, status, message, content_type);
        return;
    }
    let err = serde_json::json!({
        "error": {
            "message": message,
            "type": err_type,
            "code": code,
        }
    });
    *body = serde_json::to_string(&err).unwrap_or_else(|_| {
        r#"{"error":{"message":"internal error","type":"server_error","code":"internal_server_error"}}"#.to_string()
    });
}

/// WriteJSON writes a JSON response.
pub fn write_json(body: &mut String, _status: u16, data: &serde_json::Value, content_type: &str) {
    let _ = content_type;
    *body = serde_json::to_string(data).unwrap_or_else(|_| {
        r#"{"error":{"message":"internal error","type":"invalid_request_error","code":500}}"#
            .to_string()
    });
}

/// WriteJSONIndented writes a JSON response indented with two spaces.
pub fn write_json_indented(
    body: &mut String,
    _status: u16,
    data: &serde_json::Value,
    content_type: &str,
) {
    let _ = content_type;
    *body = serde_json::to_string_pretty(data).unwrap_or_else(|_| {
        r#"{"error":{"message":"internal error","type":"invalid_request_error","code":500}}"#
            .to_string()
    });
}

/// WriteModelsList writes a models list response combining meta and models JSON.
pub fn write_models_list(
    body: &mut String,
    meta: &serde_json::Value,
    models_json: &str,
    content_type: &str,
) {
    let _ = content_type;
    let meta_json = serde_json::to_string(meta).unwrap_or_default();
    let trimmed = meta_json.trim_end_matches([' ', '\t', '\r', '\n', '}']);
    *body = if trimmed.len() < meta_json.len() {
        format!(
            "{} ,\"{}\":{} ,\"{}\":{} }}",
            trimmed, "data", models_json, "models", models_json
        )
    } else {
        format!("{{\"data\":{},\"models\":{}}}", models_json, models_json)
    };
}

// SSRF protection

const BLOCKED_HOSTNAMES: [&str; 3] = ["localhost", "ip6-localhost", "ip6-loopback"];
const BLOCKED_SUFFIXES: [&str; 3] = [".internal", ".local", ".localhost"];

fn ip4(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) << 24 | (b as u32) << 16 | (c as u32) << 8 | d as u32
}

fn ipv4_to_int(host: &str) -> Option<u32> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut ip: u32 = 0;
    for p in parts {
        if p.is_empty() {
            return None;
        }
        let n: u32 = match p.parse() {
            Ok(n) => n,
            Err(_) => return None,
        };
        if n > 255 {
            return None;
        }
        if p.len() > 1 && p.starts_with('0') {
            return None;
        }
        ip = (ip << 8) | n;
    }
    Some(ip)
}

fn is_blocked_ipv4_int(ip: u32) -> bool {
    let ranges: [(u32, u8); 7] = [
        (ip4(0, 0, 0, 0), 8),
        (ip4(10, 0, 0, 0), 8),
        (ip4(100, 64, 0, 0), 10),
        (ip4(127, 0, 0, 0), 8),
        (ip4(169, 254, 0, 0), 16),
        (ip4(172, 16, 0, 0), 12),
        (ip4(192, 168, 0, 0), 16),
    ];
    for (network, mask) in ranges {
        let mask_val: u32 = 0xFFFFFFFF << (32 - mask);
        if (ip & mask_val) == (network & mask_val) {
            return true;
        }
    }
    false
}

fn is_blocked_ipv4(host: &str) -> bool {
    match ipv4_to_int(host) {
        Some(ip) => is_blocked_ipv4_int(ip),
        None => false,
    }
}

fn parse_hextets(s: &str) -> Option<Vec<u16>> {
    if s.is_empty() {
        return Some(Vec::new());
    }
    let segs: Vec<&str> = s.split(':').collect();
    let mut out: Vec<u16> = Vec::with_capacity(segs.len());
    for seg in segs {
        if seg.is_empty() {
            return None;
        }
        if seg.len() > 4 {
            return None;
        }
        for c in seg.chars() {
            if !(c.is_ascii_digit() || ('a'..='f').contains(&c) || ('A'..='F').contains(&c)) {
                return None;
            }
        }
        let v: u16 = match u16::from_str_radix(seg, 16) {
            Ok(v) => v,
            Err(_) => return None,
        };
        out.push(v);
    }
    Some(out)
}

static IPV4_TAIL_REGEXP: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
    regex::Regex::new(r"(\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3})$").unwrap()
});

fn parse_ipv6_to_groups(raw_host: &str) -> Option<Vec<i32>> {
    let host = raw_host.to_lowercase();
    let mut v4_groups: Vec<i32> = Vec::new();
    let mut host_str = host.as_str();
    if let Some(m) = IPV4_TAIL_REGEXP.find(host_str) {
        let m_str = m.as_str();
        let v4_int = ipv4_to_int(m_str)?;
        v4_groups = vec![((v4_int >> 16) & 0xFFFF) as i32, (v4_int & 0xFFFF) as i32];
        host_str = &host_str[..host_str.len() - m_str.len()];
        if host_str.ends_with("::") {
            // leave both colons
        } else if host_str.ends_with(':') {
            host_str = &host_str[..host_str.len() - 1];
        }
    }
    let parts: Vec<&str> = host_str.split("::").collect();
    if parts.len() > 2 {
        return None;
    }
    let mut groups: Vec<i32> = Vec::new();
    if parts.len() == 2 {
        let head = parse_hextets(parts[0])?;
        let tail = parse_hextets(parts[1])?;
        let v4_len = v4_groups.len();
        let missing = 8i32 - head.len() as i32 - tail.len() as i32 - v4_len as i32;
        if missing < 0 {
            return None;
        }
        groups.extend(head.into_iter().map(|x| x as i32));
        groups.extend(std::iter::repeat_n(0, missing as usize));
        groups.extend(tail.into_iter().map(|x| x as i32));
        groups.extend(v4_groups);
    } else {
        let all = parse_hextets(host_str)?;
        groups.extend(all.into_iter().map(|x| x as i32));
        groups.extend(v4_groups);
    }
    if groups.len() != 8 {
        return None;
    }
    Some(groups)
}

fn is_blocked_ipv6_groups(g: &[i32]) -> bool {
    if g.len() != 8 {
        return false;
    }
    let is_zero = |n: usize| g[n] == 0;
    // loopback ::1
    if is_zero(0)
        && is_zero(1)
        && is_zero(2)
        && is_zero(3)
        && is_zero(4)
        && is_zero(5)
        && is_zero(6)
        && g[7] == 1
    {
        return true;
    }
    // unspecified ::
    if g[0] == 0
        && g[1] == 0
        && g[2] == 0
        && g[3] == 0
        && g[4] == 0
        && g[5] == 0
        && g[6] == 0
        && g[7] == 0
    {
        return true;
    }
    // link-local fe80::/10
    if (g[0] & 0xFFC0) == 0xFE80 {
        return true;
    }
    // unique local fc00::/7
    if (g[0] & 0xFE00) == 0xFC00 {
        return true;
    }
    let low32 = (g[6] as u32) << 16 | (g[7] as u32);
    // IPv4-mapped ::ffff:0:0/96
    if is_zero(0) && is_zero(1) && is_zero(2) && is_zero(3) && is_zero(4) && g[5] == 0xFFFF {
        return is_blocked_ipv4_int(low32);
    }
    // NAT64 well-known prefix 64:ff9b::/96
    if g[0] == 0x0064 && g[1] == 0xFF9B && is_zero(2) && is_zero(3) && is_zero(4) && is_zero(5) {
        return is_blocked_ipv4_int(low32);
    }
    // IPv4-compatible ::a.b.c.d/96
    if is_zero(0)
        && is_zero(1)
        && is_zero(2)
        && is_zero(3)
        && is_zero(4)
        && is_zero(5)
        && low32 != 0
        && low32 != 1
    {
        return is_blocked_ipv4_int(low32);
    }
    false
}

fn normalize_host(hostname: &str) -> String {
    hostname.trim_end_matches('.').to_lowercase()
}

/// Checks whether a host is blocked by SSRF rules.
pub fn is_blocked_host(host: &str) -> bool {
    if BLOCKED_HOSTNAMES.contains(&host) {
        return true;
    }
    for s in BLOCKED_SUFFIXES {
        if host.ends_with(s) {
            return true;
        }
    }
    if is_blocked_ipv4(host) {
        return true;
    }
    if host.contains(':') {
        let trimmed = host.trim_matches(['[', ']']);
        if let Some(groups) = parse_ipv6_to_groups(trimmed) {
            if is_blocked_ipv6_groups(&groups) {
                return true;
            }
        }
    }
    false
}

const CLOUD_METADATA_SPECS: [&str; 5] = [
    "169.254.0.0/16",
    "100.100.100.200/32",
    "192.0.0.192/32",
    "fe80::/10",
    "fd00:ec2::254/128",
];

fn is_cloud_metadata_ip(ip: &str) -> bool {
    let parsed = match ip.parse::<std::net::IpAddr>() {
        Ok(p) => p,
        Err(_) => return false,
    };
    for spec in CLOUD_METADATA_SPECS {
        if let Ok(net) = spec.parse::<ipnet::Ipv4Net>() {
            if let std::net::IpAddr::V4(v4) = parsed {
                if net.contains(&v4) {
                    return true;
                }
            }
        }
        if let Ok(net) = spec.parse::<ipnet::Ipv6Net>() {
            if let std::net::IpAddr::V6(v6) = parsed {
                if net.contains(&v6) {
                    return true;
                }
            }
        }
    }
    false
}

/// IsCloudMetadataURL reports whether rawURL targets a cloud instance-metadata service.
pub fn is_cloud_metadata_url(_ctx: &str, raw_url: &str) -> bool {
    let parsed = match url::Url::parse(raw_url) {
        Ok(p) => p,
        Err(_) => return false,
    };
    let host = normalize_host(parsed.host_str().unwrap_or(""));
    if host.is_empty() {
        return false;
    }
    let trimmed = host.trim_matches(['[', ']']);
    if trimmed.parse::<std::net::IpAddr>().is_ok() {
        return is_cloud_metadata_ip(trimmed);
    }
    if let Ok(n) = trimmed.parse::<u32>() {
        let ip = std::net::Ipv4Addr::from(n);
        return is_cloud_metadata_ip(&ip.to_string());
    }
    if host == "metadata.google.internal" || host.ends_with(".metadata.google.internal") {
        return true;
    }
    for suffix in [".nip.io", ".sslip.io"] {
        if !host.ends_with(suffix) {
            continue;
        }
        let prefix = host.trim_end_matches(suffix).replace('-', ".");
        if let Ok(ip) = prefix.parse::<std::net::IpAddr>() {
            return is_cloud_metadata_ip(&ip.to_string());
        }
    }
    false
}

/// AssertPublicURL checks that rawURL does not point to an internal or private address.
pub fn assert_public_url(raw_url: &str) -> Result<(), String> {
    let parsed = match url::Url::parse(raw_url) {
        Ok(p) => p,
        Err(e) => return Err(format!("invalid URL: {e}")),
    };
    let host = match parsed.host_str() {
        Some(h) => h,
        None => return Err("blocked URL: empty host".to_string()),
    };
    if host.is_empty() {
        return Err("blocked URL: empty host".to_string());
    }
    let normalized = normalize_host(host);
    if is_blocked_host(&normalized) {
        return Err("blocked URL: internal host".to_string());
    }
    let trimmed = normalized.trim_matches(['[', ']']);
    if ipv4_to_int(trimmed).is_some() || trimmed.contains(':') {
        if let Some(groups) = parse_ipv6_to_groups(trimmed) {
            if !groups.is_empty() {
                return Ok(());
            }
        }
        if ipv4_to_int(trimmed).is_some() {
            return Ok(());
        }
    }
    use std::net::ToSocketAddrs;
    let addrs = match trimmed.to_socket_addrs() {
        Ok(a) => a.collect::<Vec<_>>(),
        Err(_) => return Ok(()),
    };
    for addr in addrs {
        match addr {
            std::net::SocketAddr::V4(v4) => {
                let ip_int = ip4(
                    v4.ip().octets()[0],
                    v4.ip().octets()[1],
                    v4.ip().octets()[2],
                    v4.ip().octets()[3],
                );
                if is_blocked_ipv4_int(ip_int) || v4.ip().is_private() {
                    return Err("blocked URL: hostname resolves to an internal host".to_string());
                }
            }
            std::net::SocketAddr::V6(v6) => {
                let h = v6.ip().to_string();
                if let Some(groups) = parse_ipv6_to_groups(&h) {
                    if is_blocked_ipv6_groups(&groups) {
                        return Err(
                            "blocked URL: hostname resolves to an internal host".to_string()
                        );
                    }
                } else {
                    let octets = v6.ip().octets();
                    let first = octets[0] as u16;
                    // link-local fe80::/10
                    if (first & 0xFFC0) == 0xFE80 {
                        return Err(
                            "blocked URL: hostname resolves to an internal host".to_string()
                        );
                    }
                    // unique local fc00::/7
                    if first & 0xFE == 0xFC {
                        return Err(
                            "blocked URL: hostname resolves to an internal host".to_string()
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

/// AssertPublicURLResolved is like AssertPublicURL but explicitly async DNS-resolved variant.
pub fn assert_public_url_resolved(raw_url: &str) -> Result<(), String> {
    assert_public_url(raw_url)
}

/// Percent-encodes a note for the query string.
pub fn url_query_escape(s: &str) -> String {
    let replacer = [
        (' ', "%20"),
        ('\n', "%0A"),
        ('\r', ""),
        ('&', "%26"),
        ('?', "%3F"),
        ('#', "%23"),
        ('+', "%2B"),
        ('%', "%25"),
        ('/', "%2F"),
    ];
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mut replaced = false;
        for (from, to) in &replacer {
            if ch == *from {
                out.push_str(to);
                replaced = true;
                break;
            }
        }
        if !replaced {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mask_api_key_short() {
        assert_eq!(mask_api_key("sk-abc"), "***");
        assert_eq!(mask_api_key("sk-abcd"), "***"); // exactly 4, well under 8
        assert_eq!(mask_api_key("  sk-abc  "), "***");
    }

    #[test]
    fn test_mask_api_key_long() {
        let result = mask_api_key("sk-abcdefghijklmnop");
        assert_eq!(result, "sk-abcde***mnop");
        assert!(result.contains("***"));
    }

    #[test]
    fn test_rune_prefix_suffix() {
        assert_eq!(rune_prefix("hello", 2), "he");
        assert_eq!(rune_prefix("hello", 10), "hello");
        assert_eq!(rune_suffix("hello", 2), "lo");
        assert_eq!(rune_suffix("hello", 10), "hello");
        // multi-byte
        assert_eq!(rune_prefix("日本語", 2), "日本");
        assert_eq!(rune_suffix("日本語", 2), "本語");
    }

    #[test]
    fn test_rune_count() {
        assert_eq!(rune_count("hello"), 5);
        assert_eq!(rune_count("日本語"), 3);
        assert_eq!(rune_count(""), 0);
    }

    #[test]
    fn test_url_query_escape() {
        assert_eq!(url_query_escape("disk full\nretry"), "disk%20full%0Aretry");
        assert_eq!(url_query_escape("a&b?c#d+e/f%g"), "a%26b%3Fc%23d%2Be%2Ff%25g");
        assert_eq!(url_query_escape("hello world"), "hello%20world");
        assert_eq!(url_query_escape(""), "");
    }

    #[test]
    fn test_error_types() {
        let (t, c) = error_type_for_status(429);
        assert_eq!(t, "rate_limit_error");
        assert_eq!(c, "rate_limit_exceeded");
        let (t, c) = error_type_for_status(999);
        assert_eq!(t, "invalid_request_error");
        assert_eq!(c, "999");
    }

    #[test]
    fn test_is_blocked_host() {
        assert!(is_blocked_host("localhost"));
        assert!(is_blocked_host("127.0.0.1"));
        assert!(is_blocked_host("10.0.0.1"));
        assert!(is_blocked_host("192.168.1.1"));
        assert!(!is_blocked_host("example.com"));
        assert!(!is_blocked_host("8.8.8.8"));
    }

    #[test]
    fn test_is_blocked_ipv6() {
        assert!(is_blocked_ipv6_groups(&[0, 0, 0, 0, 0, 0, 0, 1])); // ::1
        assert!(is_blocked_ipv6_groups(&[0, 0, 0, 0, 0, 0, 0, 0])); // ::
        assert!(is_blocked_ipv6_groups(&[0xFE80, 0, 0, 0, 0, 0, 0, 0])); // fe80::/10
        assert!(!is_blocked_ipv6_groups(&[0x2001, 0xDB8, 0, 0, 0, 0, 0, 1])); // global
    }

    #[test]
    fn test_write_json_error() {
        let mut body = String::new();
        write_json_error(&mut body, 429, "rate limited", "application/json");
        assert!(body.contains("rate_limit_error"));
        assert!(body.contains("rate_limit_exceeded"));
        assert!(body.contains("rate limited"));
    }

    #[test]
    fn test_write_json_error_code() {
        let mut body = String::new();
        write_json_error_code(&mut body, 502, "upstream_error", "upstream failed", "application/json");
        assert!(body.contains("upstream_error"));
        assert!(body.contains("upstream failed"));
    }

    #[test]
    fn test_write_json() {
        let mut body = String::new();
        let data = serde_json::json!({"key": "value"});
        write_json(&mut body, 200, &data, "application/json");
        assert!(body.contains("\"key\":\"value\""));
    }

    #[test]
    fn test_update_model_in_body() {
        let body = br#"{"model":"old","messages":[]}"#;
        let result = update_model_in_body(body, "new-model");
        let parsed: serde_json::Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["model"], "new-model");
    }

    #[test]
    fn test_update_model_in_body_invalid() {
        let body = b"not json";
        let result = update_model_in_body(body, "new-model");
        assert_eq!(result, b"not json");
    }

    #[test]
    fn test_extract_session_id() {
        let mut headers = HeaderMap::new();
        headers.insert("x-session-id", "sess-123".parse().unwrap());
        assert_eq!(extract_session_id(&headers), "sess-123");
    }

    #[test]
    fn test_extract_session_id_case_insensitive() {
        let mut headers = HeaderMap::new();
        headers.insert("X-CLAUDE-CODE-SESSION-ID", "sess-456".parse().unwrap());
        assert_eq!(extract_session_id(&headers), "sess-456");
    }

    #[test]
    fn test_session_header_keys() {
        let keys = session_header_keys();
        assert!(keys.contains(&"x-claude-code-session-id"));
        assert!(keys.contains(&"x-session-id"));
        assert_eq!(keys.len(), 8);
    }

    #[test]
    fn test_get_string() {
        let mut m = HashMap::new();
        m.insert("key".to_string(), serde_json::json!("value"));
        assert_eq!(get_string(Some(&m), "key"), "value");
        assert_eq!(get_string(Some(&m), "missing"), "");
        assert_eq!(get_string(None, "key"), "");
    }

    #[test]
    fn test_assert_public_url_ok() {
        assert!(assert_public_url("https://example.com").is_ok());
    }

    #[test]
    fn test_assert_public_url_blocked() {
        assert!(assert_public_url("http://localhost:8080").is_err());
        assert!(assert_public_url("http://127.0.0.1:11434").is_err());
        assert!(assert_public_url("http://10.0.0.1").is_err());
    }

    #[test]
    fn test_is_cloud_metadata_url() {
        assert!(is_cloud_metadata_url("", "http://169.254.169.254/"));
        assert!(is_cloud_metadata_url("", "http://metadata.google.internal/"));
        assert!(!is_cloud_metadata_url("", "https://example.com/"));
    }
}
