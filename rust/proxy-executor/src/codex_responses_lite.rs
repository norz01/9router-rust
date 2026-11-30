//! The Rust port of `internal/proxy/executor/codex_responses_lite.go`.
//! CodexResponsesLiteHeader and related helpers.
//!
//! Note: Full implementation pending port of translator functions
//! (translate_codex_claude_web_search, register_codex_hosted_web_search, etc.).

/// CodexResponsesLiteHeader is the header name for Codex Responses API lite mode.
pub const CODEX_RESPONSES_LITE_HEADER: &str = "x-openai-internal-codex-responses-lite";

/// codexResponsesLiteDefaultEffort is the effort a lite model gets when the
/// client asked for none; the classic models default to low instead.
pub const codex_responses_lite_default_effort: &str = "medium";

/// WithCodexLiteHeader preserves the caller's explicit Lite choice across routing.
pub fn with_codex_lite_header(ctx: &mut std::collections::HashMap<String, String>, value: &str) {
    if !strings_equal_fold(strings_trim_space(value), "true") {
        return;
    }
    ctx.insert("codex_lite".to_string(), "true".to_string());
}

/// codexLiteRequested reports whether the client asked for the lite variant.
pub fn codex_lite_requested(ctx: &std::collections::HashMap<String, String>) -> bool {
    ctx.get("codex_lite").map_or(false, |v| v == "true")
}

fn strings_equal_fold(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn strings_trim_space(s: &str) -> &str {
    s.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_codex_responses_lite_header() {
        assert_eq!(CODEX_RESPONSES_LITE_HEADER, "x-openai-internal-codex-responses-lite");
    }

    #[test]
    fn test_codex_lite_requested() {
        let mut ctx = std::collections::HashMap::new();
        ctx.insert("codex_lite".to_string(), "true".to_string());
        assert!(codex_lite_requested(&ctx));

        let mut ctx = std::collections::HashMap::new();
        ctx.insert("codex_lite".to_string(), "false".to_string());
        assert!(!codex_lite_requested(&ctx));
    }
}
