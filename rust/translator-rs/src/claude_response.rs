//! The Rust port of `internal/translator/claude_response.go`.
//! Claude Messages → OpenAI translation: streaming chunks and non-streaming bodies.

use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::response::{cached_tokens_from_json, normalize_claude_usage};
use crate::types::*;

/// modelUnknown is what a Messages stream that omits `model` falls back to
/// when the request did not name one either. It is a placeholder, not a claim
/// about which model answered.
const MODEL_UNKNOWN: &str = "unknown";

/// ClaudeToOpenAIStreamState holds streaming translation state from Claude to
/// OpenAI format.
#[derive(Debug, Clone, Default)]
pub struct ClaudeToOpenAIStreamState {
    pub message_id: String,
    pub model: String,
    pub created: i64,
    pub role_sent: bool,
    pub finish_reason_sent: bool,
    pub finish_reason: String,
    pub next_tool_call_index: i32,
    pub tool_calls: std::collections::HashMap<i32, ClaudeStreamToolCall>,
    pub usage: Option<OpenAIUsage>,
}

/// ClaudeStreamToolCall tracks an in-flight tool call block.
#[derive(Debug, Clone)]
pub struct ClaudeStreamToolCall {
    pub index: i32,
    pub id: String,
    pub name: String,
}

/// TranslateClaudeChunkToOpenAI converts a single Claude SSE payload into
/// OpenAI SSE format chunk(s).
pub fn translate_claude_chunk_to_openai(
    payload: &[u8],
    state: &mut ClaudeToOpenAIStreamState,
) -> Option<Vec<u8>> {
    let trimmed = payload.trim_ascii();
    if trimmed.is_empty() {
        return None;
    }

    let raw: Value = match serde_json::from_slice(trimmed) {
        Ok(v) => v,
        Err(_) => return None, // ignore non-json or malformed SSE line (e.g. ping)
    };

    let event_type = raw.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if event_type.is_empty() || event_type == "ping" {
        return None;
    }

    if state.created == 0 {
        state.created = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
    }
    if state.tool_calls.is_empty() {
        state.tool_calls = std::collections::HashMap::new();
    }

    let mut buf: Vec<u8> = Vec::new();

    let write_chunk = |buf: &mut Vec<u8>,
                       state: &ClaudeToOpenAIStreamState,
                       delta: Value,
                       finish_reason: Option<&str>,
                       usage: Option<&OpenAIUsage>| {
        let mut chunk_obj = serde_json::Map::new();
        chunk_obj.insert("id".to_string(), Value::String(state.message_id.clone()));
        chunk_obj.insert(
            "object".to_string(),
            Value::String("chat.completion.chunk".to_string()),
        );
        chunk_obj.insert("created".to_string(), Value::Number(state.created.into()));
        chunk_obj.insert("model".to_string(), Value::String(state.model.clone()));
        let mut choices = serde_json::Map::new();
        choices.insert("index".to_string(), Value::Number(0.into()));
        choices.insert("delta".to_string(), delta);
        match finish_reason {
            Some(fr) => {
                choices.insert("finish_reason".to_string(), Value::String(fr.to_string()));
            }
            None => {
                choices.insert("finish_reason".to_string(), Value::Null);
            }
        }
        chunk_obj.insert(
            "choices".to_string(),
            Value::Array(vec![Value::Object(choices)]),
        );
        if let Some(u) = usage {
            chunk_obj.insert(
                "usage".to_string(),
                serde_json::to_value(u).unwrap_or(Value::Null),
            );
        }
        let data = serde_json::to_vec(&Value::Object(chunk_obj)).unwrap_or_default();
        buf.extend_from_slice(b"data: ");
        buf.extend_from_slice(&data);
        buf.extend_from_slice(b"\n\n");
    };

    match event_type {
        "message_start" => {
            let msg = raw.get("message").and_then(|v| v.as_object());
            if let Some(msg) = msg {
                if let Some(id) = msg.get("id").and_then(|v| v.as_str())
                    && !id.is_empty()
                {
                    state.message_id = format!("chatcmpl-{}", id);
                }
                if let Some(model) = msg.get("model").and_then(|v| v.as_str())
                    && !model.is_empty()
                {
                    state.model = model.to_string();
                }
                if let Some(u) = msg.get("usage").and_then(|v| v.as_object()) {
                    let raw_usage = serde_json::to_vec(u).unwrap_or_default();
                    let cached = cached_tokens_from_json(&raw_usage);
                    let cache_create = usage_int_opt(u.get("cache_creation_input_tokens"));
                    let (cache5m, cache1h) =
                        claude_cache_creation_from_map(u.get("cache_creation"));
                    let input_tokens = usage_int_opt(u.get("input_tokens"));
                    let mut usage = OpenAIUsage {
                        prompt_tokens: input_tokens,
                        cached_tokens: cached,
                        cache_creation_input_tokens: cache_create,
                        cache_creation_5m_input_tokens: Some(cache5m),
                        cache_creation_1h_input_tokens: Some(cache1h),
                        ..Default::default()
                    };
                    normalize_claude_usage(&mut usage);
                    state.usage = Some(usage);
                }
            }
            if state.message_id.is_empty() {
                state.message_id = format!(
                    "chatcmpl-{}",
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos()
                );
            }
            if state.model.is_empty() {
                state.model = MODEL_UNKNOWN.to_string();
            }
            if !state.role_sent {
                state.role_sent = true;
                write_chunk(
                    &mut buf,
                    state,
                    Value::Object(serde_json::Map::from_iter([(
                        "role".to_string(),
                        Value::String("assistant".to_string()),
                    )])),
                    None,
                    state.usage.as_ref(),
                );
            }
        }

        "content_block_start" => {
            let block_idx = raw.get("index").and_then(|v| v.as_f64()).unwrap_or(0.0) as i32;
            let block = raw.get("content_block").and_then(|v| v.as_object());
            if let Some(block) = block {
                let b_type = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if b_type == "tool_use" {
                    let call_idx = state.next_tool_call_index;
                    state.next_tool_call_index += 1;
                    let tool_id = block
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let tool_name = block
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    state.tool_calls.insert(
                        block_idx,
                        ClaudeStreamToolCall {
                            index: call_idx,
                            id: tool_id.clone(),
                            name: tool_name.clone(),
                        },
                    );
                    let mut tool_calls_arr = Vec::new();
                    let mut tc_obj = serde_json::Map::new();
                    tc_obj.insert("index".to_string(), Value::Number(call_idx.into()));
                    tc_obj.insert("id".to_string(), Value::String(tool_id));
                    tc_obj.insert("type".to_string(), Value::String("function".to_string()));
                    let mut func_obj = serde_json::Map::new();
                    func_obj.insert("name".to_string(), Value::String(tool_name));
                    func_obj.insert("arguments".to_string(), Value::String("".to_string()));
                    tc_obj.insert("function".to_string(), Value::Object(func_obj));
                    tool_calls_arr.push(Value::Object(tc_obj));
                    write_chunk(
                        &mut buf,
                        state,
                        Value::Object(serde_json::Map::from_iter([(
                            "tool_calls".to_string(),
                            Value::Array(tool_calls_arr),
                        )])),
                        None,
                        state.usage.as_ref(),
                    );
                }
            }
        }

        "content_block_delta" => {
            let block_idx = raw.get("index").and_then(|v| v.as_f64()).unwrap_or(0.0) as i32;
            let delta = raw.get("delta").and_then(|v| v.as_object());
            if let Some(delta) = delta {
                let d_type = delta.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match d_type {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(|v| v.as_str())
                            && !text.is_empty()
                        {
                            write_chunk(
                                &mut buf,
                                state,
                                Value::Object(serde_json::Map::from_iter([(
                                    "content".to_string(),
                                    Value::String(text.to_string()),
                                )])),
                                None,
                                state.usage.as_ref(),
                            );
                        }
                    }
                    "thinking_delta" => {
                        if let Some(thinking) = delta.get("thinking").and_then(|v| v.as_str())
                            && !thinking.is_empty()
                        {
                            write_chunk(
                                &mut buf,
                                state,
                                Value::Object(serde_json::Map::from_iter([(
                                    "reasoning_content".to_string(),
                                    Value::String(thinking.to_string()),
                                )])),
                                None,
                                state.usage.as_ref(),
                            );
                        }
                    }
                    "input_json_delta" => {
                        if let Some(partial) = delta.get("partial_json").and_then(|v| v.as_str())
                            && let Some(tc) = state.tool_calls.get(&block_idx)
                        {
                            let mut tool_calls_arr = Vec::new();
                            let mut tc_obj = serde_json::Map::new();
                            tc_obj.insert("index".to_string(), Value::Number(tc.index.into()));
                            tc_obj.insert("id".to_string(), Value::String(tc.id.clone()));
                            tc_obj
                                .insert("type".to_string(), Value::String("function".to_string()));
                            let mut func_obj = serde_json::Map::new();
                            func_obj.insert(
                                "arguments".to_string(),
                                Value::String(partial.to_string()),
                            );
                            tc_obj.insert("function".to_string(), Value::Object(func_obj));
                            tool_calls_arr.push(Value::Object(tc_obj));
                            write_chunk(
                                &mut buf,
                                state,
                                Value::Object(serde_json::Map::from_iter([(
                                    "tool_calls".to_string(),
                                    Value::Array(tool_calls_arr),
                                )])),
                                None,
                                state.usage.as_ref(),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }

        "message_delta" => {
            if let Some(u) = raw.get("usage").and_then(|v| v.as_object()) {
                let out_tokens = usage_int_opt(u.get("output_tokens"));
                if state.usage.is_none() {
                    state.usage = Some(OpenAIUsage::default());
                }
                if let Some(ref mut su) = state.usage {
                    su.completion_tokens = out_tokens;
                }
            }
            if let Some(delta) = raw.get("delta").and_then(|v| v.as_object())
                && let Some(stop_reason) = delta.get("stop_reason").and_then(|v| v.as_str())
                && !stop_reason.is_empty()
            {
                let mut finish_reason = "stop";
                match stop_reason {
                    "tool_use" => finish_reason = "tool_calls",
                    "max_tokens" => finish_reason = "length",
                    "end_turn" | "stop_sequence" => finish_reason = "stop",
                    "refusal" => finish_reason = "content_filter",
                    _ => {}
                }
                // A refusal carries no content blocks at all. Surface
                // Anthropic's own explanation as message text so the
                // client shows *why* the turn is empty instead of a
                // blank reply.
                if stop_reason == "refusal"
                    && let Some(details) = delta.get("stop_details").and_then(|v| v.as_object())
                    && let Some(explanation) = details.get("explanation").and_then(|v| v.as_str())
                    && !explanation.is_empty()
                {
                    write_chunk(
                        &mut buf,
                        state,
                        Value::Object(serde_json::Map::from_iter([(
                            "content".to_string(),
                            Value::String(explanation.to_string()),
                        )])),
                        None,
                        state.usage.as_ref(),
                    );
                }
                state.finish_reason = finish_reason.to_string();
                state.finish_reason_sent = true;
                write_chunk(
                    &mut buf,
                    state,
                    Value::Object(serde_json::Map::new()),
                    Some(finish_reason),
                    state.usage.as_ref(),
                );
            }
        }

        "message_stop" => {
            if !state.finish_reason_sent {
                let mut finish_reason = state.finish_reason.clone();
                if finish_reason.is_empty() {
                    if !state.tool_calls.is_empty() {
                        finish_reason = "tool_calls".to_string();
                    } else {
                        finish_reason = "stop".to_string();
                    }
                }
                state.finish_reason_sent = true;
                write_chunk(
                    &mut buf,
                    state,
                    Value::Object(serde_json::Map::new()),
                    Some(&finish_reason),
                    state.usage.as_ref(),
                );
            }
            buf.extend_from_slice(b"data: [DONE]\n\n");
        }

        _ => {}
    }

    if buf.is_empty() { None } else { Some(buf) }
}

/// claude_cache_creation_from_map reads the per-window cache-write split out of
/// a decoded usage value. A chunk without the object yields (0, 0).
pub fn claude_cache_creation_from_map(raw: Option<&Value>) -> (i32, i32) {
    let m = raw.and_then(|v| v.as_object());
    if m.is_none() {
        return (0, 0);
    }
    let m = m.unwrap();
    let ephemeral_5m = usage_int_opt(m.get("ephemeral_5m_input_tokens"));
    let ephemeral_1h = usage_int_opt(m.get("ephemeral_1h_input_tokens"));
    (ephemeral_5m, ephemeral_1h)
}

/// usage_int converts a JSON value to an int.
pub fn usage_int(value: &Value) -> i32 {
    match value {
        Value::Number(n) => n.as_i64().unwrap_or(0) as i32,
        Value::String(s) => s.parse::<i32>().unwrap_or(0),
        _ => 0,
    }
}

/// usage_int_opt converts an optional JSON value to an int.
fn usage_int_opt(value: Option<&Value>) -> i32 {
    value.map(usage_int).unwrap_or(0)
}

/// TranslateClaudeResponseToOpenAI converts a non-streaming Claude Messages
/// JSON response to OpenAI format.
pub fn translate_claude_response_to_openai(claude_body: &[u8]) -> Result<Vec<u8>, String> {
    #[derive(serde::Deserialize)]
    struct RawContent {
        r#type: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        thinking: String,
        #[serde(default)]
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        input: Value,
    }

    #[derive(serde::Deserialize)]
    struct RawUsage {
        #[serde(default)]
        input_tokens: i32,
        #[serde(default)]
        output_tokens: i32,
        #[serde(default)]
        cache_read_input_tokens: i32,
        #[serde(default)]
        cache_creation_input_tokens: i32,
        cache_creation: Option<ClaudeCacheCreation>,
    }

    #[derive(serde::Deserialize)]
    struct RawBody {
        id: String,
        #[serde(default)]
        r#type: String,
        #[serde(default)]
        role: String,
        #[serde(default)]
        model: String,
        content: Vec<RawContent>,
        #[serde(default)]
        stop_reason: String,
        usage: RawUsage,
    }

    let raw: RawBody = match serde_json::from_slice(claude_body) {
        Ok(r) => r,
        Err(e) => return Err(format!("unmarshal Claude response: {}", e)),
    };

    let mut content_builder = String::new();
    let mut reasoning_builder = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();

    for block in &raw.content {
        match block.r#type.as_str() {
            "text" => {
                content_builder.push_str(&block.text);
            }
            "thinking" => {
                reasoning_builder.push_str(&block.thinking);
            }
            "tool_use" => {
                let args_str =
                    if block.input.is_null() || block.input.as_str().unwrap_or("").is_empty() {
                        "{}".to_string()
                    } else {
                        serde_json::to_string(&block.input).unwrap_or_default()
                    };
                tool_calls.push(Value::Object(serde_json::Map::from_iter([
                    ("id".to_string(), Value::String(block.id.clone())),
                    ("type".to_string(), Value::String("function".to_string())),
                    (
                        "function".to_string(),
                        Value::Object(serde_json::Map::from_iter([
                            ("name".to_string(), Value::String(block.name.clone())),
                            ("arguments".to_string(), Value::String(args_str)),
                        ])),
                    ),
                ])));
            }
            _ => {}
        }
    }

    let mut finish_reason = "stop";
    match raw.stop_reason.as_str() {
        "tool_use" => finish_reason = "tool_calls",
        "max_tokens" => finish_reason = "length",
        "end_turn" | "stop_sequence" => finish_reason = "stop",
        "refusal" => finish_reason = "content_filter",
        _ => {}
    }

    let mut msg_obj = serde_json::Map::new();
    msg_obj.insert("role".to_string(), Value::String("assistant".to_string()));
    msg_obj.insert(
        "content".to_string(),
        Value::String(content_builder.clone()),
    );
    if !reasoning_builder.is_empty() {
        msg_obj.insert(
            "reasoning_content".to_string(),
            Value::String(reasoning_builder.clone()),
        );
    }
    if !tool_calls.is_empty() {
        msg_obj.insert("tool_calls".to_string(), Value::Array(tool_calls));
    }

    let mut usage = OpenAIUsage {
        prompt_tokens: raw.usage.input_tokens,
        completion_tokens: raw.usage.output_tokens,
        cached_tokens: raw.usage.cache_read_input_tokens,
        cache_creation_input_tokens: raw.usage.cache_creation_input_tokens,
        ..Default::default()
    };
    normalize_claude_usage(&mut usage);
    if let Some(cc) = &raw.usage.cache_creation {
        cc.apply(&mut usage);
    }

    let mut resp_obj = serde_json::Map::new();
    resp_obj.insert(
        "id".to_string(),
        Value::String(format!("chatcmpl-{}", raw.id)),
    );
    resp_obj.insert(
        "object".to_string(),
        Value::String("chat.completion".to_string()),
    );
    resp_obj.insert(
        "created".to_string(),
        Value::Number(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .into(),
        ),
    );
    resp_obj.insert("model".to_string(), Value::String(raw.model));
    resp_obj.insert(
        "choices".to_string(),
        Value::Array(vec![Value::Object(serde_json::Map::from_iter([
            ("index".to_string(), Value::Number(0.into())),
            ("message".to_string(), Value::Object(msg_obj)),
            (
                "finish_reason".to_string(),
                Value::String(finish_reason.to_string()),
            ),
        ]))]),
    );
    let mut usage_obj = serde_json::Map::new();
    usage_obj.insert(
        "prompt_tokens".to_string(),
        Value::Number(usage.prompt_tokens.into()),
    );
    usage_obj.insert(
        "completion_tokens".to_string(),
        Value::Number(usage.completion_tokens.into()),
    );
    usage_obj.insert(
        "total_tokens".to_string(),
        Value::Number((usage.prompt_tokens + usage.completion_tokens).into()),
    );
    usage_obj.insert(
        "cached_tokens".to_string(),
        Value::Number(usage.get_cached_tokens().into()),
    );
    usage_obj.insert(
        "cache_creation_input_tokens".to_string(),
        Value::Number(usage.cache_creation_input_tokens.into()),
    );
    resp_obj.insert("usage".to_string(), Value::Object(usage_obj));

    serde_json::to_vec(&Value::Object(resp_obj))
        .map_err(|e| format!("marshal OpenAI response: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_translate_claude_response_to_openai_basic() {
        let body = br#"{
            "id": "msg_123",
            "type": "message",
            "role": "assistant",
            "model": "claude-3-5-sonnet",
            "content": [
                {"type": "text", "text": "Hello, world!"}
            ],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 10,
                "output_tokens": 5,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0
            }
        }"#;
        let result = translate_claude_response_to_openai(body);
        assert!(result.is_ok());
        let parsed: Value = serde_json::from_slice(&result.unwrap()).unwrap();
        assert_eq!(parsed["object"], "chat.completion");
        assert_eq!(parsed["model"], "claude-3-5-sonnet");
        assert_eq!(parsed["choices"][0]["message"]["role"], "assistant");
        assert_eq!(parsed["choices"][0]["message"]["content"], "Hello, world!");
        assert_eq!(parsed["choices"][0]["finish_reason"], "stop");
        assert_eq!(parsed["usage"]["prompt_tokens"], 10);
        assert_eq!(parsed["usage"]["completion_tokens"], 5);
    }

    #[test]
    fn test_translate_claude_response_to_openai_with_thinking() {
        let body = br#"{
            "id": "msg_456",
            "type": "message",
            "role": "assistant",
            "model": "claude-3-5-sonnet",
            "content": [
                {"type": "thinking", "thinking": "Let me think..."},
                {"type": "text", "text": "Final answer"}
            ],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 20,
                "output_tokens": 10,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0
            }
        }"#;
        let result = translate_claude_response_to_openai(body);
        assert!(result.is_ok());
        let parsed: Value = serde_json::from_slice(&result.unwrap()).unwrap();
        assert_eq!(
            parsed["choices"][0]["message"]["reasoning_content"],
            "Let me think..."
        );
        assert_eq!(parsed["choices"][0]["message"]["content"], "Final answer");
    }

    #[test]
    fn test_translate_claude_response_to_openai_with_tool_use() {
        let body = br#"{
            "id": "msg_789",
            "type": "message",
            "role": "assistant",
            "model": "claude-3-5-sonnet",
            "content": [
                {"type": "tool_use", "id": "call_abc", "name": "my_tool", "input": {"query": "hello"}}
            ],
            "stop_reason": "tool_use",
            "usage": {
                "input_tokens": 15,
                "output_tokens": 8,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0
            }
        }"#;
        let result = translate_claude_response_to_openai(body);
        assert!(result.is_ok());
        let parsed: Value = serde_json::from_slice(&result.unwrap()).unwrap();
        assert_eq!(parsed["choices"][0]["finish_reason"], "tool_calls");
        let tool_calls = parsed["choices"][0]["message"]["tool_calls"]
            .as_array()
            .unwrap();
        assert_eq!(tool_calls.len(), 1);
        assert_eq!(tool_calls[0]["id"], "call_abc");
        assert_eq!(tool_calls[0]["function"]["name"], "my_tool");
    }

    #[test]
    fn test_translate_claude_response_to_openai_refusal() {
        let body = br#"{
            "id": "msg_refusal",
            "type": "message",
            "role": "assistant",
            "model": "claude-3-5-sonnet",
            "content": [],
            "stop_reason": "refusal",
            "usage": {
                "input_tokens": 5,
                "output_tokens": 0,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0
            }
        }"#;
        let result = translate_claude_response_to_openai(body);
        assert!(result.is_ok());
        let parsed: Value = serde_json::from_slice(&result.unwrap()).unwrap();
        assert_eq!(parsed["choices"][0]["finish_reason"], "content_filter");
    }

    #[test]
    fn test_translate_claude_response_to_openai_invalid_json() {
        let result = translate_claude_response_to_openai(b"not json");
        assert!(result.is_err());
    }

    #[test]
    fn test_usage_int() {
        assert_eq!(usage_int(&Value::Number(42.into())), 42);
        assert_eq!(usage_int(&Value::String("7".to_string())), 7);
        assert_eq!(usage_int(&Value::Null), 0);
    }

    #[test]
    fn test_claude_cache_creation_from_map() {
        let raw = Value::Object(serde_json::Map::from_iter([
            (
                "ephemeral_5m_input_tokens".to_string(),
                Value::Number(100.into()),
            ),
            (
                "ephemeral_1h_input_tokens".to_string(),
                Value::Number(200.into()),
            ),
        ]));
        let (e5m, e1h) = claude_cache_creation_from_map(Some(&raw));
        assert_eq!(e5m, 100);
        assert_eq!(e1h, 200);

        let (e5m, e1h) = claude_cache_creation_from_map(None);
        assert_eq!(e5m, 0);
        assert_eq!(e1h, 0);
    }
}
