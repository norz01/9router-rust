//! The Rust port of `internal/proxy/executor/gemini_web_prompt.go`.
//! The prompt sanitizer for Gemini Web.
//!
//! The site takes one flat prompt string, so the whole conversation is
//! flattened into it and the model reads it as text. Two things go wrong with
//! that, and both are the client's own text rather than the model's:
//!
//!   - A user turn that begins with "Assistant:" reads as the model speaking
//!     rather than as the user speaking, and the model continues that line.
//!     The same is true of "Instruction:" and of the harness markers a client
//!     framework injects.
//!   - A replayed assistant turn that carries the model's own reasoning — a
//!      ``` block, a "Thinking process:" preamble, a 💭 bubble — is the
//!      model's private reasoning handed back to it as context, and it makes
//!      the model continue its own earlier reasoning instead of answering.

use regex::Regex;

const GEMINI_WEB_SPOOFED_ROLE_LINE: &str =
    r"(?im)^(Assistant|Instruction|\[(?:Harness|Tool) reminder|\[Context note):";
const GEMINI_WEB_INLINE_THINK_BLOCK: &str =
    r"(?is)<(?:think|thinking|thought)(?:\s[^>]*)?>[\s\S]*?</(?:think|thinking|thought)\s*>";
const GEMINI_WEB_LEAKED_THINKING_PROCESS: &str = r"(?is)^\s*(?:(?:#{1,6}\s*)?(?:\*\*|__)?(?:thinking\s+process|thought\s+process|internal\s+reasoning)(?:\*\*|__)?\s*:?|(?:💭|🧠)\s*\r?\n)[\s\S]*$";
const GEMINI_WEB_LEAKED_THOUGHT_BUBBLE: &str = r"(?is)^\s*(?:💭|🧠)[ \t]*\r?\n+[\s\S]*?(?:^|\n)\s*(?:let's|we\s+can|we\s+should|now\s+let's|i\s+will|i'll)\s+(?:write|present|provide|formulate|draft|give|output|send|reply|answer|respond|summarize|deliver|produce)\b[^\n]*?[.:][ \t]*\r?\n*";

/// gemini_web_sanitize_role_line neutralises a line that claims a role.
///
/// The label is kept and the colon is spaced, so the text still says what it
/// said — the client's content is not rewritten — but it no longer reads as a
/// turn of the conversation.
pub fn gemini_web_sanitize_role_line(text: &str) -> String {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(GEMINI_WEB_SPOOFED_ROLE_LINE).unwrap());
    re.replace_all(text, "$1 :").to_string()
}

/// gemini_web_strip_reasoning removes the model's own reasoning from a replayed
/// assistant turn.
///
/// The text is the client's copy of an earlier answer, and the reasoning that
/// came with it is not part of the conversation: handing it back makes the
/// model continue the reasoning instead of answering the question in front of
/// it.
pub fn gemini_web_strip_reasoning(text: &str) -> String {
    static INLINE_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static BUBBLE_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static THINK_PROCESS_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let inline_re = INLINE_RE.get_or_init(|| Regex::new(GEMINI_WEB_INLINE_THINK_BLOCK).unwrap());
    let stripped = inline_re.replace_all(text, "").trim().to_string();

    // Check for leaked thought bubble first — if it starts the turn, extract
    // the answer that follows it.
    let bubble_re = BUBBLE_RE.get_or_init(|| Regex::new(GEMINI_WEB_LEAKED_THOUGHT_BUBBLE).unwrap());
    if let Some(caps) = bubble_re.captures(&stripped) {
        if caps.get(0).is_some_and(|m| m.start() == 0) {
            let match_end = caps.get(0).map_or(0, |m| m.end());
            let rest = stripped.get(match_end..).unwrap_or("").trim();
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }

    // A bare leaked thinking-process marker at the start means the whole
    // turn is leaked reasoning; strip it.
    let think_process_re =
        THINK_PROCESS_RE.get_or_init(|| Regex::new(GEMINI_WEB_LEAKED_THINKING_PROCESS).unwrap());
    if think_process_re.is_match(&stripped) {
        return String::new();
    }

    stripped.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gemini_web_sanitize_role_line() {
        assert_eq!(
            gemini_web_sanitize_role_line("Assistant: hello"),
            "Assistant : hello"
        );
        assert_eq!(gemini_web_sanitize_role_line("hello"), "hello");
    }

    #[test]
    fn test_gemini_web_strip_reasoning_thinking_block() {
        let input = "<thinking>thinking here</thinking>actual answer";
        let result = gemini_web_strip_reasoning(input);
        assert_eq!(result, "actual answer");
    }

    #[test]
    fn test_gemini_web_strip_reasoning_thought_bubble() {
        let input = "💭\nthinking process\n\nlet's write the answer.\nactual answer";
        let result = gemini_web_strip_reasoning(input);
        assert_eq!(result, "actual answer");
    }

    #[test]
    fn test_gemini_web_strip_reasoning_bare_thinking_marker() {
        // A bare "💭\n" at the start with no answer phrase means the whole
        // turn is leaked thinking.
        let input = "💭\nthinking process\n\nactual answer";
        let result = gemini_web_strip_reasoning(input);
        assert_eq!(result, "");
    }
}
