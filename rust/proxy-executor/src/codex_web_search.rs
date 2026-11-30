//! The Rust port of `internal/proxy/executor/codex_web_search.go`.
//! Codex hosted web search handling: strips auto-injection markers, lifts
//! Lite-prefixed tools to top-level, translates Claude web_search tool
//! declarations to Codex-native format, and formats search results.

use proxy_executor_core::response_input_items;
use serde_json::Value;

/// codexWebSearchToolType is OpenAI's hosted search tool type. Lite cannot
/// execute it — a search call never comes back from the Lite transport — so a
/// request carrying it has to travel on regular Responses instead.
pub const CODEX_WEB_SEARCH_TOOL_TYPE: &str = "web_search";

/// codexAutoWebSearchFlag is the marker a caller sets to have hosted search
/// registered for it. It is consumed here and never forwarded.
pub const CODEX_AUTO_WEB_SEARCH_FLAG: &str = "_autoCodexWebSearch";

/// codexAdditionalToolsType is the Lite input prefix item that carries tools.
pub const CODEX_ADDITIONAL_TOOLS_TYPE: &str = "additional_tools";

/// codexClaudeWebSearchTool is Claude Code's hosted web search tool name. The
/// Codex backend speaks native web_search, so this declaration has to be
/// translated before the body reaches it.
pub const CODEX_CLAUDE_WEB_SEARCH_TOOL: &str = "web_search_20250305";

/// has_hosted_web_search reports whether a tool list asks for hosted search.
pub fn has_hosted_web_search(items: &[Value]) -> bool {
    for item in items {
        let m = match item.as_object() {
            Some(m) => m,
            None => continue,
        };
        if m.get("type").and_then(|v| v.as_str()) == Some(CODEX_WEB_SEARCH_TOOL_TYPE) {
            return true;
        }
    }
    false
}

/// tool_list_web_search reports whether whatever sits under key is a tool list
/// that asks for hosted search. A value of another shape answers false.
pub fn tool_list_web_search(key: &Value) -> bool {
    match response_input_items(key) {
        Some(items) => has_hosted_web_search(&items),
        None => false,
    }
}

/// codex_tool_key mirrors upstream's `${tool.type}:${tool.name ||
/// tool.function.name || ""}` dedupe key, so a tool declared both top-level
/// and inside a Lite prefix is registered once.
pub fn codex_tool_key(tool: &Value) -> String {
    let m = match tool.as_object() {
        Some(m) => m,
        None => return format!("\x00{}", tool.as_str().unwrap_or("")),
    };
    let kind = m.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let name = m.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let name = if name.is_empty() {
        if let Some(r#fn) = m.get("function").and_then(|v| v.as_object()) {
            r#fn.get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        }
    } else {
        name.to_string()
    };
    format!("{}:{}", kind, name)
}

/// register_codex_hosted_web_search consumes the auto-injection marker and
/// appends hosted search when the caller did not already list it. It reports
/// whether a tool was appended — either answer leaves the marker deleted,
// because it is ours and the Codex backend would reject the unknown field.
//
// This runs only on the Codex execution path.
pub fn register_codex_hosted_web_search(req: &mut Value) -> bool {
    let flag = req
        .get(CODEX_AUTO_WEB_SEARCH_FLAG)
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if let Some(m) = req.as_object_mut() {
        m.remove(CODEX_AUTO_WEB_SEARCH_FLAG);
    }
    if !flag || tool_list_web_search(req.get("tools").unwrap_or(&Value::Null)) {
        return false;
    }
    let tools = response_input_items(req.get("tools").unwrap_or(&Value::Null)).unwrap_or_default();
    let mut new_tools: Vec<Value> = Vec::with_capacity(tools.len() + 1);
    new_tools.extend(tools);
    new_tools.push(serde_json::json!({"type": CODEX_WEB_SEARCH_TOOL_TYPE}));
    if let Some(m) = req.as_object_mut() {
        m.insert("tools".to_string(), Value::Array(new_tools));
    }
    true
}

/// lift_codex_hosted_web_search moves a toolset out of a native Lite prefix and
/// onto the top-level tools field, because hosted search cannot run from the
/// prefix. Definitions already present top-level are not repeated: a body can
/// carry the same tool both ways after a replayed transcript, and the Codex
/// backend rejects a duplicate definition.
//
// It reports whether the body carries hosted search at all. The prefix is
/// dropped in that case, but the developer message that travelled beside it
/// stays in the input — losing it would drop the caller's own instructions,
// which upstream is explicit about preserving (its convertedLitePrefix guard
// only spares them from being replaced by the default instructions).
pub fn lift_codex_hosted_web_search(req: &mut Value) -> bool {
    let input = match response_input_items(req.get("input").unwrap_or(&Value::Null)) {
        Some(i) => i,
        None => return false,
    };
    let (prefix, _rest) = split_codex_lite_prefix(&input);
    if !tool_list_web_search(req.get("tools").unwrap_or(&Value::Null))
        && !prefixed_web_search(&prefix)
    {
        return false;
    }

    let top = response_input_items(req.get("tools").unwrap_or(&Value::Null)).unwrap_or_default();
    let mut merged: Vec<Value> = Vec::with_capacity(top.len() + input.len());
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for tool in &top {
        merged.push(tool.clone());
        seen.insert(codex_tool_key(tool));
    }
    for tools in &prefix {
        for tool in tools {
            let key = codex_tool_key(tool);
            if seen.contains(&key) {
                continue;
            }
            seen.insert(key);
            merged.push(tool.clone());
        }
    }

    if let Some(m) = req.as_object_mut() {
        m.insert("tools".to_string(), Value::Array(merged));
        m.insert(
            "input".to_string(),
            Value::Array(drop_codex_lite_prefix(&input)),
        );
    }
    true
}

/// split_codex_lite_prefix separates the input into the tool lists its
/// additional_tools items carry and the items that survive once those prefixes
/// are gone. Both slices alias the caller's items: a prefix the caller
/// supplied is forwarded exactly as it arrived.
pub fn split_codex_lite_prefix(input: &[Value]) -> (Vec<Vec<Value>>, Vec<Value>) {
    let mut rest: Vec<Value> = Vec::with_capacity(input.len());
    let mut prefix: Vec<Vec<Value>> = Vec::new();
    for item in input {
        let m = match item.as_object() {
            Some(m) => m,
            None => {
                rest.push(item.clone());
                continue;
            }
        };
        if m.get("type").and_then(|v| v.as_str()) != Some(CODEX_ADDITIONAL_TOOLS_TYPE) {
            rest.push(item.clone());
            continue;
        }
        if let Some(tools) = response_input_items(m.get("tools").unwrap_or(&Value::Null)) {
            prefix.push(tools);
        }
    }
    (prefix, rest)
}

/// prefixed_web_search reports whether any Lite prefix item asks for hosted
/// search — the one place a tool can be registered and never run.
pub fn prefixed_web_search(prefix: &[Vec<Value>]) -> bool {
    for tools in prefix {
        if has_hosted_web_search(tools) {
            return true;
        }
    }
    false
}

/// drop_codex_lite_prefix returns the input without its additional_tools items.
// It answers the original slice when there was no prefix to drop.
pub fn drop_codex_lite_prefix(input: &[Value]) -> Vec<Value> {
    let (_, rest) = split_codex_lite_prefix(input);
    if rest.len() == input.len() {
        input.to_vec()
    } else {
        rest
    }
}

/// translate_codex_claude_web_search converts Claude Code's web_search_20250305
// function tool declarations into Codex-native web_search tool declarations.
// It reports whether any tool was translated.
pub fn translate_codex_claude_web_search(req: &mut Value) -> bool {
    let tools = match response_input_items(req.get("tools").unwrap_or(&Value::Null)) {
        Some(t) => t,
        None => return false,
    };
    if tools.is_empty() {
        return false;
    }
    let mut changed = false;
    for i in 0..tools.len() {
        let tool = match tools[i].as_object() {
            Some(m) => m,
            None => continue,
        };
        if tool.get("type").and_then(|v| v.as_str()) != Some("function") {
            continue;
        }
        let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name != CODEX_CLAUDE_WEB_SEARCH_TOOL {
            continue;
        }
        if let Some(m) = req.as_object_mut() {
            if let Some(arr) = m.get_mut("tools").and_then(|v| v.as_array_mut()) {
                arr[i] = serde_json::json!({"type": CODEX_WEB_SEARCH_TOOL_TYPE});
            }
        }
        changed = true;
    }
    changed
}

/// translate_codex_claude_web_search_choice converts a forced tool choice that
/// names web_search_20250305 into Codex-native web_search choice. A plain string
/// choice ("required", "auto", "none") is left alone.
pub fn translate_codex_claude_web_search_choice(req: &mut Value) -> bool {
    let tc = match req.get("tool_choice") {
        Some(v) => v,
        None => return false,
    };
    let v = match tc.as_object() {
        Some(m) => m,
        None => return false,
    };
    if v.get("type").and_then(|v| v.as_str()) != Some("function") {
        return false;
    }
    let r#fn = match v.get("function").and_then(|v| v.as_object()) {
        Some(m) => m,
        None => return false,
    };
    if r#fn.get("name").and_then(|v| v.as_str()) != Some(CODEX_CLAUDE_WEB_SEARCH_TOOL) {
        return false;
    }
    if let Some(m) = req.as_object_mut() {
        m.insert(
            "tool_choice".to_string(),
            serde_json::json!({"type": CODEX_WEB_SEARCH_TOOL_TYPE}),
        );
    }
    true
}

/// format_web_search_results renders one Codex web search call's results as text
// with source citations, so a Claude Code client can read them as search
// blocks.
pub fn format_web_search_results(results: &Value) -> String {
    let items = match results.as_array() {
        Some(items) => items,
        None => return "".to_string(),
    };
    if items.is_empty() {
        return "".to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    for r in items {
        let result = match r.as_object() {
            Some(r) => r,
            None => continue,
        };
        let url = result.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let title = result.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let snippet = result.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
        if title.is_empty() && snippet.is_empty() && url.is_empty() {
            continue;
        }
        let mut b = String::new();
        if !title.is_empty() {
            b.push_str(title);
        }
        if !url.is_empty() {
            if !title.is_empty() {
                b.push_str(" (");
            } else if !b.is_empty() {
                b.push(' ');
            }
            b.push_str(url);
            if !title.is_empty() {
                b.push(')');
            }
        }
        if !snippet.is_empty() {
            if !b.is_empty() {
                b.push_str(": ");
            }
            b.push_str(snippet);
        }
        if !b.is_empty() {
            parts.push(b);
        }
    }
    if parts.is_empty() {
        return "".to_string();
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_has_hosted_web_search_true() {
        let items = vec![serde_json::json!({"type": "web_search"})];
        assert!(has_hosted_web_search(&items));
    }

    #[test]
    fn test_has_hosted_web_search_false() {
        let items = vec![
            serde_json::json!({"type": "function"}),
            serde_json::json!({"type": "other"}),
        ];
        assert!(!has_hosted_web_search(&items));
    }

    #[test]
    fn test_has_hosted_web_search_empty() {
        let items: Vec<Value> = vec![];
        assert!(!has_hosted_web_search(&items));
    }

    #[test]
    fn test_tool_list_web_search() {
        let key = serde_json::json!([{"type": "web_search"}]);
        assert!(tool_list_web_search(&key));
    }

    #[test]
    fn test_codex_tool_key_function() {
        let tool = serde_json::json!({"type": "function", "name": "my_tool"});
        assert_eq!(codex_tool_key(&tool), "function:my_tool");
    }

    #[test]
    fn test_codex_tool_key_no_name() {
        let tool = serde_json::json!({"type": "function"});
        assert_eq!(codex_tool_key(&tool), "function:");
    }

    #[test]
    fn test_codex_tool_key_non_object() {
        let tool = serde_json::json!("just_a_string");
        assert_eq!(codex_tool_key(&tool), "\x00just_a_string");
    }

    #[test]
    fn test_register_codex_hosted_web_search_no_flag() {
        let mut req = serde_json::json!({"tools": [{"type": "function"}]});
        let changed = register_codex_hosted_web_search(&mut req);
        assert!(!changed);
    }

    #[test]
    fn test_register_codex_hosted_web_search_adds() {
        let mut req = serde_json::json!({
            "_autoCodexWebSearch": true,
            "tools": [{"type": "function", "name": "existing"}]
        });
        let changed = register_codex_hosted_web_search(&mut req);
        assert!(changed);
        assert!(req.get("_autoCodexWebSearch").is_none());
        let tools = req.get("tools").and_then(|v| v.as_array()).unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[1]["type"], "web_search");
    }

    #[test]
    fn test_split_codex_lite_prefix() {
        let input = serde_json::from_str::<Vec<Value>>(
            r#"[
                {"type": "text", "text": "hello"},
                {"type": "additional_tools", "tools": [{"type": "function", "name": "tool1"}]},
                {"type": "text", "text": "world"}
            ]"#,
        )
        .unwrap();
        let (prefix, rest) = split_codex_lite_prefix(&input);
        assert_eq!(prefix.len(), 1);
        assert_eq!(prefix[0].len(), 1);
        assert_eq!(prefix[0][0]["name"], "tool1");
        assert_eq!(rest.len(), 2);
    }

    #[test]
    fn test_prefixed_web_search() {
        let prefix = vec![
            vec![serde_json::json!({"type": "function"})],
            vec![serde_json::json!({"type": "web_search"})],
        ];
        assert!(prefixed_web_search(&prefix));
    }

    #[test]
    fn test_drop_codex_lite_prefix() {
        let input = serde_json::from_str::<Vec<Value>>(
            r#"[
                {"type": "text", "text": "hello"},
                {"type": "additional_tools", "tools": []}
            ]"#,
        )
        .unwrap();
        let result = drop_codex_lite_prefix(&input);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0]["type"], "text");
    }

    #[test]
    fn test_translate_codex_claude_web_search() {
        let mut req = serde_json::json!({
            "tools": [
                {"type": "function", "name": "web_search_20250305"},
                {"type": "function", "name": "other_tool"}
            ]
        });
        let changed = translate_codex_claude_web_search(&mut req);
        assert!(changed);
        let tools = req.get("tools").and_then(|v| v.as_array()).unwrap();
        assert_eq!(tools[0]["type"], "web_search");
        assert_eq!(tools[1]["name"], "other_tool");
    }

    #[test]
    fn test_translate_codex_claude_web_search_choice() {
        let mut req = serde_json::json!({
            "tool_choice": {"type": "function", "function": {"name": "web_search_20250305"}}
        });
        let changed = translate_codex_claude_web_search_choice(&mut req);
        assert!(changed);
        assert_eq!(req["tool_choice"]["type"], "web_search");
    }

    #[test]
    fn test_format_web_search_results() {
        let results = serde_json::json!([
            {
                "url": "https://example.com",
                "title": "Example",
                "snippet": "An example site"
            }
        ]);
        let formatted = format_web_search_results(&results);
        assert!(formatted.contains("Example"));
        assert!(formatted.contains("https://example.com"));
        assert!(formatted.contains("An example site"));
    }

    #[test]
    fn test_format_web_search_results_empty() {
        let results = serde_json::json!([]);
        assert_eq!(format_web_search_results(&results), "");
    }
}
