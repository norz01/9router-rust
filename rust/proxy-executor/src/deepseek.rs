//! The Rust port of `internal/proxy/executor/deepseek.go`.
//! DeepSeek thinking mode handling: disable detection and tool_choice normalization.

use serde_json::Value;

use proxy_executor_core::marshal_stable;

/// deep_seek_thinking_disabled reports whether the request explicitly turns
/// DeepSeek's thinking mode off. V4 models think by default, so on the Chat
/// Completions wire the only ways to disable it are a top-level `thinking.type`
/// of "disabled" or a reasoning_effort of "none".
pub fn deep_seek_thinking_disabled(req_map: &Value) -> bool {
    if let Some(t) = req_map.get("thinking").and_then(|v| v.as_object()) {
        if let Some(typ) = t.get("type").and_then(|v| v.as_str()) {
            if typ == "disabled" {
                return true;
            }
        }
    }
    if let Some(effort) = req_map.get("reasoning_effort").and_then(|v| v.as_str()) {
        if effort == "none" {
            return true;
        }
    }
    false
}

/// normalize_deep_seek_thinking_tool_choice relaxes a forced tool_choice on requests
/// where DeepSeek's thinking mode stays active. The Chat Completions API rejects
/// every choice but "auto"/"none" while thinking is on: required and named
/// choices answer 400 "Thinking mode does not support this tool_choice"
/// (api-docs.deepseek.com). V4 models think by default, so a client that pins a
/// tool gets a hard failure unless the gateway downgrades the pin to "auto" —
/// the relaxation the official client applies (Pydantic AI sends
/// tool_choice="auto" on V4 requests for the same reason).
///
/// A request that explicitly disabled thinking keeps its forced choice.
pub fn normalize_deep_seek_thinking_tool_choice(body: &[u8]) -> Vec<u8> {
    let mut req_map: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return body.to_vec(),
    };

    let tc = match req_map.get("tool_choice") {
        Some(v) => v,
        None => return body.to_vec(),
    };
    if tc.is_null() {
        return body.to_vec();
    }
    if let Some(s) = tc.as_str() {
        if s == "auto" || s == "none" {
            return body.to_vec();
        }
    }
    if !req_map.get("tools").is_some() {
        // A forced choice with no tools declared cannot be pinned to anything,
        // and upstream accepts it (it reads as "use whatever exists", which is
        // nothing) — leave the body untouched.
        return body.to_vec();
    }
    if deep_seek_thinking_disabled(&req_map) {
        return body.to_vec();
    }
    req_map["tool_choice"] = Value::String("auto".to_string());
    marshal_stable(&req_map).unwrap_or_else(|_| body.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deep_seek_thinking_disabled_thinking_disabled() {
        let body: Value = serde_json::from_str(r#"{"thinking": {"type": "disabled"}}"#).unwrap();
        assert!(deep_seek_thinking_disabled(&body));
    }

    #[test]
    fn test_deep_seek_thinking_disabled_reasoning_effort_none() {
        let body: Value = serde_json::from_str(r#"{"reasoning_effort": "none"}"#).unwrap();
        assert!(deep_seek_thinking_disabled(&body));
    }

    #[test]
    fn test_deep_seek_thinking_disabled_thinking_enabled() {
        let body: Value = serde_json::from_str(r#"{"thinking": {"type": "enabled"}}"#).unwrap();
        assert!(!deep_seek_thinking_disabled(&body));
    }

    #[test]
    fn test_deep_seek_thinking_disabled_reasoning_effort_high() {
        let body: Value = serde_json::from_str(r#"{"reasoning_effort": "high"}"#).unwrap();
        assert!(!deep_seek_thinking_disabled(&body));
    }

    #[test]
    fn test_deep_seek_thinking_disabled_empty() {
        let body: Value = serde_json::from_str(r#"{}"#).unwrap();
        assert!(!deep_seek_thinking_disabled(&body));
    }

    #[test]
    fn test_normalize_deep_seek_thinking_tool_choice_auto() {
        let body = br#"{"tool_choice": "auto", "tools": [{"name": "my_tool"}]}"#;
        let result = normalize_deep_seek_thinking_tool_choice(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_normalize_deep_seek_thinking_tool_choice_none() {
        let body = br#"{"tool_choice": "none", "tools": [{"name": "my_tool"}]}"#;
        let result = normalize_deep_seek_thinking_tool_choice(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_normalize_deep_seek_thinking_tool_choice_forced() {
        let body = br#"{"tool_choice": "required", "tools": [{"name": "my_tool"}]}"#;
        let result = normalize_deep_seek_thinking_tool_choice(body);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["tool_choice"], "auto");
    }

    #[test]
    fn test_normalize_deep_seek_thinking_tool_choice_thinking_disabled() {
        let body = br#"{"tool_choice": "required", "tools": [{"name": "my_tool"}], "thinking": {"type": "disabled"}}"#;
        let result = normalize_deep_seek_thinking_tool_choice(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_normalize_deep_seek_thinking_tool_choice_no_tools() {
        let body = br#"{"tool_choice": "required"}"#;
        let result = normalize_deep_seek_thinking_tool_choice(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_normalize_deep_seek_thinking_tool_choice_invalid_json() {
        let body = b"not json";
        let result = normalize_deep_seek_thinking_tool_choice(body);
        assert_eq!(result, body);
    }
}
