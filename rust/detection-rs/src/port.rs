//! The Rust port of `internal/detection`.
//!
//! Detects loops in tool calls and extracts tool calls from OpenAI-style messages.

#![forbid(unsafe_code)]
#![allow(missing_docs)]

use serde_json::Value;

/// Severity levels for findings.
pub const SEVERITY_WARNING: &str = "warning";
pub const SEVERITY_CRITICAL: &str = "critical";

/// A finding from loop detection.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LoopFinding {
    pub rule: String,
    pub severity: String,
    pub message: String,
    pub tool: String,
    pub count: i32,
}

/// A tool call item.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolCallItem {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub error: String,
}

/// truncate_rune_safe limits a string to max_runes without splitting UTF-8 characters.
fn truncate_rune_safe(s: &str, max_runes: usize) -> String {
    if s.chars().count() <= max_runes {
        return s.to_string();
    }
    let runes: Vec<char> = s.chars().collect();
    format!("{}...", runes.into_iter().take(max_runes).collect::<String>())
}

/// clean_arg cleans and normalizes tool argument strings for comparison.
fn clean_arg(arg: &str) -> String {
    arg.trim().to_string()
}

/// DetectLoops runs smart deterministic detection rules over a list of tool calls
/// and errors. Focuses on the recent trailing window of the conversation to avoid
/// false positives on large codebases.
pub fn detect_loops(
    tools: Vec<ToolCallItem>,
    last_error: String,
) -> Result<Vec<LoopFinding>, String> {
    let mut findings: Vec<LoopFinding> = Vec::new();

    if tools.is_empty() {
        return Ok(findings);
    }

    // Focus detection on recent trailing window (up to last 15 tool calls)
    // so ancient exploratory sequences from 50 turns ago do not trigger warnings.
    const TRAILING_WINDOW_SIZE: usize = 15;
    let window: Vec<&ToolCallItem> = tools.iter().rev().take(TRAILING_WINDOW_SIZE).rev().collect();

    // Rule 1: consecutive_tool
    let mut i = 0;
    while i < window.len() {
        let name = &window[i].name;
        if name.is_empty() {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < window.len() && window[end].name == *name {
            end += 1;
        }
        let length = end - i;

        // Check if arguments are identical across the consecutive calls
        let first_arg = clean_arg(&window[i].arguments);
        let mut all_same_args = true;
        for k in window.iter().take(end).skip(i + 1) {
            if clean_arg(&k.arguments) != first_arg {
                all_same_args = false;
                break;
            }
        }

        if !all_same_args {
            i = end;
            continue;
        }
        if length >= 3 {
            // Stuck loop: exact same tool called with exact same arguments 3+ times
            findings.push(LoopFinding {
                rule: "consecutive_tool".to_string(),
                severity: SEVERITY_CRITICAL.to_string(),
                message: format!(
                    "Stuck loop: \"{}\" called with identical arguments {} times in a row",
                    name, length
                ),
                tool: name.clone(),
                count: length as i32,
            });
        }

        i = end;
    }

    // Rule 2: cycle_pattern (2-tool and 3-tool trailing cycles)
    for block in 2..=3 {
        // A cycle needs at least 2 full repetitions (block * 2) or 3 for 2-tool cycles
        let min_reps: usize = if block == 2 { 3 } else { 2 };
        let total_needed = block * min_reps;
        if window.len() < total_needed {
            continue;
        }
        let start = window.len() - total_needed;
        let mut repeated = true;
        let mut block_names: Vec<&str> = Vec::new();
        let mut distinct: std::collections::HashSet<&str> = std::collections::HashSet::new();

        for r in 0..min_reps {
            for k in 0..block {
                let curr = &window[start + r * block + k].name;
                if curr.is_empty() {
                    repeated = false;
                    break;
                }
                if r == 0 {
                    block_names.push(curr);
                    distinct.insert(curr);
                } else if curr != block_names[k] {
                    repeated = false;
                    break;
                }
            }
            if !repeated {
                break;
            }
        }

        if repeated && distinct.len() >= 2 {
            findings.push(LoopFinding {
                rule: "cycle_pattern".to_string(),
                severity: SEVERITY_CRITICAL.to_string(),
                message: format!(
                    "Possible loop: pattern [{}] repeated {} times",
                    block_names.join(", "),
                    min_reps
                ),
                count: min_reps as i32,
                tool: String::new(),
            });
        }
    }

    // Rule 3: repeated_error
    let mut err_counts: std::collections::HashMap<String, i32> = std::collections::HashMap::new();
    for t in &window {
        let err_text = t.error.trim();
        if err_text.is_empty() {
            continue;
        }
        let err_sig = truncate_rune_safe(err_text, 100);
        *err_counts.entry(err_sig).or_insert(0) += 1;
    }
    let last_err = last_error.trim();
    if !last_err.is_empty() {
        let err_sig = truncate_rune_safe(last_err, 100);
        *err_counts.entry(err_sig).or_insert(0) += 1;
    }

    // Sort error signatures for deterministic order
    let mut err_keys: Vec<&str> = err_counts.keys().map(|s| s.as_str()).collect();
    err_keys.sort();

    for err_sig in err_keys {
        let count = err_counts[err_sig];
        if count >= 3 {
            findings.push(LoopFinding {
                rule: "repeated_error".to_string(),
                severity: SEVERITY_CRITICAL.to_string(),
                message: format!("Error \"{}\" occurred {} times", err_sig, count),
                count,
                tool: String::new(),
            });
        }
    }

    Ok(findings)
}

/// ExtractToolCallsFromOpenAIMessages extracts tool calls from messages history.
/// Supports both OpenAI (tool_calls) and Anthropic Claude format
/// (tool_use/tool_result in content blocks).
pub fn extract_tool_calls_from_open_ai_messages(
    messages: Vec<Value>,
) -> Result<Vec<ToolCallItem>, String> {
    let mut tools: Vec<ToolCallItem> = Vec::new();
    let mut tool_index_by_id: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    for m in &messages {
        // 1. Direct ToolCalls on assistant message (OpenAI format)
        if let Some(tool_calls) = m.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tool_calls {
                let idx = tools.len();
                let tc_id = tc.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let name = tc
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let arguments = tc
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                tools.push(ToolCallItem {
                    id: tc_id.clone(),
                    name,
                    arguments,
                    error: String::new(),
                });
                if !tc_id.is_empty() {
                    tool_index_by_id.insert(tc_id, idx);
                }
            }
        }

        // 2. Content blocks (Anthropic tool_use or content array)
        if let Some(blocks) = m.get("content").and_then(|v| v.as_array()) {
            for b in blocks {
                let bm = match b.as_object() {
                    Some(o) => o,
                    None => continue,
                };
                let b_type = bm.get("type").and_then(|v| v.as_str()).unwrap_or("");

                match b_type {
                    "tool_use" => {
                        let name = bm
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let id = bm.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let args_str = bm
                            .get("input")
                            .map(|input| serde_json::to_string(input).unwrap_or_default())
                            .unwrap_or_default();
                        let idx = tools.len();
                        tools.push(ToolCallItem {
                            id: id.clone(),
                            name,
                            arguments: args_str,
                            error: String::new(),
                        });
                        if !id.is_empty() {
                            tool_index_by_id.insert(id, idx);
                        }
                    }
                    "tool_result" => {
                        let tool_use_id = bm
                            .get("tool_use_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let is_err = bm.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false);
                        let mut content_str = String::new();
                        if let Some(content) = bm.get("content") {
                            match content {
                                Value::String(s) => {
                                    content_str = s.clone();
                                }
                                Value::Array(subs) => {
                                    for sub in subs {
                                        if let Some(text) = sub.get("text").and_then(|v| v.as_str()) {
                                            content_str += text;
                                            content_str += " ";
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }

                        if is_genuine_error(&content_str, is_err) {
                            if let Some(target_idx) = tool_index_by_id.get(&tool_use_id).copied() {
                                if target_idx < tools.len() {
                                    tools[target_idx].error = content_str.clone();
                                }
                            } else if !tools.is_empty() {
                                let last_idx = tools.len() - 1;
                                tools[last_idx].error = content_str;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // 3. OpenAI tool role message
        if m.get("role").and_then(|v| v.as_str()) == Some("tool") && !tools.is_empty() {
            let content_str = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
            if is_genuine_error(content_str, false) {
                let tool_call_id = m
                    .get("tool_call_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if let Some(target_idx) = tool_index_by_id.get(tool_call_id).copied() {
                    if target_idx < tools.len() {
                        tools[target_idx].error = content_str.to_string();
                    }
                } else if !tools.is_empty() {
                    let last_idx = tools.len() - 1;
                    tools[last_idx].error = content_str.to_string();
                }
            }
        }
    }

    Ok(tools)
}

/// is_genuine_error reports whether content indicates a genuine error.
fn is_genuine_error(content: &str, is_err_flag: bool) -> bool {
    if is_err_flag {
        return true;
    }
    let lower = content.to_lowercase();
    for marker in [
        "exit code 1",
        "exit code 2",
        "exit code 127",
        "exit status",
        "command not found",
        "no such file or directory",
        "syntaxerror:",
        "typeerror:",
        "referenceerror:",
        "permission denied",
        "fatal error:",
        "panic:",
        "traceback (most recent call last):",
    ] {
        if lower.contains(marker) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_loops_empty() {
        let findings = detect_loops(vec![], String::new()).unwrap();
        assert!(findings.is_empty());
    }

    #[test]
    fn test_detect_loops_consecutive_tool() {
        let tools = vec![
            ToolCallItem {
                id: "1".to_string(),
                name: "read_file".to_string(),
                arguments: r#"{"/path": "/etc/passwd"}"#.to_string(),
                error: String::new(),
            },
            ToolCallItem {
                id: "2".to_string(),
                name: "read_file".to_string(),
                arguments: r#"{"/path": "/etc/passwd"}"#.to_string(),
                error: String::new(),
            },
            ToolCallItem {
                id: "3".to_string(),
                name: "read_file".to_string(),
                arguments: r#"{"/path": "/etc/passwd"}"#.to_string(),
                error: String::new(),
            },
        ];
        let findings = detect_loops(tools, String::new()).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "consecutive_tool");
        assert_eq!(findings[0].tool, "read_file");
        assert_eq!(findings[0].count, 3);
    }

    #[test]
    fn test_detect_loops_not_consecutive_different_args() {
        let tools = vec![
            ToolCallItem {
                id: "1".to_string(),
                name: "read_file".to_string(),
                arguments: r#"{"/path": "/etc/passwd"}"#.to_string(),
                error: String::new(),
            },
            ToolCallItem {
                id: "2".to_string(),
                name: "read_file".to_string(),
                arguments: r#"{"/path": "/etc/hosts"}"#.to_string(),
                error: String::new(),
            },
        ];
        let findings = detect_loops(tools, String::new()).unwrap();
        assert!(findings.is_empty());
    }

    #[test]
    fn test_extract_tool_calls_openai_format() {
        let messages = vec![serde_json::json!({
            "role": "assistant",
            "tool_calls": [
                {
                    "id": "call_1",
                    "function": {
                        "name": "get_weather",
                        "arguments": "{\"city\": \"London\"}"
                    }
                }
            ]
        })];
        let tools = extract_tool_calls_from_open_ai_messages(messages).unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].id, "call_1");
        assert_eq!(tools[0].name, "get_weather");
        assert_eq!(tools[0].arguments, r#"{"city": "London"}"#);
    }

    #[test]
    fn test_extract_tool_calls_anthropic_format() {
        let messages = vec![serde_json::json!({
            "role": "assistant",
            "content": [
                {
                    "type": "tool_use",
                    "id": "call_1",
                    "name": "get_weather",
                    "input": {"city": "London"}
                }
            ]
        })];
        let tools = extract_tool_calls_from_open_ai_messages(messages).unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].id, "call_1");
        assert_eq!(tools[0].name, "get_weather");
    }

    #[test]
    fn test_is_genuine_error() {
        assert!(is_genuine_error("command not found: foo", false));
        assert!(is_genuine_error("Exit code 1", false));
        assert!(!is_genuine_error("normal output", false));
        assert!(is_genuine_error("anything", true));
    }

    #[test]
    fn test_truncate_rune_safe() {
        assert_eq!(truncate_rune_safe("hello", 10), "hello");
        assert_eq!(truncate_rune_safe("hello world", 5), "hello...");
    }
}
