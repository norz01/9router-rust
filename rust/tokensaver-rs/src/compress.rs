//! Foundational RTK primitives: protected-tool list, error-result detection,
//! and the tool-call map used by dedup and read-numbered.
//! Port of the foundation half of `internal/tokensaver/compress.go`.

use serde_json::Value;
use std::collections::HashMap;

pub const MinCompressSize: usize = 500;
///
/// Matched case-insensitively.
pub static PROTECTED_TOOLS: &[&str] = &[
    "read",
    "read_file",
    "readfile",
    "read_file_v2",
    "view_file",
    "grep",
    "edit",
    "write",
    "patch",
    "anchor",
    "glob",
    "view",
    "list_dir",
];

pub fn is_protected_tool(name: &str) -> bool {
    PROTECTED_TOOLS
        .iter()
        .any(|&t| t.eq_ignore_ascii_case(name))
}

fn is_error_tool_content(content: &Value) -> bool {
    let text = content.as_str().unwrap_or("");
    let trimmed = text.trim();
    for marker in ["Error:", "Exception:", "Traceback (most recent call last):"] {
        if trimmed.starts_with(marker) {
            return true;
        }
    }
    false
}

pub fn is_error_tool_result(m: &Value) -> bool {
    let Some(obj) = m.as_object() else {
        return false;
    };
    if obj
        .get("is_error")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return true;
    }
    if obj
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return true;
    }
    let status = obj.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if status.to_ascii_lowercase() == "error" {
        return true;
    }
    for key in ["content", "output", "text"] {
        if is_error_tool_content(obj.get(key).unwrap_or(&Value::Null)) {
            return true;
        }
    }
    false
}

fn command_from_decoded_args(args: &Value) -> String {
    for key in ["command", "cmd", "CommandLine"] {
        if let Some(s) = args.get(key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

pub fn command_from_tool_args(args: &Value) -> String {
    match args {
        Value::String(a) => {
            if a.is_empty() {
                return String::new();
            }
            if !a.contains("command")
                && !a.contains("Command")
                && !a.contains("cmd")
                && !a.contains("Cmd")
            {
                return String::new();
            }
            let decoded: Value = match serde_json::from_str(a) {
                Ok(v) => v,
                Err(_) => return String::new(),
            };
            command_from_decoded_args(&decoded)
        }
        Value::Object(_) => command_from_decoded_args(args),
        _ => String::new(),
    }
}

/// buildToolCallMap walks messages[]/input[] and builds call-id -> tool-name
/// and call-id -> command maps.
pub fn build_tool_call_map(items: &[Value]) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut tool_map = HashMap::new();
    let mut cmd_map = HashMap::new();
    for item in items {
        let obj = match item.as_object() {
            Some(o) => o,
            None => continue,
        };
        // Chat assistant tool_calls
        if let Some(tc_list) = obj.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tc_list {
                let tc_map = match tc.as_object() {
                    Some(m) => m,
                    None => continue,
                };
                let id = tc_map.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(fn_map) = tc_map.get("function").and_then(|v| v.as_object()) {
                    let name = fn_map.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    if !name.is_empty() && !id.is_empty() {
                        tool_map.insert(id.to_string(), name.to_string());
                    }
                    if !id.is_empty() {
                        let cmd =
                            command_from_tool_args(fn_map.get("arguments").unwrap_or(&Value::Null));
                        if !cmd.is_empty() {
                            cmd_map.insert(id.to_string(), cmd);
                        }
                    }
                }
            }
        }
        // Responses function_call
        if item.get("type").and_then(|v| v.as_str()) == Some("function_call") {
            let call_id = item.get("call_id").and_then(|v| v.as_str()).unwrap_or("");
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if !name.is_empty() && !call_id.is_empty() {
                tool_map.insert(call_id.to_string(), name.to_string());
            }
            if !call_id.is_empty() {
                let cmd = command_from_tool_args(item.get("arguments").unwrap_or(&Value::Null));
                if !cmd.is_empty() {
                    cmd_map.insert(call_id.to_string(), cmd);
                }
            }
        }
        // Claude tool_use in content array
        if let Some(content_arr) = obj.get("content").and_then(|v| v.as_array()) {
            for part in content_arr {
                let block = match part.as_object() {
                    Some(b) => b,
                    None => continue,
                };
                if block.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                    let id = block.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    let name = block.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    if !name.is_empty() && !id.is_empty() {
                        tool_map.insert(id.to_string(), name.to_string());
                    }
                    if !id.is_empty() {
                        let cmd =
                            command_from_tool_args(block.get("input").unwrap_or(&Value::Null));
                        if !cmd.is_empty() {
                            cmd_map.insert(id.to_string(), cmd);
                        }
                    }
                }
            }
        }
    }
    (tool_map, cmd_map)
}

/// bodyMentionsToolOutput is a cheap gate: returns true if the body might
/// contain tool output worth scanning.
pub fn body_mentions_tool_output(body: &[u8]) -> bool {
    if body.iter().any(|&b| b == b'\\') {
        return true;
    }
    for literal in [b"tool" as &[u8], b"function_call_output" as &[u8]] {
        if body.windows(literal.len()).any(|w| w == literal) {
            return true;
        }
    }
    false
}

/// compressToolText routes one tool-result payload.
pub fn compress_tool_text(
    text: &str,
    command: &str,
    tool_name: &str,
    cfg: &crate::config::RTKConfig,
) -> String {
    if !command.is_empty() {
        return crate::rtk::compress_text_with_command(text, command, cfg);
    }
    if !tool_name.is_empty() {
        return crate::rtk::compress_text_with_tool(text, tool_name, cfg);
    }
    crate::rtk::compress_text_with_command(text, "", cfg)
}

/// compressToolTextDetailed routes one tool-result payload with metrics.
pub fn compress_tool_text_detailed(
    text: &str,
    command: &str,
    tool_name: &str,
    cfg: &crate::config::RTKConfig,
) -> crate::rtk::RTKCompressResult {
    if !command.is_empty() {
        return crate::rtk::compress_text_detailed_with_command(text, command, cfg);
    }
    if !tool_name.is_empty() {
        return crate::rtk::compress_text_with_tool_detailed(text, tool_name, cfg);
    }
    crate::rtk::compress_text_detailed_with_command(text, "", cfg)
}

/// compressTextIfChanged compresses text and returns (result, did_change).
pub fn compress_text_if_changed(
    text: &str,
    command: &str,
    tool_name: &str,
    cfg: &crate::config::RTKConfig,
) -> (String, bool) {
    let next = compress_tool_text_detailed(text, command, tool_name, cfg).text;
    (next.clone(), next != text)
}

/// CompressMessages compresses tool_result content in LLM request bodies in-place.
pub fn compress_messages(body: &[u8]) -> (Vec<u8>, bool) {
    compress_messages_with_config(body, &crate::config::default_rtk_config())
}

/// CompressMessagesWithConfig compresses tool_result content in LLM request
/// bodies in-place using RTKConfig.
pub fn compress_messages_with_config(
    body: &[u8],
    cfg: &crate::config::RTKConfig,
) -> (Vec<u8>, bool) {
    if !body_mentions_tool_output(body) {
        return (body.to_vec(), false);
    }
    let mut raw_map: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (body.to_vec(), false),
    };
    if raw_map == Value::Null {
        return (body.to_vec(), false);
    }
    let Some(obj) = raw_map.as_object_mut() else {
        return (body.to_vec(), false);
    };

    let (key, items_value) = match obj.get("messages") {
        Some(v) => ("messages".to_string(), v.clone()),
        None => match obj.get("input") {
            Some(v) => ("input".to_string(), v.clone()),
            None => return (body.to_vec(), false),
        },
    };
    let Some(items_arr) = items_value.as_array() else {
        return (body.to_vec(), false);
    };
    if items_arr.is_empty() {
        return (body.to_vec(), false);
    }

    let tool_items: Vec<Value> = items_arr
        .iter()
        .filter(|v| v.is_object())
        .cloned()
        .collect();
    let (tool_map, cmd_map) = build_tool_call_map(&tool_items);
    let mut compressed = false;
    let mut new_items: Vec<Value> = Vec::with_capacity(items_arr.len());

    for msg in items_arr.iter() {
        let obj = match msg.as_object() {
            Some(o) => o,
            None => {
                new_items.push(msg.clone());
                continue;
            }
        };
        // OpenAI Responses: function_call_output
        if obj.get("type").and_then(|v| v.as_str()) == Some("function_call_output") {
            let mut new_msg = msg.clone();
            let name = obj
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut command = String::new();
            if let Some(call_id) = obj.get("call_id").and_then(|v| v.as_str()) {
                if name.is_empty() {
                    if let Some(n) = tool_map.get(call_id) {
                        command = n.clone();
                    }
                }
                if let Some(cmd) = cmd_map.get(call_id) {
                    command = cmd.clone();
                }
            }
            if is_error_tool_result(msg) || is_protected_tool(&name) {
                new_items.push(msg.clone());
                continue;
            }
            let mut did = false;
            if let Some(output) = obj.get("output").and_then(|v| v.as_str()) {
                if output.len() > MinCompressSize {
                    if let (next, true) = compress_text_if_changed(output, &command, &name, cfg) {
                        new_msg
                            .as_object_mut()
                            .unwrap()
                            .insert("output".to_string(), Value::String(next));
                        did = true;
                    }
                }
            } else if let Some(output_arr) = obj.get("output").and_then(|v| v.as_array()) {
                let mut new_out: Vec<Value> = Vec::with_capacity(output_arr.len());
                for part in output_arr.iter() {
                    let Some(part_map) = part.as_object() else {
                        new_out.push(part.clone());
                        continue;
                    };
                    let t = part_map.get("type").and_then(|v| v.as_str());
                    if t == Some("input_text") || t == Some("text") {
                        if let Some(text) = part_map.get("text").and_then(|v| v.as_str()) {
                            if text.len() > MinCompressSize {
                                if let (next, true) =
                                    compress_text_if_changed(text, &command, &name, cfg)
                                {
                                    let mut np = part_map.clone();
                                    np.insert("text".to_string(), Value::String(next));
                                    new_out.push(Value::Object(np));
                                    did = true;
                                    continue;
                                }
                            }
                        }
                    }
                    new_out.push(part.clone());
                }
                if did {
                    new_msg
                        .as_object_mut()
                        .unwrap()
                        .insert("output".to_string(), Value::Array(new_out));
                }
            }
            if did {
                compressed = true;
            }
            new_items.push(new_msg);
            continue;
        }

        // OpenAI tool message
        if obj.get("role").and_then(|v| v.as_str()) == Some("tool") {
            let mut new_msg = msg.clone();
            let name = obj
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut command = String::new();
            if let Some(call_id) = obj.get("tool_call_id").and_then(|v| v.as_str()) {
                if name.is_empty() {
                    if let Some(n) = tool_map.get(call_id) {
                        command = n.clone();
                    }
                }
                if let Some(cmd) = cmd_map.get(call_id) {
                    command = cmd.clone();
                }
            }
            if is_error_tool_result(msg) || is_protected_tool(&name) {
                new_items.push(msg.clone());
                continue;
            }
            let mut did = false;
            if let Some(content) = obj.get("content").and_then(|v| v.as_str()) {
                if content.len() > MinCompressSize {
                    if let (next, true) = compress_text_if_changed(content, &command, &name, cfg) {
                        new_msg
                            .as_object_mut()
                            .unwrap()
                            .insert("content".to_string(), Value::String(next));
                        did = true;
                    }
                }
            } else if let Some(content_arr) = obj.get("content").and_then(|v| v.as_array()) {
                let mut new_content: Vec<Value> = Vec::with_capacity(content_arr.len());
                for part in content_arr.iter() {
                    let Some(part_map) = part.as_object() else {
                        new_content.push(part.clone());
                        continue;
                    };
                    if part_map.get("type").and_then(|v| v.as_str()) != Some("text") {
                        new_content.push(part.clone());
                        continue;
                    }
                    if let Some(text) = part_map.get("text").and_then(|v| v.as_str()) {
                        if text.len() > MinCompressSize {
                            if let (next, true) =
                                compress_text_if_changed(text, &command, &name, cfg)
                            {
                                let mut np = part_map.clone();
                                np.insert("text".to_string(), Value::String(next));
                                new_content.push(Value::Object(np));
                                did = true;
                                continue;
                            }
                        }
                    }
                    new_content.push(part.clone());
                }
                if did {
                    new_msg
                        .as_object_mut()
                        .unwrap()
                        .insert("content".to_string(), Value::Array(new_content));
                }
            }
            if did {
                compressed = true;
            }
            new_items.push(new_msg);
            continue;
        }

        // Claude tool_result in content array
        if let Some(content_arr) = obj.get("content").and_then(|v| v.as_array()) {
            let mut new_msg = msg.clone();
            let mut new_content: Vec<Value> = Vec::with_capacity(content_arr.len());
            let mut block_did = false;
            for part in content_arr.iter() {
                let Some(block) = part.as_object() else {
                    new_content.push(part.clone());
                    continue;
                };
                if block.get("type").and_then(|v| v.as_str()) != Some("tool_result") {
                    new_content.push(part.clone());
                    continue;
                }
                let name = block
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let mut command = String::new();
                if let Some(tool_use_id) = block.get("tool_use_id").and_then(|v| v.as_str()) {
                    if name.is_empty() {
                        if let Some(n) = tool_map.get(tool_use_id) {
                            command = n.clone();
                        }
                    }
                    if let Some(cmd) = cmd_map.get(tool_use_id) {
                        command = cmd.clone();
                    }
                }
                if is_error_tool_result(part) || is_protected_tool(&name) {
                    new_content.push(part.clone());
                    continue;
                }
                if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
                    if text.len() > MinCompressSize {
                        if let (next, true) = compress_text_if_changed(text, &command, &name, cfg) {
                            let mut nb = block.clone();
                            nb.insert("text".to_string(), Value::String(next));
                            new_content.push(Value::Object(nb));
                            block_did = true;
                            continue;
                        }
                    }
                }
                if let Some(content) = block.get("content").and_then(|v| v.as_str()) {
                    if content.len() > MinCompressSize {
                        if let (next, true) =
                            compress_text_if_changed(content, &command, &name, cfg)
                        {
                            let mut nb = block.clone();
                            nb.insert("content".to_string(), Value::String(next));
                            new_content.push(Value::Object(nb));
                            block_did = true;
                            continue;
                        }
                    }
                } else if let Some(inner_arr) = block.get("content").and_then(|v| v.as_array()) {
                    let mut new_inner: Vec<Value> = Vec::with_capacity(inner_arr.len());
                    for inner_part in inner_arr.iter() {
                        let Some(inner_block) = inner_part.as_object() else {
                            new_inner.push(inner_part.clone());
                            continue;
                        };
                        if inner_block.get("type").and_then(|v| v.as_str()) != Some("text") {
                            new_inner.push(inner_part.clone());
                            continue;
                        }
                        if let Some(text) = inner_block.get("text").and_then(|v| v.as_str()) {
                            if text.len() > MinCompressSize {
                                if let (next, true) =
                                    compress_text_if_changed(text, &command, &name, cfg)
                                {
                                    let mut nb = inner_block.clone();
                                    nb.insert("text".to_string(), Value::String(next));
                                    new_inner.push(Value::Object(nb));
                                    block_did = true;
                                    continue;
                                }
                            }
                        }
                        new_inner.push(inner_part.clone());
                    }
                    if block_did {
                        let mut nb = block.clone();
                        nb.insert("content".to_string(), Value::Array(new_inner));
                        new_content.push(Value::Object(nb));
                        continue;
                    }
                }
                new_content.push(part.clone());
            }
            if block_did {
                new_msg
                    .as_object_mut()
                    .unwrap()
                    .insert("content".to_string(), Value::Array(new_content));
                compressed = true;
            }
            new_items.push(new_msg);
            continue;
        }

        new_items.push(msg.clone());
    }

    if !compressed {
        return (body.to_vec(), false);
    }

    obj.insert(key, Value::Array(new_items));
    match serde_json::to_vec(&raw_map) {
        Ok(out) => (out, true),
        Err(_) => (body.to_vec(), false),
    }
}

/// CompressText is the content-scoped legacy entry point.
pub fn compress_text(text: &str) -> String {
    if text.len() < MinCompressSize {
        return text.to_string();
    }
    crate::rtk::compress_text_with_command(text, "", &crate::config::default_rtk_config())
}
