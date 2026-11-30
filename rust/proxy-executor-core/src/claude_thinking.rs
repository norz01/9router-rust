//! The Rust port of `internal/proxy/executor/claude_thinking.go`.
//! SanitizeClaudeThinkingBody and WantsThinkingSummaries.
//!
//! Claude decides whether the thinking *text* comes back at all, not just
//! whether thinking runs: a thinking block is returned as a signature only unless
//! the request asks for `thinking.display: "summarized"`. OpenAI-shaped clients
//! have no such field — their only way to ask for reasoning is `reasoning_effort`
//! (Chat Completions) or `reasoning.summary` (Responses) — so that intent has to
//! be captured during translation, before the OpenAI-only keys are stripped.

use serde_json::Value;

/// SanitizeClaudeThinking normalizes the thinking object for Anthropic Messages API:
///
///   - Removes `display` if thinking type is "disabled" (Anthropic rejects display with disabled)
///   - Normalizes invalid `display` values: on adaptive thinking, Anthropic returns 400
///     (thinking.adaptive.display: Input should be 'summarized', 'omitted') for anything other
///     than 'summarized' or 'omitted'. Experimental client values like 'updates' or 'highlights'
///     are clamped to 'summarized'.
///
/// Returns true if the body was changed.
pub fn sanitize_claude_thinking(req_map: &mut Value) -> bool {
    let thinking = match req_map.get_mut("thinking") {
        Some(Value::Object(t)) => t,
        _ => return false,
    };

    let t_type = thinking.get("type").and_then(|v| v.as_str()).unwrap_or("");

    if t_type == "disabled" {
        if thinking.contains_key("display") {
            thinking.remove("display");
            return true;
        }
        return false;
    }

    if let Some(d) = thinking.get("display").and_then(|v| v.as_str()) {
        if !d.is_empty() {
            let norm = d.trim().to_lowercase();
            if norm == "summarized" || norm == "omitted" {
                return false;
            }
            if t_type == "adaptive" {
                let new_display = if matches!(norm.as_str(), "none" | "off" | "hidden" | "false") {
                    "omitted"
                } else {
                    "summarized"
                };
                thinking.insert(
                    "display".to_string(),
                    Value::String(new_display.to_string()),
                );
                return true;
            }
            // Non-adaptive thinking: clamp experimental values that Anthropic rejects
            if norm == "updates" || norm == "highlights" {
                thinking.insert(
                    "display".to_string(),
                    Value::String("summarized".to_string()),
                );
                return true;
            }
        }
    }
    false
}

/// SanitizeClaudeThinkingBody runs SanitizeClaudeThinking on raw JSON bytes.
pub fn sanitize_claude_thinking_body(body: &[u8]) -> Vec<u8> {
    let mut req_map: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return body.to_vec(),
    };
    if !sanitize_claude_thinking(&mut req_map) {
        return body.to_vec();
    }
    serde_json::to_vec(&req_map).unwrap_or_else(|_| body.to_vec())
}

/// WantsThinkingSummaries reports whether a Claude-shaped request body asks for
/// thinking text. Callers use it to drop the redact-thinking beta flag, which
/// asks Anthropic for signature-only thinking blocks and would blank the very
/// summaries the client requested.
pub fn wants_thinking_summaries(body: &[u8]) -> bool {
    let req_map: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let thinking = match req_map.get("thinking") {
        Some(Value::Object(t)) => t,
        _ => return false,
    };
    thinking.get("display").and_then(|v| v.as_str()) == Some("summarized")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_claude_thinking_body() {
        let body = br#"{"thinking":{"type":"enabled","display":"updates"}}"#;
        let result = sanitize_claude_thinking_body(body);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["thinking"]["display"], "summarized");
    }

    #[test]
    fn test_sanitize_claude_thinking_body_disabled_with_display() {
        let body = br#"{"thinking":{"type":"disabled","display":"summarized"}}"#;
        let result = sanitize_claude_thinking_body(body);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert!(parsed["thinking"].get("display").is_none());
    }

    #[test]
    fn test_sanitize_claude_thinking_body_no_change() {
        let body = br#"{"thinking":{"type":"enabled","display":"summarized"}}"#;
        let result = sanitize_claude_thinking_body(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_sanitize_claude_thinking_body_adaptive_clamp() {
        let body = br#"{"thinking":{"type":"adaptive","display":"highlights"}}"#;
        let result = sanitize_claude_thinking_body(body);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["thinking"]["display"], "summarized");
    }

    #[test]
    fn test_sanitize_claude_thinking_body_adaptive_none() {
        let body = br#"{"thinking":{"type":"adaptive","display":"none"}}"#;
        let result = sanitize_claude_thinking_body(body);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["thinking"]["display"], "omitted");
    }

    #[test]
    fn test_sanitize_claude_thinking_body_invalid_json() {
        let body = b"not json";
        let result = sanitize_claude_thinking_body(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_wants_thinking_summaries() {
        assert!(wants_thinking_summaries(
            br#"{"thinking":{"display":"summarized"}}"#
        ));
        assert!(!wants_thinking_summaries(
            br#"{"thinking":{"display":"omitted"}}"#
        ));
        assert!(!wants_thinking_summaries(b"hello"));
        assert!(!wants_thinking_summaries(br#"{}"#));
    }

    #[test]
    fn test_wants_thinking_summaries_no_thinking() {
        assert!(!wants_thinking_summaries(br#"{"model":"claude-3"}"#));
    }
}
