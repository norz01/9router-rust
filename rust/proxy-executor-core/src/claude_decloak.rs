//! The Rust port of `internal/proxy/executor/claude_decloak.go`.
//! DecloakClaudeResponseBody restores original tool names after Claude
//! tool-call cloaking.

use serde_json::Value;
use std::collections::HashMap;

/// Claude tool names declared as unusable decoys for OAuth cloaking.
/// Mirrors `CCDecoyTools` from the Go source.
const CLOAK_DECOY_TOOLS: &[&str] = &[
    "Task",
    "TaskOutput",
    "TaskStop",
    "TaskCreate",
    "TaskGet",
    "TaskUpdate",
    "TaskList",
    "Bash",
    "Glob",
    "Grep",
    "Read",
    "Edit",
    "Write",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
    "AskUserQuestion",
    "Skill",
    "EnterPlanMode",
    "ExitPlanMode",
];

const CLAUDE_TOOL_SUFFIX: &str = "_ide";

fn is_decoy_tool(name: &str) -> bool {
    CLOAK_DECOY_TOOLS.contains(&name)
}

/// strip_cloak_suffix recovers a tool name from a cloaked one when the map
/// misses it — the map is built per request, so a retry or a reconnect can
/// lose it and leave the client holding an unresolvable "<tool>_ide". Decoy
/// names are exempt: those are meant to reach the client unresolved so the
/// caller can see "tool unavailable" rather than a silent no-op.
fn strip_cloak_suffix(name: &str) -> Option<String> {
    if !name.ends_with(CLAUDE_TOOL_SUFFIX) || is_decoy_tool(name) {
        return None;
    }
    let original = name.trim_end_matches(CLAUDE_TOOL_SUFFIX);
    if original.is_empty() {
        return None;
    }
    Some(original.to_string())
}

/// decloak_claude_response_body replaces tool names that were cloaked to fit
/// the upstream's 64-character limit with their original names.
pub fn decloak_claude_response_body(
    body: &[u8],
    tool_name_map: &HashMap<String, String>,
) -> Vec<u8> {
    let mut resp: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return body.to_vec(),
    };

    let content = match resp.get_mut("content") {
        Some(Value::Array(arr)) => arr,
        _ => return body.to_vec(),
    };

    let mut has_valid_tools = false;
    let mut saw_decoy = false;
    let mut changed = false;

    for block in content.iter_mut() {
        let block = match block.as_object_mut() {
            Some(b) => b,
            None => continue,
        };
        if block.get("type").and_then(|v| v.as_str()) != Some("tool_use") {
            continue;
        }
        let name = match block.get("name").and_then(|v| v.as_str()) {
            Some(n) => n.to_string(),
            None => {
                has_valid_tools = true;
                continue;
            }
        };

        if let Some(orig) = tool_name_map.get(&name) {
            block.insert("name".to_string(), Value::String(orig.clone()));
            has_valid_tools = true;
            changed = true;
        } else if is_decoy_tool(&name) {
            block.insert("type".to_string(), Value::String("text".to_string()));
            block.insert(
                "text".to_string(),
                Value::String(format!("[Tool {} is unavailable]", name)),
            );
            block.remove("name");
            block.remove("input");
            block.remove("id");
            saw_decoy = true;
            changed = true;
        } else if let Some(stripped) = strip_cloak_suffix(&name) {
            block.insert("name".to_string(), Value::String(stripped));
            has_valid_tools = true;
            changed = true;
        } else {
            has_valid_tools = true;
        }
    }

    if !has_valid_tools && saw_decoy {
        if let Some(obj) = resp.as_object_mut() {
            if obj.get("stop_reason").and_then(|v| v.as_str()) == Some("tool_use") {
                obj.insert(
                    "stop_reason".to_string(),
                    Value::String("end_turn".to_string()),
                );
                changed = true;
            }
        }
    }

    if !changed {
        return body.to_vec();
    }

    serde_json::to_vec(&resp).unwrap_or_else(|_| body.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decloak_claude_response_body() {
        let body = br#"{"content":[{"type":"tool_use","name":"my_tool_ide","id":"1","input":{}}],"stop_reason":"tool_use"}"#;
        let mut map = HashMap::new();
        map.insert("my_tool_ide".to_string(), "my_tool".to_string());
        let result = decloak_claude_response_body(body, &map);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["content"][0]["name"], "my_tool");
        assert_eq!(parsed["stop_reason"], "tool_use");
    }

    #[test]
    fn test_decloak_claude_response_body_suffix_fallback() {
        // No map entry — suffix fallback strips "_ide".
        let body = br#"{"content":[{"type":"tool_use","name":"my_tool_ide","id":"1","input":{}}],"stop_reason":"tool_use"}"#;
        let map = HashMap::new();
        let result = decloak_claude_response_body(body, &map);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["content"][0]["name"], "my_tool");
    }

    #[test]
    fn test_decloak_claude_response_body_decoy_tool() {
        // A decoy tool name (without suffix) becomes a text block.
        let body = br#"{"content":[{"type":"tool_use","name":"Bash","id":"1","input":{}}],"stop_reason":"tool_use"}"#;
        let map = HashMap::new();
        let result = decloak_claude_response_body(body, &map);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["content"][0]["type"], "text");
        assert!(
            parsed["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Bash")
        );
        assert!(parsed["content"][0].get("name").is_none());
        assert_eq!(parsed["stop_reason"], "end_turn");
    }

    #[test]
    fn test_decloak_claude_response_body_invalid_json() {
        let body = b"not json";
        let map = HashMap::new();
        let result = decloak_claude_response_body(body, &map);
        assert_eq!(result, body);
    }

    #[test]
    fn test_decloak_claude_response_body_no_content() {
        let body = br#"{"stop_reason":"tool_use"}"#;
        let map = HashMap::new();
        let result = decloak_claude_response_body(body, &map);
        assert_eq!(result, body);
    }

    #[test]
    fn test_decloak_claude_response_body_empty_map_still_strips_suffix() {
        // Empty map — suffix fallback still works.
        let body = br#"{"content":[{"type":"tool_use","name":"Read_ide","id":"1","input":{}}]}"#;
        let map = HashMap::new();
        let result = decloak_claude_response_body(body, &map);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["content"][0]["name"], "Read");
    }
}
