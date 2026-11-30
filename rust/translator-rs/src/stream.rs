//! The Rust port of `internal/translator/response.go` streaming section.
//! SSE stream translation state management and TranslateOpenAIToClaudeStreamSession.

use crate::response::{claude_terminal_events, extract_reasoning_text};
use crate::translate::sanitize_claude_tool_id;
use crate::types::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Global stream state
// ---------------------------------------------------------------------------

/// Guard for `STATES`. Every access to the map must hold this lock.
static STATES_MU: OnceLock<Mutex<StreamStateStore>> = OnceLock::new();

fn states_mu() -> &'static Mutex<StreamStateStore> {
    STATES_MU.get_or_init(|| Mutex::new(StreamStateStore::default()))
}

/// All live stream states, keyed by session key.
#[derive(Debug, Default)]
struct StreamStateStore {
    states: HashMap<String, StreamState>,
}

/// session_counter makes every stream session key unique.
static SESSION_COUNTER: OnceLock<Mutex<u64>> = OnceLock::new();

fn session_counter() -> &'static Mutex<u64> {
    SESSION_COUNTER.get_or_init(|| Mutex::new(0))
}

/// NewSessionKey returns a key that no other live call can produce.
pub fn new_session_key(prefix: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as i64;
    let counter = {
        let mut guard = session_counter().lock().unwrap();
        *guard += 1;
        *guard
    };
    format!("{}-{}-{}", prefix, now, counter)
}

/// ClearStreamState removes a session's state from the map.
pub fn clear_stream_state(session_key: &str) {
    if let Ok(mut guard) = states_mu().lock() {
        guard.states.remove(session_key);
    }
}

/// GetStreamUsage returns the accumulated usage for a session, if any.
pub fn get_stream_usage(session_key: &str) -> Option<OpenAIUsage> {
    let guard = states_mu().lock().ok()?;
    guard.states.get(session_key).and_then(|s| s.usage.clone())
}

/// SeedStreamPromptEstimate records a prompt token estimate for a session.
pub fn seed_stream_prompt_estimate(_session_key: &str, _tokens: i32) {
    // Stub: prompt estimates not yet wired; downstream handles gracefully.
}

/// promptEstimateFor returns and forgets the seeded estimate for a session.
pub fn prompt_estimate_for(_session_key: &str) -> i32 {
    0
}

// ---------------------------------------------------------------------------
// DSML detection
// ---------------------------------------------------------------------------

/// dsml_any_open matches the opening of any DSML tag: `<|DSML`, `<||DSML`, etc.
fn dsml_any_open(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' && i + 1 < bytes.len() {
            let j = i + 1;
            let mut bar_count = 0;
            while j + bar_count < bytes.len() && bytes[j + bar_count] == b'|' {
                bar_count += 1;
            }
            if (1..=2).contains(&bar_count) {
                let k = j + bar_count;
                let mut sp = k;
                while sp < bytes.len() && bytes[sp] == b' ' {
                    sp += 1;
                }
                if sp + 4 <= bytes.len() && &bytes[sp..sp + 4] == b"DSML" {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

/// dsml_stream_split splits combined text at the last '<' that could begin a
/// DSML tag in the next chunk. Returns (stream, hold).
fn dsml_stream_split(combined: &str) -> (String, String) {
    let bytes = combined.as_bytes();
    let mut last_lt: Option<usize> = None;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' && i + 1 < bytes.len() {
            let j = i + 1;
            let mut bar_count = 0;
            while j + bar_count < bytes.len() && bytes[j + bar_count] == b'|' {
                bar_count += 1;
            }
            if (1..=2).contains(&bar_count) {
                last_lt = Some(i);
            }
        }
        i += 1;
    }
    match last_lt {
        Some(pos) if pos > 0 => (combined[..pos].to_string(), combined[pos..].to_string()),
        _ => (combined.to_string(), String::new()),
    }
}

/// stream_text appends a text block delta to results, merging with the
/// previous text block if one is open and not yet closed.
pub(crate) fn stream_text(state: &mut StreamState, results: &mut Vec<Value>, text: &str) {
    if text.is_empty() {
        return;
    }
    if state.text_block_started
        && !state.text_block_closed
        && let Some(last) = results.last_mut()
        && let Some(delta) = last.get_mut("delta")
        && let Some(obj) = delta.as_object_mut()
        && let Some(existing) = obj.get("text").and_then(|v| v.as_str())
    {
        let new_text = format!("{}{}", existing, text);
        obj.insert("text".to_string(), Value::String(new_text));
        return;
    }
    state.text_block_index = state.next_block_index;
    state.next_block_index += 1;
    state.text_block_started = true;
    state.text_block_closed = false;
    results.push(json!({
        "type": "content_block_delta",
        "index": state.text_block_index,
        "delta": {
            "type": "text_delta",
            "text": text,
        }
    }));
}

// ---------------------------------------------------------------------------
// Block helpers
// ---------------------------------------------------------------------------

/// stop_thinking_block closes an open thinking block.
pub fn stop_thinking_block(state: &mut StreamState, results: &mut Vec<Value>) {
    if !state.thinking_block_started {
        return;
    }
    results.push(json!({
        "type": "content_block_stop",
        "index": state.thinking_block_index,
    }));
    state.thinking_block_started = false;
}

/// stop_text_block closes an open text block.
pub fn stop_text_block(state: &mut StreamState, results: &mut Vec<Value>) {
    if !state.text_block_started || state.text_block_closed {
        return;
    }
    state.text_block_closed = true;
    results.push(json!({
        "type": "content_block_stop",
        "index": state.text_block_index,
    }));
    state.text_block_started = false;
}

// ---------------------------------------------------------------------------
// flush_deferred_terminal
// ---------------------------------------------------------------------------

/// flush_deferred_terminal emits the terminal message_delta + message_stop pair
/// for a session that saw its finish_reason but whose usage chunk never arrived.
pub fn flush_deferred_terminal(session_key: &str) -> Option<Vec<u8>> {
    if session_key.is_empty() {
        return None;
    }
    let mut guard = states_mu().lock().ok()?;
    let state = guard.states.get(session_key)?.clone();
    if state.terminal_sent || state.finish_reason.is_empty() {
        return None;
    }
    if let Some(s) = guard.states.get_mut(session_key) {
        s.terminal_sent = true;
    }
    drop(guard);

    let events = claude_terminal_events(&state);
    let mut buf = Vec::new();
    for ev in &events {
        buf.extend_from_slice(format_sse(ev).as_bytes());
    }
    Some(buf)
}

// ---------------------------------------------------------------------------
// TranslateOpenAIToClaudeStreamSession
// ---------------------------------------------------------------------------

/// translate_openai_to_claude_stream_session converts one OpenAI SSE chunk into
/// Claude SSE format, scoped to session_key.
pub fn translate_openai_to_claude_stream_session(
    session_key: &str,
    openai_chunk: &[u8],
) -> Option<Vec<u8>> {
    let trimmed: &[u8] = openai_chunk.trim_ascii_start().trim_ascii_end();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == b"[DONE]" {
        if let Some(tail) = flush_deferred_terminal(session_key) {
            let mut buf = tail;
            buf.extend_from_slice(b"data: [DONE]\n\n");
            return Some(buf);
        }
        return Some(b"data: [DONE]\n\n".to_vec());
    }

    let (is_done, data_part) = if trimmed.starts_with(b"data:") {
        let data_str = std::str::from_utf8(&trimmed[5..]).unwrap_or("").trim();
        if data_str == "[DONE]" {
            (true, &b""[..])
        } else {
            (false, data_str.as_bytes())
        }
    } else {
        (false, trimmed)
    };

    if is_done {
        if let Some(tail) = flush_deferred_terminal(session_key) {
            let mut buf = tail;
            buf.extend_from_slice(b"data: [DONE]\n\n");
            return Some(buf);
        }
        return Some(b"data: [DONE]\n\n".to_vec());
    }

    let chunk: OpenAIChunk = match serde_json::from_slice(data_part) {
        Ok(c) => c,
        Err(_) => return None,
    };

    let state_key = if !session_key.is_empty() {
        session_key.to_string()
    } else if !chunk.id.is_empty() {
        chunk.id.clone()
    } else {
        "default-session".to_string()
    };

    let mut guard = states_mu().lock().ok()?;
    let state_exists = guard.states.contains_key(&state_key);
    if !state_exists {
        if chunk.choices.is_empty() {
            return None;
        }
        let clean_id = chunk.id.replace("chatcmpl-", "");
        let clean_id = if clean_id.is_empty() || clean_id == "chat" {
            format!(
                "msg_{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            )
        } else {
            clean_id
        };
        let model_name = if chunk.model.is_empty() {
            "claude-3-5-sonnet".to_string()
        } else {
            chunk.model.clone()
        };
        let mut state = StreamState::default();
        state.message_id = clean_id;
        state.model = model_name;
        state.tool_calls = HashMap::new();
        state.tool_arg_buffers = HashMap::new();
        guard.states.insert(state_key.clone(), state);
    }
    let mut state = guard.states.get_mut(&state_key).unwrap().clone();
    drop(guard);

    let mut results: Vec<Value> = Vec::new();

    // Update usage if present
    if let Some(usage) = &chunk.usage {
        if state.usage.is_none() {
            state.usage = Some(OpenAIUsage::default());
        }
        if let Some(ref mut u) = state.usage {
            if usage.prompt_tokens > 0 {
                u.prompt_tokens = usage.prompt_tokens;
            }
            if usage.completion_tokens > 0 {
                u.completion_tokens = usage.completion_tokens;
            }
            if usage.get_cached_tokens() > 0 {
                u.cached_tokens = usage.get_cached_tokens();
            }
            if usage.cache_creation_input_tokens > 0 {
                u.cache_creation_input_tokens = usage.cache_creation_input_tokens;
            }
            if usage.completion_tokens_details.is_some() {
                u.completion_tokens_details = usage.completion_tokens_details.clone();
            }
            if !state.finish_reason.is_empty() && !state.terminal_sent {
                state.terminal_sent = true;
                results.extend(claude_terminal_events(&state));
            }
        }
    }

    // 1. Message Start
    if !state.message_start_sent {
        state.message_start_sent = true;
        state.prompt_estimate = prompt_estimate_for(session_key);
        results.push(json!({
            "type": "message_start",
            "message": {
                "id": state.message_id,
                "type": "message",
                "role": "assistant",
                "model": state.model,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {
                    "input_tokens": 0,
                    "output_tokens": 0,
                }
            }
        }));
    }

    if chunk.choices.is_empty() {
        if !results.is_empty() {
            let mut buf = Vec::new();
            for res in &results {
                buf.extend_from_slice(format_sse(res).as_bytes());
            }
            return Some(buf);
        }
        return None;
    }

    let choice = &chunk.choices[0];
    let delta = &choice.delta;

    // 2. Reasoning
    let reasoning_content = extract_reasoning_text(delta);
    if !reasoning_content.is_empty() {
        stop_text_block(&mut state, &mut results);
        if !state.thinking_block_started {
            state.thinking_block_index = state.next_block_index;
            state.next_block_index += 1;
            state.thinking_block_started = true;
            results.push(json!({
                "type": "content_block_start",
                "index": state.thinking_block_index,
                "content_block": {
                    "type": "thinking",
                    "thinking": "",
                }
            }));
        }
        results.push(json!({
            "type": "content_block_delta",
            "index": state.thinking_block_index,
            "delta": {
                "type": "thinking_delta",
                "thinking": reasoning_content,
            }
        }));
    }

    // 3. Content
    if !delta.content.is_empty() {
        if state.dsml_buffered {
            state.dsml_buffer.push_str(&delta.content);
        } else {
            let combined = state.dsml_buffer.clone() + &delta.content;
            if let Some(loc) = dsml_any_open(&combined) {
                if loc > 0 {
                    stream_text(&mut state, &mut results, &combined[..loc]);
                }
                state.dsml_buffer = combined[loc..].to_string();
                state.dsml_buffered = true;
            } else {
                let (stream, hold) = dsml_stream_split(&combined);
                if !stream.is_empty() {
                    stream_text(&mut state, &mut results, &stream);
                }
                state.dsml_buffer = hold;
            }
        }
    }

    // 4. Tool calls
    for tc in &delta.tool_calls {
        let idx = tc.index.unwrap_or(0) as usize;
        if !tc.id.is_empty() {
            if state.tool_calls.contains_key(&(idx as i32)) {
                // Already have this tool — skip block creation
            } else {
                let function = match &tc.function {
                    Some(f) => f,
                    None => continue,
                };
                if function.name.is_empty() {
                    continue;
                }
                let tool_name = function.name.clone();
                stop_thinking_block(&mut state, &mut results);
                stop_text_block(&mut state, &mut results);
                let tool_block_index = state.next_block_index;
                state.next_block_index += 1;
                let sanitized_id = sanitize_claude_tool_id(&tc.id);
                state.tool_calls.insert(
                    idx as i32,
                    ToolCallState {
                        id: sanitized_id.clone(),
                        name: tool_name.clone(),
                        block_index: tool_block_index,
                    },
                );
                results.push(json!({
                    "type": "content_block_start",
                    "index": tool_block_index,
                    "content_block": {
                        "type": "tool_use",
                        "id": sanitized_id,
                        "name": tool_name,
                        "input": {},
                    }
                }));
            }
        }
        if let Some(f) = &tc.function
            && !f.arguments.is_empty()
        {
            let buf = state
                .tool_arg_buffers
                .entry(idx as i32)
                .or_insert_with(String::new);
            buf.push_str(&f.arguments);
        }
    }

    // 5. Finish reason
    if let Some(finish_reason) = &choice.finish_reason {
        stop_thinking_block(&mut state, &mut results);
        stop_text_block(&mut state, &mut results);
        for tool_info in state.tool_calls.values() {
            let buffered = state
                .tool_arg_buffers
                .get(&tool_info.block_index)
                .cloned()
                .unwrap_or_default();
            let sanitized = sanitize_tool_args(&tool_info.name, &buffered);
            results.push(json!({
                "type": "content_block_delta",
                "index": tool_info.block_index,
                "delta": {
                    "type": "input_json_delta",
                    "partial_json": sanitized,
                }
            }));
            results.push(json!({
                "type": "content_block_stop",
                "index": tool_info.block_index,
            }));
        }
        state.finish_reason = finish_reason.clone();
        if state.usage.is_some() {
            state.terminal_sent = true;
            results.extend(claude_terminal_events(&state));
        }
    }

    // Persist mutated state back
    if let Ok(mut guard) = states_mu().lock()
        && let Some(existing) = guard.states.get_mut(&state_key)
    {
        existing.text_block_started = state.text_block_started;
        existing.text_block_closed = state.text_block_closed;
        existing.text_block_index = state.text_block_index;
        existing.thinking_block_started = state.thinking_block_started;
        existing.thinking_block_index = state.thinking_block_index;
        existing.dsml_buffered = state.dsml_buffered;
        existing.dsml_buffer = state.dsml_buffer;
        existing.finish_reason = state.finish_reason;
        existing.terminal_sent = state.terminal_sent;
        existing.message_start_sent = state.message_start_sent;
        existing.prompt_estimate = state.prompt_estimate;
        existing.next_block_index = state.next_block_index;
        existing.tool_calls = state.tool_calls;
        existing.tool_arg_buffers = state.tool_arg_buffers;
        existing.usage = state.usage;
    }

    let mut buf = Vec::new();
    for res in &results {
        buf.extend_from_slice(format_sse(res).as_bytes());
    }
    if buf.is_empty() { None } else { Some(buf) }
}

/// ensure_stream_closed generates closing events if a stream was interrupted.
pub fn ensure_stream_closed(session_key: &str) -> Option<Vec<u8>> {
    if session_key.is_empty() {
        return None;
    }
    let state = {
        let guard = states_mu().lock().ok()?;
        guard.states.get(session_key).cloned()
    };
    let Some(mut state) = state else {
        return None;
    };
    if state.terminal_sent {
        return None;
    }

    if state.finish_reason.is_empty() {
        state.finish_reason = "stop".to_string();
    }
    state.terminal_sent = true;
    let mut results: Vec<Value> = Vec::new();

    if !state.message_start_sent {
        state.message_start_sent = true;
        state.prompt_estimate = prompt_estimate_for(session_key);
        results.push(json!({
            "type": "message_start",
            "message": {
                "id": state.message_id,
                "type": "message",
                "role": "assistant",
                "model": state.model,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {
                    "input_tokens": 0,
                    "output_tokens": 0,
                }
            }
        }));
    }

    stop_thinking_block(&mut state, &mut results);
    stop_text_block(&mut state, &mut results);

    for tool_info in state.tool_calls.values() {
        let buffered = state
            .tool_arg_buffers
            .get(&tool_info.block_index)
            .cloned()
            .unwrap_or_default();
        let sanitized = sanitize_tool_args(&tool_info.name, &buffered);
        results.push(json!({
            "type": "content_block_delta",
            "index": tool_info.block_index,
            "delta": {
                "type": "input_json_delta",
                "partial_json": sanitized,
            }
        }));
        results.push(json!({
            "type": "content_block_stop",
            "index": tool_info.block_index,
        }));
    }

    results.extend(claude_terminal_events(&state));

    if let Ok(mut guard) = states_mu().lock()
        && let Some(s) = guard.states.get_mut(session_key)
    {
        s.terminal_sent = true;
    }

    let mut buf = Vec::new();
    for res in &results {
        buf.extend_from_slice(format_sse(res).as_bytes());
    }
    Some(buf)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn format_sse(event: &Value) -> String {
    let event_type = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let payload = serde_json::to_string(event).unwrap_or_default();
    format!("event: {}\ndata: {}\n\n", event_type, payload)
}

fn sanitize_tool_args(_tool_name: &str, args_json: &str) -> String {
    if args_json.is_empty() || args_json == "null" || args_json.trim().is_empty() {
        return "{}".to_string();
    }
    args_json.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_session_key_unique() {
        let k1 = new_session_key("test");
        let k2 = new_session_key("test");
        assert_ne!(k1, k2);
        assert!(k1.starts_with("test-"));
        assert!(k2.starts_with("test-"));
    }

    #[test]
    fn test_clear_and_get_stream_state() {
        let key = new_session_key("clear-test");
        assert!(get_stream_usage(&key).is_none());
        clear_stream_state(&key);
        assert!(get_stream_usage(&key).is_none());
    }

    #[test]
    fn test_dsml_any_open() {
        assert_eq!(dsml_any_open("hello"), None);
        assert_eq!(dsml_any_open("hello <|DSML| invoke"), Some(6));
        assert_eq!(dsml_any_open("no marker here"), None);
    }

    #[test]
    fn test_dsml_stream_split() {
        let (stream, hold) = dsml_stream_split("hello <|DSML| invoke");
        assert_eq!(stream, "hello ");
        assert_eq!(hold, "<|DSML| invoke");
    }

    #[test]
    fn test_dsml_stream_split_no_marker() {
        let (stream, hold) = dsml_stream_split("plain text");
        assert_eq!(stream, "plain text");
        assert_eq!(hold, "");
    }

    #[test]
    fn test_translate_stream_basic_chunk() {
        let key = new_session_key("stream-basic");
        let chunk = br#"{"id":"chatcmpl_1","model":"gpt-4","choices":[{"index":0,"delta":{"role":"assistant","content":"Hello"},"finish_reason":null}]}"#;
        let result = translate_openai_to_claude_stream_session(&key, chunk);
        assert!(result.is_some());
        let output = result.unwrap();
        let output_str = std::str::from_utf8(&output).unwrap();
        assert!(output_str.contains("message_start"));
        assert!(output_str.contains("content_block_delta"));
        clear_stream_state(&key);
    }

    #[test]
    fn test_translate_stream_done() {
        let key = new_session_key("stream-done");
        let result = translate_openai_to_claude_stream_session(&key, b"data: [DONE]\n\n");
        assert!(result.is_some());
        let binding = result.unwrap();
        let output = std::str::from_utf8(&binding).unwrap();
        assert!(output.contains("[DONE]"));
        clear_stream_state(&key);
    }

    #[test]
    fn test_ensure_stream_closed_no_state() {
        let result = ensure_stream_closed("nonexistent-session");
        assert!(result.is_none());
    }

    #[test]
    fn test_stream_text_merge() {
        let mut state = StreamState::default();
        let mut results: Vec<Value> = Vec::new();
        stream_text(&mut state, &mut results, "hello");
        stream_text(&mut state, &mut results, " world");
        assert_eq!(results.len(), 1);
        let delta = results[0].get("delta").unwrap().as_object().unwrap();
        assert_eq!(delta.get("text").unwrap().as_str().unwrap(), "hello world");
    }
}
