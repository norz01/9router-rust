//! The Rust port of `internal/proxy/executor/deepseek.go`.
//! NormalizeDeepSeekThinkingToolChoice normalizes deepseek thinking tool choice.
//! deepSeekThinkingDisabled reports whether the request explicitly turns
//! DeepSeek's thinking mode off. V4 models think by default, so on the Chat
//! Completions wire the only ways to disable it are a top-level `thinking.type`
//! of "disabled" or a reasoning_effort of "none".

use serde_json::Value;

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

/// normalize_deepseek_thinking_tool_choice relaxes a forced tool_choice on
/// requests where DeepSeek's thinking mode stays active. The Chat Completions
/// API rejects every choice but "auto"/"none" while thinking is on: required
/// and named choices answer 400 "Thinking mode does not support this
/// tool_choice" (api-docs.deepseek.com). V4 models think by default, so a
/// client that pins a tool gets a hard failure unless the gateway downgrades
/// the pin to "auto" — the relaxation the official client applies.
///
/// A request that explicitly disabled thinking keeps its forced choice.
pub fn normalize_deepseek_thinking_tool_choice(body: &[u8]) -> Vec<u8> {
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
    serde_json::to_vec(&req_map).unwrap_or_else(|_| body.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_deepseek_thinking_tool_choice_forced_to_auto() {
        let body = r#"{"tool_choice":"required","tools":[{"type":"function","function":{"name":"f"}}],"model":"deepseek-chat"}"#;
        let result = normalize_deepseek_thinking_tool_choice(body.as_bytes());
        let result_str = String::from_utf8_lossy(&result);
        assert!(result_str.contains("\"tool_choice\":\"auto\""));
    }

    #[test]
    fn test_normalize_deepseek_thinking_tool_choice_already_auto() {
        let body =
            r#"{"tool_choice":"auto","tools":[{"type":"function","function":{"name":"f"}}]}"#;
        let result = normalize_deepseek_thinking_tool_choice(body.as_bytes());
        assert_eq!(result, body.as_bytes());
    }

    #[test]
    fn test_normalize_deepseek_thinking_tool_choice_thinking_disabled() {
        let body = r#"{"tool_choice":"required","thinking":{"type":"disabled"}}}"#;
        let result = normalize_deepseek_thinking_tool_choice(body.as_bytes());
        let result_str = String::from_utf8_lossy(&result);
        // thinking is disabled, so tool_choice stays "required"
        assert!(result_str.contains("\"tool_choice\":\"required\""));
    }

    #[test]
    fn test_normalize_deepseek_thinking_tool_choice_reasoning_effort_none() {
        let body = r#"{"tool_choice":"required","reasoning_effort":"none","tools":[{"type":"function","function":{"name":"f"}}]}"#;
        let result = normalize_deepseek_thinking_tool_choice(body.as_bytes());
        let result_str = String::from_utf8_lossy(&result);
        // reasoning_effort is none, thinking disabled, tool_choice stays
        assert!(result_str.contains("\"tool_choice\":\"required\""));
    }

    #[test]
    fn test_normalize_deepseek_thinking_tool_choice_no_tool_choice() {
        let body = r#"{"model":"deepseek-chat"}"#;
        let result = normalize_deepseek_thinking_tool_choice(body.as_bytes());
        assert_eq!(result, body.as_bytes());
    }

    #[test]
    fn test_normalize_deepseek_thinking_tool_choice_no_tools() {
        let body = r#"{"tool_choice":"required","model":"deepseek-chat"}"#;
        let result = normalize_deepseek_thinking_tool_choice(body.as_bytes());
        assert_eq!(result, body.as_bytes());
    }

    #[test]
    fn test_deep_seek_thinking_disabled_thinking_disabled() {
        let req = serde_json::json!({"thinking": {"type": "disabled"}});
        assert!(deep_seek_thinking_disabled(&req));
    }

    #[test]
    fn test_deep_seek_thinking_disabled_reasoning_effort_none() {
        let req = serde_json::json!({"reasoning_effort": "none"});
        assert!(deep_seek_thinking_disabled(&req));
    }

    #[test]
    fn test_deep_seek_thinking_disabled_not_disabled() {
        let req = serde_json::json!({"thinking": {"type": "enabled"}});
        assert!(!deep_seek_thinking_disabled(&req));
    }
}
