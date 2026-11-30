//! The Rust port of `internal/proxy/executor/commandcode_request.go`.
//! CommandCode request transformation: message conversion, tool call handling,
//! max_tokens clamping, and tool projection.

use serde_json::{Value, json};

/// command_code_max_tokens_limit is the ceiling the live /alpha/generate endpoint
/// enforces on params.max_tokens. A larger budget is rejected with a 400, so
/// an over-limit client budget is clamped down to it rather than forwarded.
const COMMAND_CODE_MAX_TOKENS_LIMIT: i64 = 200_000;

/// commandcode_flatten_text mirrors upstream flattenText
/// (open-sse/translator/request/openai-to-commandcode.js:19): OpenAI content
/// arrays collapse into one string, blank parts are dropped, and any other
/// non-string value is stringified rather than dropped.
pub fn commandcode_flatten_text(content: &Value) -> String {
    match content {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            let mut texts: Vec<String> = Vec::with_capacity(parts.len());
            for p in parts {
                match p {
                    Value::String(s) => texts.push(s.clone()),
                    Value::Object(m) => {
                        if let Some(txt) = m.get("text").and_then(|v| v.as_str()) {
                            texts.push(txt.to_string());
                        }
                    }
                    _ => {}
                }
            }
            texts.join("\n")
        }
        _ => format!("{}", content),
    }
}

/// commandcode_user_content_blocks mirrors upstream toContentBlocks
/// (open-sse/translator/request/openai-to-commandcode.js:75): CommandCode never
/// accepts a raw string as content, so a user turn is always a block array and
/// nil/empty/unusable content becomes one empty text block.
pub fn commandcode_user_content_blocks(content: &Value) -> Vec<Value> {
    match content {
        Value::Null => vec![json!({"type": "text", "text": ""})],
        Value::String(s) => vec![json!({"type": "text", "text": s})],
        Value::Array(parts) => {
            let mut blocks: Vec<Value> = Vec::with_capacity(parts.len());
            for part in parts {
                match part {
                    Value::String(p) => {
                        blocks.push(json!({"type": "text", "text": p}));
                    }
                    Value::Object(p) => {
                        if p.get("type").and_then(|v| v.as_str()) == Some("text") {
                            if let Some(txt) = p.get("text").and_then(|v| v.as_str()) {
                                blocks.push(json!({"type": "text", "text": txt}));
                                continue;
                            }
                        }
                        if let Some(img) = to_commandcode_image_block(part) {
                            blocks.push(img);
                            continue;
                        }
                        if let Some(txt) = p.get("text").and_then(|v| v.as_str()) {
                            blocks.push(json!({"type": "text", "text": txt}));
                        }
                    }
                    _ => {}
                }
            }
            if !blocks.is_empty() {
                return blocks;
            }
            vec![json!({"type": "text", "text": ""})]
        }
        _ => vec![json!({"type": "text", "text": format!("{}", content)})],
    }
}

/// commandcode_parse_tool_arguments mirrors upstream safeParseJson
/// (open-sse/translator/request/openai-to-commandcode.js:100): a JSON string
/// becomes the parsed object, a non-string value passes through, and a nil or
/// unparseable value becomes {} so input never serialises as null.
pub fn commandcode_parse_tool_arguments(v: &Value) -> Value {
    match v {
        Value::Null => Value::Object(serde_json::Map::new()),
        Value::String(s) => match serde_json::from_str(s) {
            Ok(parsed) => match parsed {
                Value::Null => Value::Object(serde_json::Map::new()),
                other => other,
            },
            Err(_) => Value::Object(serde_json::Map::new()),
        },
        other => other.clone(),
    }
}

/// commandcode_tool_result_message converts an OpenAI role:"tool" turn into the
/// tool-result block the provider accepts, on a role:"tool" message.
pub fn commandcode_tool_result_message(msg: &Value) -> Value {
    let tool_call_id = msg
        .get("tool_call_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let tool_name = msg.get("name").and_then(|v| v.as_str()).unwrap_or("");

    json!({
        "role": "tool",
        "content": [{
            "type": "tool-result",
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "output": {
                "type": "text",
                "value": commandcode_flatten_text(msg.get("content").unwrap_or(&Value::Null)),
            }
        }]
    })
}

/// commandcode_assistant_blocks mirrors upstream convertMessages' assistant branch
/// (openai-to-commandcode.js:130-155): empty content with no tool calls falls back
/// to one empty text block (JS:153); reasoning block (emitted when there is
/// reasoning text OR tool calls, using " " as the placeholder), then text, then
/// one tool-call block per OpenAI tool_call with parsed arguments.
pub fn commandcode_assistant_blocks(msg: &Value) -> Vec<Value> {
    let reasoning = msg
        .get("reasoning_content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let reasoning = if reasoning.is_empty() {
        msg.get("thought")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        reasoning
    };
    let reasoning = if reasoning.is_empty() {
        msg.get("reasoning")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        reasoning
    };

    let tool_calls = msg
        .get("tool_calls")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut blocks: Vec<Value> = Vec::with_capacity(tool_calls.len() + 2);
    if !reasoning.is_empty() || !tool_calls.is_empty() {
        let reasoning = if reasoning.is_empty() {
            " ".to_string()
        } else {
            reasoning
        };
        blocks.push(json!({"type": "reasoning", "text": reasoning}));
    }
    if let Some(text) = msg.get("content").and_then(|v| {
        let t = commandcode_flatten_text(v);
        if t.is_empty() { None } else { Some(t) }
    }) {
        blocks.push(json!({"type": "text", "text": text}));
    }
    for raw in &tool_calls {
        let call = match raw.as_object() {
            Some(c) => c,
            None => continue,
        };
        let mut tool_call_id = call
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mut tool_name = call
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let r#fn = call.get("function").and_then(|v| v.as_object());
        if tool_name.is_empty() {
            if let Some(r#fn) = r#fn {
                tool_name = r#fn
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
            }
        }
        if tool_call_id.is_empty() {
            if let Some(r#fn) = r#fn {
                tool_call_id = r#fn
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
            }
        }
        blocks.push(json!({
            "type": "tool-call",
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "input": commandcode_parse_tool_arguments(
                r#fn.and_then(|f| f.get("arguments")).unwrap_or(&Value::Null),
            ),
        }));
    }
    if blocks.is_empty() {
        blocks.push(json!({"type": "text", "text": ""}));
    }
    blocks
}

/// commandcode_convert_messages mirrors upstream convertMessages
/// (openai-to-commandcode.js:106). Returns the
/// converted messages plus the joined system prompt ("" when there is none).
/// Deliberate local divergence from upstream: a developer role feeds the system
/// prompt instead of being downgraded to a user turn.
pub fn commandcode_convert_messages(raw_msgs: &[Value]) -> (Vec<Value>, String) {
    let mut converted: Vec<Value> = Vec::with_capacity(raw_msgs.len());
    let mut system_texts: Vec<String> = Vec::with_capacity(2);

    for raw in raw_msgs {
        let msg = match raw.as_object() {
            Some(m) => m,
            None => continue,
        };
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        match role {
            "system" | "developer" => {
                if let Some(text) = msg.get("content").and_then(|v| {
                    let t = commandcode_flatten_text(v);
                    if t.is_empty() { None } else { Some(t) }
                }) {
                    system_texts.push(text);
                }
            }
            "tool" => {
                converted.push(commandcode_tool_result_message(raw));
            }
            "assistant" => {
                let mut blocks_map = serde_json::Map::new();
                blocks_map.insert("role".to_string(), Value::String("assistant".to_string()));
                blocks_map.insert(
                    "content".to_string(),
                    Value::Array(commandcode_assistant_blocks(raw)),
                );
                converted.push(Value::Object(blocks_map));
            }
            _ => {
                let mut blocks_map = serde_json::Map::new();
                blocks_map.insert("role".to_string(), Value::String("user".to_string()));
                blocks_map.insert(
                    "content".to_string(),
                    Value::Array(commandcode_user_content_blocks(
                        msg.get("content").unwrap_or(&Value::Null),
                    )),
                );
                converted.push(Value::Object(blocks_map));
            }
        }
    }
    (converted, system_texts.join("\n\n"))
}

/// commandcode_max_tokens mirrors upstream `body.max_tokens ?? body.max_output_tokens
/// ?? DEFAULT_MAX_TOKENS`, with one spelling appended: max_completion_tokens.
/// The fallback stays 1024 (upstream 64000): the free tier the provider bills
/// against rejects a larger budget. A null value is an absent value, the way
/// upstream's nullish coalescing reads it.
///
/// max_completion_tokens is last, not first, so every body that resolved a
/// budget before this branch existed still resolves the same one. It is here
/// because normalize_chat_token_fields drops max_tokens from a body that carries
/// both, and this provider reads only max_tokens: without this branch the
/// client's budget was discarded and the 1024 default was billed in its place.
///
/// The resolved budget is clamped to command_code_max_tokens_limit (upstream
/// decolua/9router#5268): /v1/models advertises 384000 maxOutput for cmc/*,
/// but the endpoint rejects max_tokens above 200000, so an unclamped value
/// turns a working client (pi etc.) into a 400.
pub fn commandcode_max_tokens(body: &Value) -> Value {
    let mut v: Option<&Value> = None;

    if let Some(x) = body.get("max_tokens") {
        if !x.is_null() {
            v = Some(x);
        }
    }
    if v.is_none() {
        if let Some(x) = body.get("max_output_tokens") {
            if !x.is_null() {
                v = Some(x);
            }
        }
    }
    if v.is_none() {
        if let Some(x) = body.get("max_completion_tokens") {
            if !x.is_null() {
                v = Some(x);
            }
        }
    }

    let v = match v {
        Some(v) => v,
        None => return Value::Number(1024.into()),
    };

    if let Some(n) = v.as_i64() {
        if n > COMMAND_CODE_MAX_TOKENS_LIMIT {
            return Value::Number(COMMAND_CODE_MAX_TOKENS_LIMIT.into());
        }
        return Value::Number(n.into());
    }
    if let Some(n) = v.as_u64() {
        if n > COMMAND_CODE_MAX_TOKENS_LIMIT as u64 {
            return Value::Number(COMMAND_CODE_MAX_TOKENS_LIMIT.into());
        }
        return Value::Number(n.into());
    }
    if let Some(n) = v.as_f64() {
        if n > COMMAND_CODE_MAX_TOKENS_LIMIT as f64 {
            return Value::Number(serde_json::Number::from(COMMAND_CODE_MAX_TOKENS_LIMIT));
        }
        return Value::Number(serde_json::Number::from_f64(n).unwrap());
    }
    v.clone()
}

/// commandcode_tools projects the tool declarations onto the three keys the
/// CommandCode schema takes. Upstream's convertTools emits exactly
/// {name, description, input_schema}, and a Claude-shaped tool carries
/// cache_control markers and a strict flag the schema does not define.
pub fn commandcode_tools(tools: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(tools.len());
    for t in tools {
        let m = match t.as_object() {
            Some(m) => m,
            None => {
                out.push(t.clone());
                continue;
            }
        };
        let name = match m.get("name") {
            Some(n) => n.clone(),
            None => {
                out.push(t.clone());
                continue;
            }
        };
        let mut projected = serde_json::Map::new();
        projected.insert("name".to_string(), name);
        if let Some(desc) = m.get("description") {
            projected.insert("description".to_string(), desc.clone());
        }
        if let Some(schema) = m.get("input_schema") {
            projected.insert("input_schema".to_string(), schema.clone());
        }
        out.push(Value::Object(projected));
    }
    out
}

/// to_commandcode_image_block converts an OpenAI image content block to a
/// CommandCode image block. Returns None if the block is not an image.
fn to_commandcode_image_block(block: &Value) -> Option<Value> {
    if block.get("type").and_then(|v| v.as_str()) != Some("image_url") {
        return None;
    }
    let image_url = block.get("image_url")?;
    let url = image_url.get("url")?.as_str()?;
    Some(Value::Object(serde_json::Map::from_iter([
        ("type".to_string(), Value::String("image".to_string())),
        ("url".to_string(), Value::String(url.to_string())),
    ])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_commandcode_flatten_text_string() {
        assert_eq!(commandcode_flatten_text(&json!("hello")), "hello");
    }

    #[test]
    fn test_commandcode_flatten_text_null() {
        assert_eq!(commandcode_flatten_text(&Value::Null), "");
    }

    #[test]
    fn test_commandcode_flatten_text_array() {
        let body = serde_json::from_str(r#"["hello", "world"]"#).unwrap();
        assert_eq!(commandcode_flatten_text(&body), "hello\nworld");
    }

    #[test]
    fn test_commandcode_flatten_text_array_with_blocks() {
        let body = serde_json::from_str(
            r#"[{"type": "text", "text": "hello"}, {"type": "text", "text": "world"}]"#,
        )
        .unwrap();
        assert_eq!(commandcode_flatten_text(&body), "hello\nworld");
    }

    #[test]
    fn test_commandcode_flatten_text_object() {
        let body = serde_json::from_str(r#"{"key": "value"}"#).unwrap();
        assert_eq!(commandcode_flatten_text(&body), r#"{"key":"value"}"#);
    }

    #[test]
    fn test_commandcode_user_content_blocks_string() {
        let blocks = commandcode_user_content_blocks(&json!("hello"));
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "hello");
    }

    #[test]
    fn test_commandcode_user_content_blocks_null() {
        let blocks = commandcode_user_content_blocks(&Value::Null);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "");
    }

    #[test]
    fn test_commandcode_parse_tool_arguments_string() {
        let result = commandcode_parse_tool_arguments(&json!(r#"{"key": "value"}"#));
        assert_eq!(result["key"], "value");
    }

    #[test]
    fn test_commandcode_parse_tool_arguments_null() {
        let result = commandcode_parse_tool_arguments(&Value::Null);
        assert_eq!(result, Value::Object(serde_json::Map::new()));
    }

    #[test]
    fn test_commandcode_parse_tool_arguments_invalid_json() {
        let result = commandcode_parse_tool_arguments(&Value::String("not json".to_string()));
        assert_eq!(result, Value::Object(serde_json::Map::new()));
    }

    #[test]
    fn test_commandcode_parse_tool_arguments_object() {
        let input = Value::Object(serde_json::Map::from_iter([(
            "key".to_string(),
            Value::String("value".to_string()),
        )]));
        let result = commandcode_parse_tool_arguments(&input);
        assert_eq!(result["key"], "value");
    }

    #[test]
    fn test_commandcode_tool_result_message() {
        let msg = Value::Object(serde_json::Map::from_iter([
            (
                "tool_call_id".to_string(),
                Value::String("call_123".to_string()),
            ),
            ("name".to_string(), Value::String("my_tool".to_string())),
            (
                "content".to_string(),
                Value::String("result text".to_string()),
            ),
        ]));
        let result = commandcode_tool_result_message(&msg);
        assert_eq!(result["role"], "tool");
        assert_eq!(result["content"][0]["type"], "tool-result");
        assert_eq!(result["content"][0]["toolCallId"], "call_123");
        assert_eq!(result["content"][0]["toolName"], "my_tool");
        assert_eq!(result["content"][0]["output"]["value"], "result text");
    }

    #[test]
    fn test_commandcode_assistant_blocks_text_only() {
        let msg = Value::Object(serde_json::Map::from_iter([(
            "content".to_string(),
            Value::String("hello".to_string()),
        )]));
        let blocks = commandcode_assistant_blocks(&msg);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "hello");
    }

    #[test]
    fn test_commandcode_assistant_blocks_empty() {
        let msg = Value::Object(serde_json::Map::new());
        let blocks = commandcode_assistant_blocks(&msg);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "");
    }

    #[test]
    fn test_commandcode_assistant_blocks_with_reasoning() {
        let msg = Value::Object(serde_json::Map::from_iter([(
            "reasoning_content".to_string(),
            Value::String("thinking...".to_string()),
        )]));
        let blocks = commandcode_assistant_blocks(&msg);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "reasoning");
        assert_eq!(blocks[0]["text"], "thinking...");
    }

    #[test]
    fn test_commandcode_max_tokens_no_tokens() {
        let body = Value::Object(serde_json::Map::new());
        let result = commandcode_max_tokens(&body);
        assert_eq!(result, Value::Number(1024.into()));
    }

    #[test]
    fn test_commandcode_max_tokens_clamped() {
        let body = Value::Object(serde_json::Map::from_iter([(
            "max_tokens".to_string(),
            Value::Number(300000.into()),
        )]));
        let result = commandcode_max_tokens(&body);
        assert_eq!(result, Value::Number(COMMAND_CODE_MAX_TOKENS_LIMIT.into()));
    }

    #[test]
    fn test_commandcode_max_tokens_max_output_tokens() {
        let body = Value::Object(serde_json::Map::from_iter([(
            "max_output_tokens".to_string(),
            Value::Number(5000.into()),
        )]));
        let result = commandcode_max_tokens(&body);
        assert_eq!(result, Value::Number(5000.into()));
    }

    #[test]
    fn test_commandcode_max_tokens_max_completion_tokens() {
        let body = Value::Object(serde_json::Map::from_iter([(
            "max_completion_tokens".to_string(),
            Value::Number(3000.into()),
        )]));
        let result = commandcode_max_tokens(&body);
        assert_eq!(result, Value::Number(3000.into()));
    }

    #[test]
    fn test_commandcode_tools_empty() {
        let result = commandcode_tools(&[]);
        assert!(result.is_empty());
    }

    #[test]
    fn test_commandcode_tools_with_name() {
        let tools = vec![json!({
            "name": "my_tool",
            "description": "a tool",
            "input_schema": {"type": "object"}
        })];
        let result = commandcode_tools(&tools);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0]["name"], "my_tool");
        assert_eq!(result[0]["description"], "a tool");
        assert_eq!(result[0]["input_schema"]["type"], "object");
    }

    #[test]
    fn test_commandcode_convert_messages_system_and_user() {
        let raw_msgs = vec![
            json!({"role": "system", "content": "system prompt"}),
            json!({"role": "user", "content": "hello"}),
        ];
        let (messages, system) = commandcode_convert_messages(&raw_msgs);
        assert_eq!(system, "system prompt");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "user");
    }

    #[test]
    fn test_commandcode_convert_messages_developer_feeds_system() {
        let raw_msgs = vec![json!({"role": "developer", "content": "dev prompt"})];
        let (messages, system) = commandcode_convert_messages(&raw_msgs);
        assert_eq!(system, "dev prompt");
        assert!(messages.is_empty());
    }

    #[test]
    fn test_commandcode_convert_messages_tool() {
        let raw_msgs = vec![json!({
            "role": "tool",
            "tool_call_id": "call_1",
            "name": "my_tool",
            "content": "tool result"
        })];
        let (messages, _system) = commandcode_convert_messages(&raw_msgs);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["role"], "tool");
    }
}
