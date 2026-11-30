//! The Rust port of `internal/proxy/opencode.go`.
//! OpenCode session ID generation, validation, and stable-session cache.
//!
//! OpenCode session IDs are canonical: `ses_` + 12 hex + 14 Base62 (30 chars).
//! The free tier accounts quota per upstream session, so the gateway mints one
//! long-lived session per connection key and reuses it until it goes stale.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_OPEN_CODE_UA: &str = "opencode/latest/2.1.4/cli";
const DEFAULT_OPEN_CODE_V1_UA: &str = "opencode/1.19.4";

const BASE62_CHARS: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

const OPEN_CODE_SESSION_REGEX: &str = r"^ses_[0-9a-f]{12}[0-9A-Za-z]{14}$";
const OPEN_CODE_SESSION_DESCENDING_REGEX: &str = r"^[0-9a-f]{9}f[c-f][0-9a-f]$";
const OPEN_CODE_REQUEST_REGEX: &str = r"^msg_[0-9a-f]{12}[0-9A-Za-z]{14}$";

const OPEN_CODE_STABLE_SESSION_TTL: Duration = Duration::from_secs(1800); // 30 minutes
const OPEN_CODE_STABLE_SESSION_LIMIT: usize = 1024;

/// OpenCodeSessionRegex matches canonical OpenCode session IDs.
pub static OPEN_CODE_SESSION_RE: OnceLock<regex::Regex> = OnceLock::new();

/// OpenCodeSessionDescendingRegex matches the time half of a session id.
pub static OPEN_CODE_SESSION_DESCENDING_RE: OnceLock<regex::Regex> = OnceLock::new();

/// OpenCodeRequestRegex matches canonical OpenCode request IDs.
pub static OPEN_CODE_REQUEST_RE: OnceLock<regex::Regex> = OnceLock::new();

fn open_code_session_re() -> &'static regex::Regex {
    OPEN_CODE_SESSION_RE.get_or_init(|| regex::Regex::new(OPEN_CODE_SESSION_REGEX).unwrap())
}

fn open_code_session_descending_re() -> &'static regex::Regex {
    OPEN_CODE_SESSION_DESCENDING_RE
        .get_or_init(|| regex::Regex::new(OPEN_CODE_SESSION_DESCENDING_REGEX).unwrap())
}

fn open_code_request_re() -> &'static regex::Regex {
    OPEN_CODE_REQUEST_RE.get_or_init(|| regex::Regex::new(OPEN_CODE_REQUEST_REGEX).unwrap())
}

struct OpenCodeStableEntry {
    id: String,
    last_used: SystemTime,
}

struct OpenCodeStableState {
    sessions: std::collections::HashMap<String, OpenCodeStableEntry>,
    order: Vec<String>,
}

static OPEN_CODE_STABLE_MU: OnceLock<Mutex<OpenCodeStableState>> = OnceLock::new();

fn open_code_stable_state() -> &'static Mutex<OpenCodeStableState> {
    OPEN_CODE_STABLE_MU.get_or_init(|| {
        Mutex::new(OpenCodeStableState {
            sessions: std::collections::HashMap::new(),
            order: Vec::new(),
        })
    })
}

fn unstable_random_base62(n: usize) -> String {
    use rand::RngCore;
    let mut rng = rand::thread_rng();
    let mut sb = String::with_capacity(n);
    for _ in 0..n {
        let v = rng.next_u64();
        sb.push(BASE62_CHARS.as_bytes()[(v % 62) as usize] as char);
    }
    sb
}

/// GenerateOpenCodeSessionID generates a descending canonical OpenCode session ID (30 chars).
pub fn generate_open_code_session_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    format!(
        "ses_{}{}",
        descending_time_hex(now, 1),
        unstable_random_base62(14)
    )
}

/// IsCanonicalOpenCodeSession reports whether id is a session the upstream free
/// tier accepts verbatim: the canonical ses_ shape AND the descending time encoding.
pub fn is_canonical_open_code_session(id: &str) -> bool {
    let trimmed = id.trim();
    if !open_code_session_re().is_match(trimmed) {
        return false;
    }
    let time_half = &trimmed[4..16];
    open_code_session_descending_re().is_match(time_half)
}

/// descendingTimeHex renders the 12-hex session prefix: the low 48 bits of
/// ~(timeMs * 0x1000 + counter), exactly like the upstream CLI.
pub fn descending_time_hex(time_ms: u64, counter: u64) -> String {
    let current = time_ms * 0x1000 + counter;
    let value = !current & ((1u64 << 48) - 1);
    let mut time_bytes = [0u8; 6];
    for (i, byte) in time_bytes.iter_mut().enumerate() {
        *byte = ((value >> (40 - 8 * i)) & 0xff) as u8;
    }
    hex::encode(time_bytes)
}

/// StableOpenCodeSessionID returns one long-lived canonical session per key,
/// minted on first use and reused until it goes stale.
pub fn stable_open_code_session_id(key: &str) -> String {
    let key = if key.is_empty() { "default" } else { key };
    let now = SystemTime::now();
    let mut state = open_code_stable_state().lock().unwrap();
    if let Some(entry) = state.sessions.get(key) {
        if now.duration_since(entry.last_used).unwrap_or(Duration::MAX)
            < OPEN_CODE_STABLE_SESSION_TTL
        {
            // Update last_used
            let id = entry.id.clone();
            state
                .sessions
                .insert(key.to_string(), OpenCodeStableEntry { id, last_used: now });
            return state.sessions.get(key).unwrap().id.clone();
        }
    }
    let id = generate_open_code_session_id();
    state.sessions.insert(
        key.to_string(),
        OpenCodeStableEntry {
            id: id.clone(),
            last_used: now,
        },
    );
    state.order.push(key.to_string());
    while state.order.len() > OPEN_CODE_STABLE_SESSION_LIMIT {
        let oldest = state.order.remove(0);
        state.sessions.remove(&oldest);
    }
    id
}

/// ExpireStableOpenCodeSession retires the stable session minted for key, but
/// only while it still holds id. It reports whether the entry was removed.
pub fn expire_stable_open_code_session(key: &str, id: &str) -> bool {
    let mut state = open_code_stable_state().lock().unwrap();
    let id_matches = state.sessions.get(key).is_some_and(|e| e.id == id);
    if !id_matches {
        return false;
    }
    state.sessions.remove(key);
    if let Some(pos) = state.order.iter().position(|k| k == key) {
        state.order.remove(pos);
    }
    true
}

/// TranslateOpenCodeSessionID deterministically maps a downstream session id
/// onto one the upstream free tier accepts.
pub fn translate_open_code_session_id(session_id: &str, client_tool: &str) -> String {
    let trimmed = session_id.trim();
    if is_canonical_open_code_session(trimmed) {
        return trimmed.to_string();
    }
    let tool = if client_tool.is_empty() {
        "generic"
    } else {
        client_tool
    };
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    trimmed.hash(&mut h);
    tool.hash(&mut h);
    let digest = h.finish();
    let time_value = digest & ((1u64 << 36) - 1);
    let current = time_value * 0x1000 + 1;
    let mut prefix = [0u8; 6];
    for (i, byte) in prefix.iter_mut().enumerate() {
        *byte = ((!current >> (40 - 8 * i)) & 0xff) as u8;
    }
    let time_hex = hex::encode(prefix);
    let mut sb = String::with_capacity(14);
    let digest_bytes = digest.to_le_bytes();
    for i in 6..20 {
        sb.push(BASE62_CHARS.as_bytes()[(digest_bytes[i % 8] as usize) % 62] as char);
    }
    format!("ses_{}{}", time_hex, sb)
}

/// GenerateOpenCodeRequestID generates a canonical OpenCode request ID (30 chars).
pub fn generate_open_code_request_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let current = now * 0x1000 + 1;
    let mut time_bytes = [0u8; 6];
    for (i, byte) in time_bytes.iter_mut().enumerate() {
        *byte = ((current >> (40 - 8 * i)) & 0xff) as u8;
    }
    format!(
        "msg_{}{}",
        hex::encode(time_bytes),
        unstable_random_base62(14)
    )
}

/// BuildOpenCodeHeaders generates the official OpenCode fingerprint headers.
pub fn build_open_code_headers(
    raw_headers: &std::collections::HashMap<String, String>,
    session_id: &str,
    is_stream: bool,
) -> std::collections::HashMap<String, String> {
    let session = if !session_id.is_empty() {
        translate_open_code_session_id(session_id, "")
    } else {
        generate_open_code_session_id()
    };

    let (b3, traceparent) = generate_trace_headers();

    let mut res = std::collections::HashMap::new();
    res.insert("Content-Type".to_string(), "application/json".to_string());
    res.insert("Authorization".to_string(), "Bearer public".to_string());
    res.insert("User-Agent".to_string(), DEFAULT_OPEN_CODE_UA.to_string());
    res.insert("x-opencode-client".to_string(), "cli".to_string());
    res.insert("x-opencode-session".to_string(), session.clone());
    res.insert("x-opencode-session-id".to_string(), session.clone());
    res.insert("x-session-affinity".to_string(), session.clone());
    res.insert("x-session-id".to_string(), session.clone());
    res.insert("b3".to_string(), b3);
    res.insert("traceparent".to_string(), traceparent);
    res.insert("x-opencode-project".to_string(), "global".to_string());
    if is_stream {
        res.insert("Accept".to_string(), "text/event-stream".to_string());
    } else {
        res.insert("Accept".to_string(), "*/*".to_string());
    }
    for h in ["x-relay-target", "x-relay-path"] {
        if let Some(v) = raw_headers.get(h) {
            res.insert(h.to_string(), v.clone());
        }
    }
    for (k, v) in raw_headers {
        let lk = k.to_lowercase();
        if lk == "user-agent" && has_valid_open_code_version(v) {
            res.insert("User-Agent".to_string(), v.clone());
        }
        if lk == "x-opencode-session" {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                continue;
            }
            let hint = if is_canonical_open_code_session(trimmed) {
                trimmed.to_string()
            } else {
                translate_open_code_session_id(trimmed, "")
            };
            res.insert("x-opencode-session".to_string(), hint.clone());
            res.insert("x-opencode-session-id".to_string(), hint.clone());
            res.insert("x-session-affinity".to_string(), hint.clone());
            res.insert("x-session-id".to_string(), hint.clone());
        }
        if lk == "x-opencode-client" {
            res.insert(k.clone(), v.clone());
        }
        if lk == "x-opencode-project" {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                res.insert("x-opencode-project".to_string(), trimmed.to_string());
            }
        }
        if lk == "b3" {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                res.insert("b3".to_string(), trimmed.to_string());
            }
        }
        if lk == "traceparent" {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                res.insert("traceparent".to_string(), trimmed.to_string());
            }
        }
    }
    res
}

fn generate_trace_headers() -> (String, String) {
    use rand::RngCore;
    let mut rng = rand::thread_rng();
    let mut trace_id = [0u8; 16];
    let mut span_id = [0u8; 8];
    let mut parent_span_id = [0u8; 8];
    rng.fill_bytes(&mut trace_id);
    rng.fill_bytes(&mut span_id);
    rng.fill_bytes(&mut parent_span_id);

    let t_hex = hex::encode(trace_id);
    let s_hex = hex::encode(span_id);
    let p_hex = hex::encode(parent_span_id);

    let b3 = format!("{}-{}-1-{}", t_hex, s_hex, p_hex);
    let traceparent = format!("00-{}-{}-01", t_hex, s_hex);
    (b3, traceparent)
}
pub fn has_valid_open_code_version(ua: &str) -> bool {
    let re =
        regex::Regex::new(r"(?i)^opencode/([a-z0-9-]+)/(\d+)\.(\d+)\.(\d+)/([a-z0-9-]+)$").unwrap();
    let matches = re.captures(ua);
    let Some(caps) = matches else {
        return false;
    };
    let major: u32 = match caps.get(2).map(|m| m.as_str().parse()) {
        Some(Ok(v)) => v,
        _ => return false,
    };
    major >= 2
}

/// HasValidOpenCodeV1Version checks the pre-v2 User-Agent shape the keyed lanes
/// still speak.
pub fn has_valid_open_code_v1_version(ua: &str) -> bool {
    let re = regex::Regex::new(r"(?i)opencode/(\d+)\.(\d+)(?:\.(\d+))?").unwrap();
    let caps = re.captures(ua);
    let Some(caps) = caps else {
        return false;
    };
    let major: u32 = match caps.get(1).map(|m| m.as_str().parse()) {
        Some(Ok(v)) => v,
        _ => return false,
    };
    let minor: u32 = match caps.get(2).map(|m| m.as_str().parse()) {
        Some(Ok(v)) => v,
        _ => return false,
    };
    major > 1 || (major == 1 && minor >= 17)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generate_open_code_session_id() {
        let id = generate_open_code_session_id();
        assert!(is_canonical_open_code_session(&id));
        assert_eq!(id.len(), 30);
    }

    #[test]
    fn test_is_canonical_open_code_session() {
        // Generate a real session ID and verify it's canonical
        let id = generate_open_code_session_id();
        assert!(is_canonical_open_code_session(&id));
        assert!(!is_canonical_open_code_session("not-a-session"));
        assert!(!is_canonical_open_code_session(""));
        // A ses_ shape but wrong time encoding is not canonical
        assert!(!is_canonical_open_code_session(
            "ses_000000000000000000000000000000"
        ));
    }

    #[test]
    fn test_stable_open_code_session_id_reuse() {
        let id1 = stable_open_code_session_id("key-1");
        let id2 = stable_open_code_session_id("key-1");
        assert_eq!(id1, id2);
    }

    #[test]
    fn test_stable_open_code_session_id_different_keys() {
        let id1 = stable_open_code_session_id("key-a");
        let id2 = stable_open_code_session_id("key-b");
        assert_ne!(id1, id2);
    }

    #[test]
    fn test_expire_stable_open_code_session() {
        let id = stable_open_code_session_id("expire-key");
        assert!(expire_stable_open_code_session("expire-key", &id));
        // Wrong id should not expire
        assert!(!expire_stable_open_code_session("expire-key", "wrong-id"));
    }

    #[test]
    fn test_expire_stable_open_code_session_unknown_key() {
        assert!(!expire_stable_open_code_session("unknown-key", "some-id"));
    }

    #[test]
    fn test_descending_time_hex() {
        let result = descending_time_hex(1000000, 1);
        assert_eq!(result.len(), 12);
        assert!(result.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn test_has_valid_open_code_version() {
        assert!(has_valid_open_code_version("opencode/latest/2.1.4/cli"));
        assert!(!has_valid_open_code_version("opencode/1.0.0/cli"));
    }

    #[test]
    fn test_has_valid_open_code_v1_version() {
        assert!(has_valid_open_code_v1_version("opencode/1.19.4"));
        assert!(!has_valid_open_code_v1_version("opencode/0.9.0"));
    }

    #[test]
    fn test_translate_open_code_session_id() {
        // Canonical session passes through
        let canonical = generate_open_code_session_id();
        let result = translate_open_code_session_id(&canonical, "");
        assert_eq!(result, canonical);

        // Non-canonical gets translated
        let result = translate_open_code_session_id("random-uuid-12345", "generic");
        assert!(result.starts_with("ses_"));
        assert_eq!(result.len(), 30);
    }
}
