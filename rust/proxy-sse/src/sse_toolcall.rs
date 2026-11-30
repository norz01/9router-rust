//! The Rust port of `internal/proxy/sse_toolcall.go`.
//! StreamToolCallIDFill repairs streamed OpenAI chunks whose tool-call
/// fragments open a new index without an id.

use serde_json::Value;

/// StreamToolCallIDFill repairs streamed OpenAI chunks whose tool-call
/// fragments open a new index without an id. The OpenAI streaming contract
/// puts the id and function.name on the first fragment of a tool call and only
/// index + argument deltas on the rest; some providers open a brand-new index
/// in a late fragment and omit the id entirely, and strict OpenAI-compatible
/// clients answer with "Expected 'id' to be a string" and abort the whole
/// turn. The id is remembered per tool-call index so a later fragment for the
/// same index reuses it.
pub struct StreamToolCallIDFill {
    seen: std::collections::HashMap<i32, String>,
    next: i32,
}

/// next keys the no-index fragments, which upstream tracks as a JS Map
/// under the `undefined` key.
const STREAM_TOOL_CALL_NO_INDEX: i32 = -1;

/// NewStreamToolCallIDFill starts a per-stream fill state. One instance per
/// client stream: ids must stay stable for the life of the stream, not the
/// process.
pub fn new_stream_tool_call_id_fill() -> StreamToolCallIDFill {
    StreamToolCallIDFill {
        seen: std::collections::HashMap::new(),
        next: 0,
    }
}

/// isNonEmptyToolCallDelta reports whether a tool-call delta carries client-meaningful
/// data (id, function name, arguments fragment), non-function tool types, or provider
/// extensions. Known empty function-call placeholders are dropped before allocating ids.
fn is_non_empty_tool_call_delta(tc: &Value) -> bool {
    if let Some(t) = tc.get("type").and_then(|v| v.as_str()) {
        if !t.is_empty() && t != "function" {
            return true;
        }
    }
    if let Some(obj) = tc.as_object() {
        for k in obj.keys() {
            if k != "index" && k != "id" && k != "type" && k != "function" {
                return true;
            }
        }
        if let Some(r#fn) = obj.get("function").and_then(|v| v.as_object()) {
            for k in r#fn.keys() {
                if k != "name" && k != "arguments" {
                    return true;
                }
            }
        }
        if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
            if !id.is_empty() {
                return true;
            }
        }
        if let Some(r#fn) = tc.get("function").and_then(|v| v.as_object()) {
            if let Some(name) = r#fn.get("name").and_then(|v| v.as_str()) {
                if !name.is_empty() {
                    return true;
                }
            }
            if let Some(args) = r#fn.get("arguments").and_then(|v| v.as_str()) {
                if !args.is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

/// streamToolCallIndex extracts the tool call index from a tool call object.
fn stream_tool_call_index(tc: &Value) -> Option<i32> {
    match tc.get("index") {
        Some(Value::Number(n)) => n.as_i64().map(|v| v as i32),
        Some(Value::String(s)) => s.parse::<i32>().ok(),
        _ => None,
    }
}

/// Fill patches one OpenAI chat-completion data payload, returning the new
/// payload and whether it changed. Payloads without "tool_calls" skip parsing
/// entirely, so plain content chunks keep their zero-copy path; a payload that
/// fails to parse is relayed untouched.
impl StreamToolCallIDFill {
    pub fn fill(&mut self, payload: &[u8]) -> (Vec<u8>, bool) {
        if !payload.windows(b"\"tool_calls\"".len()).any(|w| w == b"\"tool_calls\"") {
            return (payload.to_vec(), false);
        }
        let mut chunk: Value = match serde_json::from_slice(payload) {
            Ok(v) => v,
            Err(_) => return (payload.to_vec(), false),
        };
        let mut changed = false;
        let choices = match chunk.get_mut("choices").and_then(|v| v.as_array_mut()) {
            Some(c) => c,
            None => return (payload.to_vec(), false),
        };
        for c in choices.iter_mut() {
            let choice = match c.as_object_mut() {
                Some(o) => o,
                None => continue,
            };
            let delta = match choice.get_mut("delta").and_then(|v| v.as_object_mut()) {
                Some(d) => d,
                None => continue,
            };
            let calls = match delta.get_mut("tool_calls").and_then(|v| v.as_array_mut()) {
                Some(c) => c,
                None => continue,
            };
            // Build new calls list: keep non-empty tool calls, assign IDs to those missing them
            let mut new_calls: Vec<Value> = Vec::with_capacity(calls.len());
            for raw in calls.iter() {
                let tc = match raw.as_object() {
                    Some(o) => o,
                    None => continue,
                };
                if !is_non_empty_tool_call_delta(raw) {
                    continue; // skip empty tool calls
                }
                let mut tc = tc.clone();
                // Check if this tool call has an id
                let has_id = tc.get("id").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty());
                if !has_id {
                    let idx = stream_tool_call_index(raw);
                    let key = idx.unwrap_or(STREAM_TOOL_CALL_NO_INDEX);
                    let id = if idx.is_some() {
                        format!("call_{}_{}", key, std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as i64)
                    } else {
                        self.next += 1;
                        format!("call_{}_{}", self.next, std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as i64)
                    };
                    self.seen.insert(key, id.clone());
                    tc.insert("id".to_string(), Value::String(id));
                    changed = true;
                }
                new_calls.push(Value::Object(tc.clone()));
            }
            *calls = new_calls;
        }
        if !changed {
            return (payload.to_vec(), false);
        }
        let out = serde_json::to_vec(&chunk).unwrap_or_else(|_| payload.to_vec());
        (out, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_stream_tool_call_id_fill() {
        let filler = new_stream_tool_call_id_fill();
        assert!(filler.seen.is_empty());
        assert_eq!(filler.next, 0);
    }

    #[test]
    fn test_is_non_empty_tool_call_delta_with_id() {
        let tc = serde_json::json!({"index": 0, "id": "call_123", "type": "function", "function": {"name": "test"}});
        assert!(is_non_empty_tool_call_delta(&tc));
    }

    #[test]
    fn test_is_non_empty_tool_call_delta_empty() {
        let tc = serde_json::json!({"index": 0, "id": "", "type": "function", "function": {"name": "", "arguments": ""}});
        assert!(!is_non_empty_tool_call_delta(&tc));
    }

    #[test]
    fn test_is_non_empty_tool_call_delta_non_function() {
        let tc = serde_json::json!({"index": 0, "type": "other", "function": {"name": "test"}});
        assert!(is_non_empty_tool_call_delta(&tc));
    }

    #[test]
    fn test_fill_no_tool_calls() {
        let mut filler = new_stream_tool_call_id_fill();
        let payload = br#"{"choices":[{"delta":{"content":"hello"}}]}"#;
        let (result, changed) = filler.fill(payload);
        assert!(!changed);
        assert_eq!(result, payload);
    }

    #[test]
    fn test_fill_with_tool_calls_no_id() {
        let mut filler = new_stream_tool_call_id_fill();
        let payload = br#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"test"}}]}}]}"#;
        let (result, changed) = filler.fill(payload);
        assert!(changed);
        let result_str = String::from_utf8_lossy(&result);
        assert!(result_str.contains("\"id\":\"call_"));
    }

    #[test]
    fn test_stream_tool_call_index() {
        let tc = serde_json::json!({"index": 5});
        assert_eq!(stream_tool_call_index(&tc), Some(5));
    }

    #[test]
    fn test_stream_tool_call_index_string() {
        let tc = serde_json::json!({"index": "3"});
        assert_eq!(stream_tool_call_index(&tc), Some(3));
    }

    #[test]
    fn test_stream_tool_call_index_missing() {
        let tc = serde_json::json!({"id": "call_123"});
        assert_eq!(stream_tool_call_index(&tc), None);
    }
}
