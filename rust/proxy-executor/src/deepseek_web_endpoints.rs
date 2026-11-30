//! The Rust port of `internal/proxy/executor/deepseek_web_endpoints.go`.
//! deepSeekEndpoints are the chat.deepseek.com API URLs one turn needs.
//! They are derived from the provider's configured BaseURL rather than hardcoded
//! per call.

const DEEP_SEEK_WEB_BASE: &str = "https://chat.deepseek.com";

/// deepSeekEndpoints are the chat.deepseek.com API URLs one turn needs.
#[derive(Debug, Clone)]
pub struct DeepSeekEndpoints {
    pub users_current: String,
    pub session_create: String,
    pub session_delete: String,
    pub pow_challenge: String,
    pub completion: String,
}

/// deepSeekEndpointsFor derives the endpoint set from a configured base URL.
///
/// The completion endpoint is <root>/chat/completion, so every sibling is the
/// same root with its last segment swapped. Deriving them rather than
/// concatenating a fixed /api/v0 prefix keeps the root whatever the connection
/// configured, which is what makes a baseUrl override work.
pub fn deep_seek_endpoints_for(base_url: &str) -> DeepSeekEndpoints {
    let completion = base_url.trim().trim_end_matches('/');

    const SUFFIX: &str = "/chat/completion";
    let root = completion.strip_suffix(SUFFIX).unwrap_or(completion);
    DeepSeekEndpoints {
        users_current: format!("{}/users/current", root),
        session_create: format!("{}/chat_session/create", root),
        session_delete: format!("{}/chat_session/delete", root),
        pow_challenge: format!("{}/chat/create_pow_challenge", root),
        completion: completion.to_string(),
    }
}

/// deepSeekOrigin returns the scheme://host the browser fingerprint headers must
/// name. A request whose Origin and Referer point at a different host than the
/// one it is sent to is the single most obvious sign of a scripted client, so
/// both follow whatever the connection configured.
pub fn deep_seek_origin(base_url: &str) -> String {
    let trimmed = base_url.trim();
    let (scheme, rest) = match trimmed.split_once("://") {
        Some((s, r)) => (s, r),
        None => return DEEP_SEEK_WEB_BASE.to_string(),
    };
    if let Some(slash) = rest.find('/') {
        return format!("{}://{}", scheme, &rest[..slash]);
    }
    format!("{}://{}", scheme, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deep_seek_endpoints_for() {
        let ep = deep_seek_endpoints_for("https://chat.deepseek.com/chat/completion");
        assert_eq!(ep.users_current, "https://chat.deepseek.com/users/current");
        assert_eq!(
            ep.session_create,
            "https://chat.deepseek.com/chat_session/create"
        );
        assert_eq!(
            ep.session_delete,
            "https://chat.deepseek.com/chat_session/delete"
        );
        assert_eq!(
            ep.pow_challenge,
            "https://chat.deepseek.com/chat/create_pow_challenge"
        );
        assert_eq!(ep.completion, "https://chat.deepseek.com/chat/completion");
    }

    #[test]
    fn test_deep_seek_endpoints_for_with_trailing_slash() {
        let ep = deep_seek_endpoints_for("https://chat.deepseek.com/chat/completion/");
        assert_eq!(ep.completion, "https://chat.deepseek.com/chat/completion");
        assert_eq!(ep.users_current, "https://chat.deepseek.com/users/current");
    }

    #[test]
    fn test_deep_seek_endpoints_for_custom_base() {
        let ep = deep_seek_endpoints_for("https://custom.deepseek.com/api/chat/completion");
        assert_eq!(
            ep.users_current,
            "https://custom.deepseek.com/api/users/current"
        );
        assert_eq!(
            ep.completion,
            "https://custom.deepseek.com/api/chat/completion"
        );
    }

    #[test]
    fn test_deep_seek_origin() {
        assert_eq!(
            deep_seek_origin("https://chat.deepseek.com/chat/completion"),
            "https://chat.deepseek.com"
        );
        assert_eq!(
            deep_seek_origin("https://chat.deepseek.com/"),
            "https://chat.deepseek.com"
        );
        assert_eq!(
            deep_seek_origin("https://custom.deepseek.com/path/to/completion"),
            "https://custom.deepseek.com"
        );
        assert_eq!(deep_seek_origin("invalid-url"), DEEP_SEEK_WEB_BASE);
    }
}
