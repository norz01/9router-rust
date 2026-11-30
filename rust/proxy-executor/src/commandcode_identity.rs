//! The Rust port of `internal/proxy/executor/commandcode_identity.go`.
//! Commandcode session key derivation, slugification, and session UUID minting.

use unicode_normalization::UnicodeNormalization;

use sha2::{Digest, Sha256};

const COMMANDCODE_MAX_RETRIES: usize = 2;

/// commandcodeWorkingDir is the gateway's own working directory, reported as
/// config.workingDir and (slugified) as x-project-slug, as upstream does.
static COMMANDCODE_WORKING_DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn commandcode_working_dir() -> &'static str {
    COMMANDCODE_WORKING_DIR.get_or_init(|| {
        std::env::current_dir()
            .ok()
            .and_then(|wd| wd.to_str().map(|s| s.to_string()))
            .unwrap_or_else(|| "/".to_string())
    })
}

/// commandcodeProjectSlug falls back to "9router-go" when the working dir
/// slugifies to nothing (cwd "/" in a container): upstream rejects an empty
/// x-project-slug with 400.
static COMMANDCODE_PROJECT_SLUG: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn commandcode_project_slug() -> &'static str {
    COMMANDCODE_PROJECT_SLUG.get_or_init(|| {
        let s = commandcode_slugify(commandcode_working_dir());
        if s.is_empty() {
            "9router-go".to_string()
        } else {
            s
        }
    })
}

static SLUG_NON_ALNUM: &str = r"[^a-z\d]+";
static SLUG_CAMEL_A: &str = r"([A-Z]{2,})(\d+)";
static SLUG_CAMEL_B: &str = r"([a-z\d]+)([A-Z]{2,})";
static SLUG_CAMEL_C: &str = r"([a-z\d])([A-Z])";
static SLUG_CAMEL_D: &str = r"([A-Z]+)([A-Z][a-rt-z\d]+)";

const SLUG_REPLACER_ENTRIES: &[(&str, &str)] = &[
    ("&", " and "),
    ("ß", "ss"),
    ("ẞ", "Ss"),
    ("ä", "ae"),
    ("Ä", "Ae"),
    ("ö", "oe"),
    ("Ö", "Oe"),
    ("ü", "ue"),
    ("Ü", "Ue"),
    ("Æ", "AE"),
    ("æ", "ae"),
    ("Ø", "O"),
    ("ø", "o"),
    ("Œ", "OE"),
    ("œ", "oe"),
    ("Ð", "D"),
    ("ð", "d"),
    ("Đ", "D"),
    ("đ", "d"),
    ("Þ", "TH"),
    ("þ", "th"),
    ("Ł", "L"),
    ("ł", "l"),
    ("ı", "i"),
];

/// commandcodeSlugify mirrors @sindresorhus/slugify defaults, as used by the
/// official CLI for x-project-slug: "/home/u/My Project" → "home-u-my-project".
pub fn commandcode_slugify(v: &str) -> String {
    // Apply the replacer FIRST (before NFD), as upstream does
    let mut s = v.to_string();
    for (from, to) in SLUG_REPLACER_ENTRIES {
        s = s.replace(from, to);
    }
    // Then NFD decompose
    s = s.nfd().collect::<String>();
    // Remove combining marks (Mn category: Nonspacing Mark)
    s = s
        .chars()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>();
    // Apply camel-case splits
    s = apply_regex_replace(&s, SLUG_CAMEL_A, "$1 $2");
    s = apply_regex_replace(&s, SLUG_CAMEL_B, "$1 $2");
    s = apply_regex_replace(&s, SLUG_CAMEL_C, "$1 $2");
    s = apply_regex_replace(&s, SLUG_CAMEL_D, "$1 $2");
    // Lowercase BEFORE non-alnum replacement (uppercase letters are non-alnum in [^a-z\d])
    s = s.to_lowercase();
    // Replace non-alphanumeric runs with "-"
    s = apply_regex_replace(&s, SLUG_NON_ALNUM, "-");
    s.trim_matches('-').to_string()
}

fn apply_regex_replace(s: &str, pattern: &str, replacement: &str) -> String {
    let re = regex::Regex::new(pattern).unwrap();
    re.replace_all(s, replacement).to_string()
}

/// commandcodeSessionKey resolves a conversation-stable key for the commandcode
/// threadId/x-session-id pair. The upstream prompt cache is keyed on that
/// identity: the official CLI mints ONE uuid per conversation and reuses it for
/// every turn, and a fresh id per request kept cache reads at 0 across ~27k
/// requests on the upstream side (decolua/9router#5006). So the chain below
/// always ends in something conversation-stable — never a per-request random:
///
///  1. the client's session headers (req.SessionID: x-claude-code-session-id,
///     x-session-id, …)
///  2. session fields in the body — Claude Code carries its session in
///     metadata.user_id, OpenAI clients in prompt_cache_key/session_id/
///     conversation_id — which headers miss
///  3. the conversation prefix (system text + first user turn): constant while
///     later turns append
///  4. the connection id, so one connection keeps one warm cache
pub fn commandcode_session_key(body: &[u8], header_session: &str, connection_id: &str) -> String {
    if !header_session.is_empty() {
        return header_session.to_string();
    }
    if let Some(s) = commandcode_body_session(body) {
        return s;
    }
    if let Some(p) = commandcode_prefix_key(body) {
        return format!("prefix\0{}", p);
    }
    if !connection_id.is_empty() {
        return format!("conn\0{}", connection_id);
    }
    String::new()
}

static COMMANDCODE_CLAUDE_SESSION_RE: &str = r"(?i)_session_([0-9a-f][0-9a-f-]*)$";

/// commandcodeBodySession reads the client's own session declaration out of the
/// request body (the body is OpenAI-shaped here; headers are handled by the
/// caller). Claude Code embeds its session in metadata.user_id, either as
/// "..._session_<uuid>" or as a JSON string; OpenAI-style clients may set
/// prompt_cache_key/session_id/conversation_id directly.
pub fn commandcode_body_session(body: &[u8]) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    #[derive(serde::Deserialize)]
    struct Probe {
        prompt_cache_key: Option<String>,
        session_id: Option<String>,
        conversation_id: Option<String>,
        metadata: Option<Metadata>,
    }
    #[derive(serde::Deserialize)]
    struct Metadata {
        user_id: Option<String>,
    }
    let probe: Probe = match serde_json::from_slice(body) {
        Ok(p) => p,
        Err(_) => return None,
    };
    if let Some(uid) = probe.metadata.and_then(|m| m.user_id) {
        let uid = uid.trim();
        if !uid.is_empty() {
            let re = regex::Regex::new(COMMANDCODE_CLAUDE_SESSION_RE).unwrap();
            if let Some(caps) = re.captures(uid) {
                if let Some(m1) = caps.get(1) {
                    return Some(format!("claude\0{}", m1.as_str()));
                }
            }
            if uid.starts_with('{') {
                #[derive(serde::Deserialize)]
                struct Inner {
                    session_id: Option<String>,
                }
                if let Ok(parsed) = serde_json::from_str::<Inner>(uid) {
                    if let Some(sid) = parsed.session_id {
                        if !sid.is_empty() {
                            return Some(format!("claude\0{}", sid));
                        }
                    }
                }
            }
            return Some(format!("claude\0{}", uid));
        }
    }
    for v in [
        probe.prompt_cache_key.as_deref(),
        probe.session_id.as_deref(),
        probe.conversation_id.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let v = v.trim();
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    None
}

/// commandcodePrefixKey keys the conversation on its stable prefix — system
/// text plus the first user turn, joined the same way upstream's
/// commandCodeSession.js does ("\n\n" between system parts, "\0" before the
/// user turn). Later turns only append, so the prefix never changes mid-
/// conversation; a different first turn hashes differently.
pub fn commandcode_prefix_key(body: &[u8]) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    #[derive(serde::Deserialize)]
    struct Probe {
        system: Option<serde_json::Value>,
        messages: Option<Vec<Message>>,
    }
    #[derive(serde::Deserialize)]
    struct Message {
        role: String,
        content: serde_json::Value,
    }
    let probe: Probe = match serde_json::from_slice(body) {
        Ok(p) => p,
        Err(_) => return None,
    };
    let system = commandcode_flatten_content(probe.system.as_ref());
    let mut first_user = String::new();
    if let Some(messages) = probe.messages {
        for msg in messages {
            if msg.role == "user" {
                first_user = commandcode_flatten_content(Some(&msg.content));
                break;
            }
        }
    }
    if system.is_empty() && first_user.is_empty() {
        return None;
    }
    let input = format!("{}\n\n\0{}", system, first_user);
    let sum = Sha256::digest(input.as_bytes());
    Some(hex::encode(sum))
}

/// commandcodeFlattenContent renders string content or a text/image block array
/// as plain text (Claude Messages and OpenAI chat shapes share enough of it).
fn commandcode_flatten_content(raw: Option<&serde_json::Value>) -> String {
    let Some(raw) = raw else {
        return String::new();
    };
    if let Some(s) = raw.as_str() {
        return s.to_string();
    }
    if let Some(blocks) = raw.as_array() {
        let mut out = Vec::new();
        for block in blocks {
            if let Some(obj) = block.as_object() {
                if let Some(text) = obj.get("text").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        out.push(text.to_string());
                    }
                }
            }
        }
        return out.join("\n");
    }
    String::new()
}

/// commandcodeSessionUUID derives a deterministic UUID-shaped id from the
/// client session so one conversation keeps one threadId (prefix cache
/// friendly). The session key comes from commandcodeSessionKey; an empty one
/// yields a random UUID as a last resort.
pub fn commandcode_session_uuid(session_id: &str) -> String {
    if session_id.is_empty() {
        return uuid::Uuid::new_v4().to_string();
    }
    let sum = Sha256::digest(session_id.as_bytes());
    let h = hex::encode(sum);
    let n = hex_nibble(h.as_bytes()[16]);
    let v = "0123456789abcdef".as_bytes()[((n & 0x3) | 0x8) as usize] as char;
    format!(
        "{}-{}-4{}-{}{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        v,
        &h[17..20],
        &h[20..32]
    )
}

fn hex_nibble(c: u8) -> i32 {
    if c >= b'a' {
        return (c - b'a') as i32 + 10;
    }
    (c - b'0') as i32
}

/// is_combining_mark checks if a char is a Unicode Nonspacing Mark (Mn category).
fn is_combining_mark(c: char) -> bool {
    let cp = c as u32;
    matches!(cp,
        0x0300..=0x036F |
        0x1AB0..=0x1AFF |
        0x1DC0..=0x1DFF |
        0x20D0..=0x20FF |
        0xFE20..=0xFE2F
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_commandcode_slugify() {
        assert_eq!(
            commandcode_slugify("/home/u/My Project"),
            "home-u-my-project"
        );
        assert_eq!(commandcode_slugify("Hello World"), "hello-world");
        assert_eq!(commandcode_slugify(""), "");
    }

    #[test]
    fn test_commandcode_slugify_unicode() {
        assert_eq!(commandcode_slugify("äöü"), "aeoeue");
        assert_eq!(commandcode_slugify("ß"), "ss");
    }

    #[test]
    fn test_commandcode_project_slug() {
        let slug = commandcode_project_slug();
        assert!(!slug.is_empty());
        assert!(slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }

    #[test]
    fn test_commandcode_session_key_header_wins() {
        let result = commandcode_session_key(b"{}", "header-session", "conn-1");
        assert_eq!(result, "header-session");
    }

    #[test]
    fn test_commandcode_session_key_body_session() {
        let body = br#"{"session_id":"body-session"}"#;
        let result = commandcode_session_key(body, "", "");
        assert_eq!(result, "body-session");
    }

    #[test]
    fn test_commandcode_session_key_connection_id() {
        let result = commandcode_session_key(b"{}", "", "conn-1");
        assert_eq!(result, "conn\0conn-1");
    }

    #[test]
    fn test_commandcode_session_key_empty() {
        let result = commandcode_session_key(b"{}", "", "");
        assert!(result.is_empty());
    }

    #[test]
    fn test_commandcode_body_session_claude_uuid() {
        let body = br#"{"metadata":{"user_id":"foo_session_0123456789abcdef"}}"#;
        let result = commandcode_body_session(body);
        assert!(result.is_some());
        let r = result.unwrap();
        assert!(r.starts_with("claude\0"));
    }

    #[test]
    fn test_commandcode_body_session_prompt_cache_key() {
        let body = br#"{"prompt_cache_key":"cache-key-123"}"#;
        let result = commandcode_body_session(body);
        assert_eq!(result, Some("cache-key-123".to_string()));
    }

    #[test]
    fn test_commandcode_body_session_empty() {
        let result = commandcode_body_session(b"");
        assert!(result.is_none());
    }

    #[test]
    fn test_commandcode_prefix_key() {
        let body =
            br#"{"system":"system text","messages":[{"role":"user","content":"first user turn"}]}"#;
        let result = commandcode_prefix_key(body);
        assert!(result.is_some());
        let r = result.unwrap();
        assert_eq!(r.len(), 64); // sha256 hex = 64 chars
    }

    #[test]
    fn test_commandcode_prefix_key_empty() {
        let result = commandcode_prefix_key(b"{}");
        assert!(result.is_none());
    }

    #[test]
    fn test_commandcode_flatten_content() {
        assert_eq!(
            commandcode_flatten_content(Some(&serde_json::json!("plain text"))),
            "plain text"
        );
        let blocks = serde_json::json!([{"text": "part1"}, {"text": "part2"}]);
        assert_eq!(commandcode_flatten_content(Some(&blocks)), "part1\npart2");
        assert_eq!(commandcode_flatten_content(None), "");
    }

    #[test]
    fn test_commandcode_session_uuid_deterministic() {
        let id1 = commandcode_session_uuid("session-abc");
        let id2 = commandcode_session_uuid("session-abc");
        assert_eq!(id1, id2);
        assert_eq!(id1.len(), 36);
        assert!(id1.starts_with(&id1[0..8]));
    }

    #[test]
    fn test_commandcode_session_uuid_random_when_empty() {
        let id = commandcode_session_uuid("");
        assert_eq!(id.len(), 36);
        assert!(id.contains('-'));
    }

    #[test]
    fn test_hex_nibble() {
        assert_eq!(hex_nibble(b'0'), 0);
        assert_eq!(hex_nibble(b'9'), 9);
        assert_eq!(hex_nibble(b'a'), 10);
        assert_eq!(hex_nibble(b'f'), 15);
    }
}
