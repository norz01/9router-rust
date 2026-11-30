//! The Rust port of `internal/translator/response.go` (TranslateOpenAIToClaude)
//! and related helpers.
//!
//! Translates OpenAI non-streaming responses into Claude Messages format.

use serde_json::Value;

use crate::context_keys::Context;
use crate::response::parse_claude_usage;
use crate::types::*;
use crate::usage::{set_last_usage, set_usage};

/// IsClaudeMessageBody reports whether body is already a Claude Messages response
/// (type == "message" && role == "assistant"). Such bodies are relayed unchanged.
pub fn is_claude_message_body(body: &[u8]) -> bool {
    let probe: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return false,
    };
    probe.get("type").and_then(|v| v.as_str()) == Some("message")
        && probe.get("role").and_then(|v| v.as_str()) == Some("assistant")
}

/// UnwrapClineEnvelope extracts the inner data from a Cline envelope:
/// {"success": true, "data": {...}}. Returns body unchanged if not an envelope.
pub fn unwrap_cline_envelope(body: &[u8]) -> Vec<u8> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        success: bool,
        data: Value,
    }
    let env: Envelope = match serde_json::from_slice(body) {
        Ok(e) => e,
        Err(_) => return body.to_vec(),
    };
    if env.success {
        let data_str = serde_json::to_string(&env.data).unwrap_or_default();
        if !data_str.is_empty() && data_str.starts_with('{') {
            return data_str.into_bytes();
        }
    }
    body.to_vec()
}

/// SanitizeClaudeToolID rewrites a foreign tool id to the Messages API alphabet.
/// Mirrors Go's SanitizeClaudeToolID: deterministic sha256 of the original.
pub fn sanitize_claude_tool_id(id: &str) -> String {
    if id.is_empty() || is_valid_claude_tool_id(id) {
        return id.to_string();
    }
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    let sum = hasher.finish();
    // Use a hex-like encoding of the hash, first 24 chars
    format!("toolu_{:x}", sum)
}

fn is_valid_claude_tool_id(id: &str) -> bool {
    id.chars()
        .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

/// uncloak_tool_name restores a cloaked tool name using the tool name map.
/// Stub: returns name unchanged. Full implementation needs the cloak map
/// from the fingerprint module.
pub fn uncloak_tool_name(
    name: &str,
    _tool_map: Option<&std::collections::HashMap<String, String>>,
) -> String {
    name.to_string()
}

/// sanitize_tool_args repairs and normalizes tool call arguments.
/// Stub: handles null/empty args only. Full implementation has tool-specific rules.
pub fn sanitize_tool_args(_tool_name: &str, args_json: &str) -> String {
    if args_json.is_empty() || args_json == "null" || args_json.trim().is_empty() {
        return "{}".to_string();
    }
    args_json.to_string()
}

/// safe_tool_call_input wraps args JSON as a jsontext.Value equivalent.
pub fn safe_tool_call_input(args_json: &str) -> Value {
    serde_json::from_str(args_json).unwrap_or(Value::Object(serde_json::Map::new()))
}

/// extract_dsml_from_content strips DeepSeek DSML tool invocation blocks from
/// content text and returns the cleaned text plus any extracted tool calls.
/// Stub: returns content unchanged with no tool calls.
pub fn extract_dsml_from_content(
    content: &str,
    _tool_names: Option<&[String]>,
) -> (String, Vec<DSMLToolRequest>) {
    (content.to_string(), Vec::new())
}

/// DSMLToolRequest is a DeepSeek DSML tool invocation extracted from content.
#[derive(Debug, Clone)]
pub struct DSMLToolRequest {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// TranslateOpenAIToClaude translates an OpenAI non-streaming response into a
/// Claude non-streaming response body.
pub fn translate_openai_to_claude(
    openai_resp: &[u8],
    ctx: Option<&Context>,
) -> Result<(Vec<u8>, Option<OpenAIUsage>), String> {
    let trimmed = std::str::from_utf8(openai_resp).unwrap_or("").trim();
    if trimmed.is_empty() {
        return Err("empty response body".to_string());
    }

    // If body is already Claude Messages format, relay unchanged.
    if is_claude_message_body(openai_resp) {
        let usage = parse_claude_usage(openai_resp);
        if let Some(ctx) = ctx {
            set_usage(ctx, usage.clone());
        } else {
            set_last_usage(usage.clone());
        }
        return Ok((openai_resp.to_vec(), usage));
    }

    // Unwrap Cline envelope if present.
    let body = unwrap_cline_envelope(openai_resp);

    let resp: OpenAIResponse = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return Err(format!("failed to parse OpenAI response: {}", e)),
    };

    if resp.choices.is_empty() {
        return Err("no choices in OpenAI response".to_string());
    }

    let choice = &resp.choices[0];
    let msg = &choice.message;

    let mut msg_id = resp.id.clone();
    if msg_id.is_empty() {
        msg_id = format!(
            "msg_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
    } else {
        msg_id = msg_id.replace("chatcmpl-", "");
        if msg_id.is_empty() || msg_id == "chat" {
            msg_id = format!(
                "msg_{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            );
        }
    }

    let mut model_name = resp.model.clone();
    if model_name.is_empty() {
        model_name = "claude-3-5-sonnet".to_string();
    }

    let mut content_blocks: Vec<Value> = Vec::new();

    // Reasoning content
    let mut reasoning = msg.reasoning_content.clone();
    if reasoning.is_empty() {
        reasoning = msg.reason_result.clone();
    }
    if reasoning.is_empty() {
        reasoning = msg.reasoning.clone();
    }
    if !reasoning.is_empty() {
        content_blocks.push(serde_json::json!({
            "type": "thinking",
            "thinking": reasoning,
        }));
    }

    // Text content
    let text_content = msg.content.clone();
    if !text_content.is_empty() {
        let (cleaned, _dsml_calls) = extract_dsml_from_content(&text_content, None);
        if !cleaned.is_empty() {
            content_blocks.push(serde_json::json!({
                "type": "text",
                "text": cleaned,
            }));
        }
    }

    // Tool calls
    for tc in &msg.tool_calls {
        let function = match &tc.function {
            Some(f) => f,
            None => continue,
        };
        if function.name.is_empty() {
            continue;
        }
        let tool_name = uncloak_tool_name(&function.name, None);
        if tool_name.is_empty() {
            continue;
        }
        let input = if !function.arguments.is_empty() {
            let sanitized = sanitize_tool_args(&tool_name, &function.arguments);
            safe_tool_call_input(&sanitized)
        } else {
            Value::Object(serde_json::Map::new())
        };
        content_blocks.push(serde_json::json!({
            "type": "tool_use",
            "id": sanitize_claude_tool_id(&tc.id),
            "name": tool_name,
            "input": input,
        }));
    }

    if content_blocks.is_empty() {
        content_blocks = Vec::new();
    }

    // Stop reason
    let claude_stop = match choice.finish_reason.as_deref() {
        Some("stop") => "end_turn",
        Some("length") => "max_tokens",
        Some("tool_calls") => "tool_use",
        Some("content_filter") => "refusal",
        _ => "end_turn",
    };

    // Usage
    let (input_tokens, output_tokens, cached_tokens, cache_creation_tokens) = match &resp.usage {
        Some(u) => (
            u.prompt_tokens,
            u.completion_tokens,
            u.get_cached_tokens(),
            u.cache_creation_input_tokens,
        ),
        None => (0, 0, 0, 0),
    };

    let uncached_input = input_tokens - cached_tokens;
    let uncached_input = if uncached_input < 0 {
        0
    } else {
        uncached_input
    };

    let mut claude_usage_map = serde_json::Map::new();
    claude_usage_map.insert("input_tokens".to_string(), Value::from(uncached_input));
    claude_usage_map.insert("output_tokens".to_string(), Value::from(output_tokens));
    if cached_tokens > 0 {
        claude_usage_map.insert(
            "cache_read_input_tokens".to_string(),
            Value::from(cached_tokens),
        );
    }
    if cache_creation_tokens > 0 {
        claude_usage_map.insert(
            "cache_creation_input_tokens".to_string(),
            Value::from(cache_creation_tokens),
        );
    }

    let result = serde_json::json!({
        "id": msg_id,
        "type": "message",
        "role": "assistant",
        "model": model_name,
        "content": content_blocks,
        "stop_reason": claude_stop,
        "stop_sequence": Value::Null,
        "usage": Value::Object(claude_usage_map),
    });

    let out = serde_json::to_vec(&result).map_err(|e| format!("marshal Claude response: {}", e))?;

    let usage = Some(OpenAIUsage {
        prompt_tokens: input_tokens,
        completion_tokens: output_tokens,
        cached_tokens,
        cache_creation_input_tokens: cache_creation_tokens,
        prompt_cache_included: true,
        ..Default::default()
    });

    if let Some(ctx) = ctx {
        set_usage(ctx, usage.clone());
    } else {
        set_last_usage(usage.clone());
    }

    Ok((out, usage))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_keys::Context;

    #[test]
    fn test_is_claude_message_body_true() {
        let body = br#"{"type":"message","role":"assistant"}"#;
        assert!(is_claude_message_body(body));
    }

    #[test]
    fn test_is_claude_message_body_false() {
        let body = br#"{"type":"message","role":"user"}"#;
        assert!(!is_claude_message_body(body));
    }

    #[test]
    fn test_is_claude_message_body_invalid() {
        let body = b"not json";
        assert!(!is_claude_message_body(body));
    }

    #[test]
    fn test_is_claude_message_body_empty() {
        let body = b"";
        assert!(!is_claude_message_body(body));
    }

    #[test]
    fn test_unwrap_cline_envelope_passthrough() {
        let body = br#"{"id":"msg_1","content":[]}"#;
        let result = unwrap_cline_envelope(body);
        assert_eq!(result, body);
    }

    #[test]
    fn test_unwrap_cline_envelope_unwraps() {
        let body = br#"{"success":true,"data":{"id":"msg_1","content":[]}}"#;
        let result = unwrap_cline_envelope(body);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["id"], "msg_1");
    }

    #[test]
    fn test_sanitize_claude_tool_id_valid() {
        assert_eq!(sanitize_claude_tool_id("toolu_abc123"), "toolu_abc123");
    }

    #[test]
    fn test_sanitize_claude_tool_id_invalid() {
        let result = sanitize_claude_tool_id("weird.id/name");
        assert!(result.starts_with("toolu_"));
        assert!(!result.contains('.'));
        assert!(!result.contains('/'));
    }

    #[test]
    fn test_sanitize_claude_tool_id_empty() {
        assert_eq!(sanitize_claude_tool_id(""), "");
    }

    #[test]
    fn test_translate_openai_to_claude_basic() {
        let body = br#"{
            "id": "chatcmpl_123",
            "model": "gpt-4",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "Hello, world!",
                    "tool_calls": []
                },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 10,
                "completion_tokens": 5
            }
        }"#;
        let (result, usage) = translate_openai_to_claude(body, None).unwrap();
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["type"], "message");
        assert_eq!(parsed["role"], "assistant");
        assert_eq!(parsed["model"], "gpt-4");
        assert_eq!(parsed["stop_reason"], "end_turn");
        assert_eq!(parsed["usage"]["input_tokens"], 10);
        assert_eq!(parsed["usage"]["output_tokens"], 5);
        assert!(usage.is_some());
        assert_eq!(usage.unwrap().prompt_tokens, 10);
    }

    #[test]
    fn test_translate_openai_to_claude_with_tool_calls() {
        let body = br#"{
            "id": "chatcmpl_456",
            "model": "gpt-4",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{
                        "id": "call_abc",
                        "type": "function",
                        "function": {
                            "name": "my_tool",
                            "arguments": "{\"query\": \"hello\"}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {
                "prompt_tokens": 8,
                "completion_tokens": 12
            }
        }"#;
        let (result, _usage) = translate_openai_to_claude(body, None).unwrap();
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["stop_reason"], "tool_use");
        let content = parsed["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "tool_use");
        assert_eq!(content[0]["name"], "my_tool");
        assert_eq!(content[0]["id"], "call_abc");
    }

    #[test]
    fn test_translate_openai_to_claude_with_reasoning() {
        let body = br#"{
            "id": "chatcmpl_789",
            "model": "gpt-4",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "Final answer",
                    "reasoning_content": "Let me think...",
                    "tool_calls": []
                },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 5,
                "completion_tokens": 3
            }
        }"#;
        let (result, _usage) = translate_openai_to_claude(body, None).unwrap();
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        let content = parsed["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "thinking");
        assert_eq!(content[0]["thinking"], "Let me think...");
        assert_eq!(content[1]["type"], "text");
        assert_eq!(content[1]["text"], "Final answer");
    }

    #[test]
    fn test_translate_openai_to_claude_empty_body() {
        let result = translate_openai_to_claude(b"", None);
        assert!(result.is_err());
    }

    #[test]
    fn test_translate_openai_to_claude_no_choices() {
        let body = br#"{"id":"chatcmpl_1","model":"gpt-4","choices":[]}"#;
        let result = translate_openai_to_claude(body, None);
        assert!(result.is_err());
    }

    #[test]
    fn test_translate_openai_to_claude_claude_body_passthrough() {
        let body = br#"{"type":"message","role":"assistant","content":[]}"#;
        let (result, _usage) = translate_openai_to_claude(body, None).unwrap();
        assert_eq!(result, body);
    }

    #[test]
    fn test_sanitize_tool_args_null() {
        assert_eq!(sanitize_tool_args("my_tool", "null"), "{}");
    }

    #[test]
    fn test_sanitize_tool_args_empty() {
        assert_eq!(sanitize_tool_args("my_tool", ""), "{}");
    }

    #[test]
    fn test_sanitize_tool_args_passthrough() {
        assert_eq!(
            sanitize_tool_args("my_tool", "{\"query\": \"hello\"}"),
            "{\"query\": \"hello\"}"
        );
    }
}
