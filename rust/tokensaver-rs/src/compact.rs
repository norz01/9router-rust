//! Dynamic context compaction: EstimateTokens and CompactContextByBudget.
//! Port of `internal/tokensaver/compact.go`.

use serde_json::Value;

/// Default fraction of the model context window after which compaction
/// triggers (85%).
pub const DefaultContextBudgetRatio: f64 = 0.85;
/// Default number of recent turns protected from compaction.
pub const DefaultPreserveRecentTurns: usize = 2;
/// Minimum byte size for a tool output to be considered for compaction.
pub const MinCompactionOutputSize: usize = 200;

/// CompactContextOptions holds configuration for dynamic context compaction.
#[derive(Clone, Debug, Default)]
pub struct CompactContextOptions {
    pub model_context_window: usize,
    pub budget_tokens: usize,
    pub budget_ratio: f64,
    pub preserve_recent_turns: usize,
}

/// CompactContextResult summarizes the outcome of dynamic context compaction.
#[derive(Clone, Debug, Default)]
pub struct CompactContextResult {
    pub compacted: bool,
    pub estimated_before: usize,
    pub estimated_after: usize,
    pub compacted_outputs: usize,
    pub compacted_bytes: usize,
}

/// EstimateTokens calculates a fast, conservative token estimate (~4 chars/token).
pub fn estimate_tokens(b: &[u8]) -> usize {
    if b.is_empty() {
        return 0;
    }
    (b.len() + 3) / 4
}

fn msg_role(msg: &Value) -> String {
    msg.get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn msg_type(msg: &Value) -> String {
    msg.get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn is_tool_result_item(msg: &Value) -> bool {
    if msg_type(msg) == "function_call_output" {
        return true;
    }
    if let Some(content) = msg.get("content").and_then(|v| v.as_array()) {
        for part in content {
            if let Some(pm) = part.as_object() {
                if pm.get("type").and_then(|v| v.as_str()) == Some("tool_result") {
                    return true;
                }
            }
        }
    }
    msg_role(msg) == "tool"
}

fn assistant_requests_tools(msg: &Value) -> bool {
    if msg_type(msg) == "function_call" {
        return true;
    }
    if let Some(calls) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        if !calls.is_empty() {
            return true;
        }
    }
    if let Some(content) = msg.get("content").and_then(|v| v.as_array()) {
        for part in content {
            if let Some(pm) = part.as_object() {
                if pm.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                    return true;
                }
            }
        }
    }
    false
}

fn format_compacted_summary(text: &str) -> String {
    let original_bytes = text.len();
    let lines: Vec<&str> = text.split('\n').collect();
    let line_count = lines.len();

    const HEAD_PREVIEW_LINES: usize = 3;
    const TAIL_PREVIEW_LINES: usize = 2;
    const HEAD_CHARS: usize = 80;
    const TAIL_CHARS: usize = 40;

    if line_count <= HEAD_PREVIEW_LINES + TAIL_PREVIEW_LINES {
        let runes: Vec<char> = text.chars().collect();
        if runes.len() > HEAD_CHARS + TAIL_CHARS {
            let head: String = runes[..HEAD_CHARS].iter().collect();
            let tail: String = runes[runes.len() - TAIL_CHARS..].iter().collect();
            return format!(
                "{}\n[output compacted: {} bytes, {} lines omitted]\n{}",
                head, original_bytes, line_count, tail
            );
        }
        return format!("[output compacted: {} bytes]", original_bytes);
    }

    let head = lines[..HEAD_PREVIEW_LINES].join("\n");
    let tail = lines[line_count - TAIL_PREVIEW_LINES..].join("\n");
    format!(
        "{}\n[output compacted: {} bytes, {} lines omitted]\n{}",
        head,
        original_bytes,
        line_count - HEAD_PREVIEW_LINES - TAIL_PREVIEW_LINES,
        tail
    )
}

/// Compact one message's tool outputs, returning (count, bytes saved).
fn compact_message_tool_outputs(msg: &mut Value) -> (usize, usize) {
    let mut compacted = 0usize;
    let mut compacted_bytes = 0usize;

    // 1. OpenAI Responses: function_call_output
    if msg.get("type").and_then(|v| v.as_str()) == Some("function_call_output") {
        if let Some(out_str) = msg.get("output").and_then(|v| v.as_str()) {
            if out_str.len() >= MinCompactionOutputSize {
                let summary = format_compacted_summary(out_str);
                let saved = out_str.len() - summary.len();
                msg.as_object_mut()
                    .unwrap()
                    .insert("output".to_string(), Value::String(summary));
                compacted += 1;
                compacted_bytes += saved;
            }
        } else if let Some(out_arr) = msg.get_mut("output").and_then(|v| v.as_array_mut()) {
            for i in 0..out_arr.len() {
                if let Some(part) = out_arr.get_mut(i) {
                    if let Some(part_map) = part.as_object() {
                        let t = part_map.get("type").and_then(|v| v.as_str());
                        if t == Some("input_text") || t == Some("text") {
                            if let Some(text) = part_map.get("text").and_then(|v| v.as_str()) {
                                if text.len() >= MinCompactionOutputSize {
                                    let summary = format_compacted_summary(text);
                                    let saved = text.len() - summary.len();
                                    if let Some(pm) = part.as_object_mut() {
                                        pm.insert("text".to_string(), Value::String(summary));
                                    }
                                    compacted += 1;
                                    compacted_bytes += saved;
                                }
                            }
                        }
                    }
                }
            }
        }
        return (compacted, compacted_bytes);
    }

    // 2. OpenAI Chat Completions: role == "tool"
    if msg_role(msg) == "tool" {
        if let Some(content) = msg.get("content").and_then(|v| v.as_str()) {
            if content.len() >= MinCompactionOutputSize {
                let summary = format_compacted_summary(content);
                let saved = content.len() - summary.len();
                msg.as_object_mut()
                    .unwrap()
                    .insert("content".to_string(), Value::String(summary));
                compacted += 1;
                compacted_bytes += saved;
            }
        } else if let Some(content_arr) = msg.get_mut("content").and_then(|v| v.as_array_mut()) {
            for i in 0..content_arr.len() {
                if let Some(part) = content_arr.get_mut(i) {
                    if part.get("type").and_then(|v| v.as_str()) == Some("text") {
                        if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                            if text.len() >= MinCompactionOutputSize {
                                let summary = format_compacted_summary(text);
                                let saved = text.len() - summary.len();
                                part.as_object_mut()
                                    .unwrap()
                                    .insert("text".to_string(), Value::String(summary));
                                compacted += 1;
                                compacted_bytes += saved;
                            }
                        }
                    }
                }
            }
        }
        return (compacted, compacted_bytes);
    }

    // 3. Claude tool_result inside content array
    if let Some(content_arr) = msg.get_mut("content").and_then(|v| v.as_array_mut()) {
        for i in 0..content_arr.len() {
            let Some(block) = content_arr.get_mut(i) else {
                continue;
            };
            if block.get("type").and_then(|v| v.as_str()) != Some("tool_result") {
                continue;
            }
            if is_error_tool_result(block) {
                continue;
            }
            if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
                if text.len() >= MinCompactionOutputSize {
                    let summary = format_compacted_summary(text);
                    let saved = text.len() - summary.len();
                    block
                        .as_object_mut()
                        .unwrap()
                        .insert("text".to_string(), Value::String(summary));
                    compacted += 1;
                    compacted_bytes += saved;
                }
            }
            if let Some(content) = block.get("content").and_then(|v| v.as_str()) {
                if content.len() >= MinCompactionOutputSize {
                    let summary = format_compacted_summary(content);
                    let saved = content.len() - summary.len();
                    block
                        .as_object_mut()
                        .unwrap()
                        .insert("content".to_string(), Value::String(summary));
                    compacted += 1;
                    compacted_bytes += saved;
                }
            } else if let Some(inner_arr) = block.get_mut("content").and_then(|v| v.as_array_mut())
            {
                for j in 0..inner_arr.len() {
                    if let Some(inner_block) = inner_arr.get_mut(j) {
                        if inner_block.get("type").and_then(|v| v.as_str()) == Some("text") {
                            if let Some(text) = inner_block.get("text").and_then(|v| v.as_str()) {
                                if text.len() >= MinCompactionOutputSize {
                                    let summary = format_compacted_summary(text);
                                    let saved = text.len() - summary.len();
                                    inner_block
                                        .as_object_mut()
                                        .unwrap()
                                        .insert("text".to_string(), Value::String(summary));
                                    compacted += 1;
                                    compacted_bytes += saved;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    (compacted, compacted_bytes)
}

fn is_error_tool_result(m: &Value) -> bool {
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

/// CompactContextByBudget compacts intermediate tool outputs when estimated
/// tokens exceed the model context budget threshold.
pub fn compact_context_by_budget(
    body: &[u8],
    opts: CompactContextOptions,
) -> (Vec<u8>, CompactContextResult) {
    let mut result = CompactContextResult {
        estimated_before: estimate_tokens(body),
        ..Default::default()
    };
    result.estimated_after = result.estimated_before;

    let mut threshold = opts.budget_tokens;
    if threshold == 0 && opts.model_context_window > 0 {
        let mut ratio = opts.budget_ratio;
        if ratio <= 0.0 {
            ratio = DefaultContextBudgetRatio;
        }
        threshold = ((opts.model_context_window as f64) * ratio) as usize;
    }

    if threshold == 0 || result.estimated_before <= threshold {
        return (body.to_vec(), result);
    }

    let mut preserve_turns = opts.preserve_recent_turns;
    if preserve_turns == 0 {
        preserve_turns = DefaultPreserveRecentTurns;
    }

    let mut raw_map: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (body.to_vec(), result),
    };
    let Some(obj) = raw_map.as_object_mut() else {
        return (body.to_vec(), result);
    };

    let mut key = "messages";
    let items_bytes = match obj.get("messages") {
        Some(v) => v.clone(),
        None => {
            key = "input";
            match obj.get("input") {
                Some(v) => v.clone(),
                None => return (body.to_vec(), result),
            }
        }
    };
    if items_bytes.as_array().map_or(true, |a| a.is_empty()) {
        return (body.to_vec(), result);
    }

    let mut items: Vec<Value> = match serde_json::from_value(items_bytes.clone()) {
        Ok(v) => v,
        Err(_) => return (body.to_vec(), result),
    };

    let cutoff_index = compute_compaction_cutoff(&items, preserve_turns);
    if cutoff_index == 0 {
        return (body.to_vec(), result);
    }

    let mut compacted_count = 0usize;
    let mut total_compacted_bytes = 0usize;
    let mut first_user_seen = false;
    for i in 0..cutoff_index {
        let Some(msg) = items.get_mut(i) else {
            continue;
        };
        let role = msg_role(msg);
        if role == "system" || role == "developer" {
            continue;
        }
        if role == "user" && !first_user_seen {
            first_user_seen = true;
            continue;
        }
        let (c, b) = compact_message_tool_outputs(msg);
        compacted_count += c;
        total_compacted_bytes += b;
    }

    if compacted_count == 0 {
        return (body.to_vec(), result);
    }

    let new_items = serde_json::to_value(&items).unwrap_or(items_bytes);
    obj.insert(key.to_string(), new_items);

    let out = serde_json::to_vec(&raw_map).unwrap_or_else(|_| body.to_vec());

    result.compacted = true;
    result.compacted_outputs = compacted_count;
    result.compacted_bytes = total_compacted_bytes;
    result.estimated_after = estimate_tokens(&out);
    (out, result)
}

fn compute_compaction_cutoff(items: &[Value], preserve_turns: usize) -> usize {
    let n = items.len();
    if n <= 1 {
        return 0;
    }
    let mut turns_found = 0usize;
    let mut cutoff = n;
    for i in (0..n).rev() {
        let msg = &items[i];
        let role = msg_role(msg);
        let msg_type = msg_type(msg);
        if role == "assistant" || role == "user" || msg_type == "message" {
            turns_found += 1;
            cutoff = i;
            if turns_found >= preserve_turns {
                break;
            }
        }
    }
    let mut run_start = cutoff;
    while run_start > 0 && is_tool_result_item(&items[run_start - 1]) {
        run_start -= 1;
    }
    if run_start > 0 && run_start < cutoff && cutoff < n {
        if assistant_requests_tools(&items[run_start - 1])
            && !assistant_requests_tools(&items[cutoff])
        {
            cutoff = run_start;
        }
    }
    cutoff
}
