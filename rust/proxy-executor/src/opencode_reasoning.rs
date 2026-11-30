//! The Rust port of `internal/proxy/executor/opencode_reasoning.go`.
//! reasoningTextFromDeltaMap mirrors translator.extractReasoningText for the
//! raw-map deltas the SSE relays and aggregator work with: reasoning_content,
//! then reasoning, then reasoning_details[] (bare strings or text/content
//! objects), joined with no separator.
//! liftReasoningAliasesPayload patches one OpenAI SSE data payload, adding the
//! canonical reasoning_content field when an upstream streams the vendor
//! aliases instead (OpenCode Free's MiMo route: reasoning + reasoning_details[]).
//! Only ever adds — the aliases stay intact for clients that read them — and
//! never touches a delta that already carries reasoning_content. Payloads
//! without an alias field are returned untouched without parsing.

use serde_json::Value;

/// reasoningTextFromDeltaMap mirrors translator.extractReasoningText for the
/// raw-map deltas the SSE relays and aggregator work with.
pub fn reasoning_text_from_delta_map(delta: &Value) -> String {
    if let Some(s) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    if let Some(s) = delta.get("reasoning").and_then(|v| v.as_str()) {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    let details = match delta.get("reasoning_details").and_then(|v| v.as_array()) {
        Some(d) => d,
        None => return String::new(),
    };
    let mut b = String::new();
    for d in details {
        match d {
            Value::String(s) => {
                if !s.is_empty() {
                    b.push_str(s);
                }
            }
            Value::Object(v) => {
                if let Some(s) = v.get("text").and_then(|v| v.as_str()) {
                    if !s.is_empty() {
                        b.push_str(s);
                    }
                } else if let Some(s) = v.get("content").and_then(|v| v.as_str()) {
                    if !s.is_empty() {
                        b.push_str(s);
                    }
                }
            }
            _ => {}
        }
    }
    b
}

/// liftReasoningAliasesPayload patches one OpenAI SSE data payload, adding the
/// canonical reasoning_content field when an upstream streams the vendor
/// aliases instead (OpenCode Free's MiMo route: reasoning + reasoning_details[]).
/// Only ever adds — the aliases stay intact for clients that read them — and
/// never touches a delta that already carries reasoning_content. Payloads
/// without an alias field are returned untouched without parsing.
pub fn lift_reasoning_aliases_payload(payload: &[u8]) -> Vec<u8> {
    if !payload
        .windows(b"\"reasoning".len())
        .any(|w| w == b"\"reasoning")
    {
        return payload.to_vec();
    }
    let mut chunk: Value = match serde_json::from_slice(payload) {
        Ok(v) => v,
        Err(_) => return payload.to_vec(),
    };
    let choices = match chunk.get_mut("choices").and_then(|v| v.as_array_mut()) {
        Some(c) => c,
        None => return payload.to_vec(),
    };
    let mut changed = false;
    for c in choices.iter_mut() {
        let choice = match c.as_object_mut() {
            Some(o) => o,
            None => continue,
        };
        let delta = match choice.get_mut("delta").and_then(|v| v.as_object_mut()) {
            Some(d) => d,
            None => continue,
        };
        if let Some(s) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
            if !s.is_empty() {
                continue;
            }
        }
        let text = reasoning_text_from_delta_map(&Value::Object(delta.clone()));
        if !text.is_empty() {
            delta.insert("reasoning_content".to_string(), Value::String(text));
            changed = true;
        }
    }
    if !changed {
        return payload.to_vec();
    }
    serde_json::to_vec(&chunk).unwrap_or_else(|_| payload.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reasoning_text_from_delta_map_reasoning_content() {
        let delta = serde_json::json!({"reasoning_content": "hello"});
        assert_eq!(reasoning_text_from_delta_map(&delta), "hello");
    }

    #[test]
    fn test_reasoning_text_from_delta_map_reasoning() {
        let delta = serde_json::json!({"reasoning": "thinking"});
        assert_eq!(reasoning_text_from_delta_map(&delta), "thinking");
    }

    #[test]
    fn test_reasoning_text_from_delta_map_reasoning_details() {
        let delta = serde_json::json!({"reasoning_details": [{"text": "think"}, {"text": "ing"}]});
        assert_eq!(reasoning_text_from_delta_map(&delta), "thinking");
    }

    #[test]
    fn test_reasoning_text_from_delta_map_empty() {
        let delta = serde_json::json!({});
        assert_eq!(reasoning_text_from_delta_map(&delta), "");
    }

    #[test]
    fn test_lift_reasoning_aliases_payload_adds_reasoning_content() {
        let payload = r#"{"choices":[{"delta":{"reasoning":"think"}}]}"#;
        let result = lift_reasoning_aliases_payload(payload.as_bytes());
        let result_str = String::from_utf8_lossy(&result);
        assert!(result_str.contains("reasoning_content"));
        assert!(result_str.contains("\"think\""));
    }

    #[test]
    fn test_lift_reasoning_aliases_payload_no_change() {
        let payload = b"{\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}";
        let result = lift_reasoning_aliases_payload(payload);
        assert_eq!(result, payload);
    }

    #[test]
    fn test_lift_reasoning_aliases_payload_already_has_reasoning_content() {
        let payload =
            r#"{"choices":[{"delta":{"reasoning_content":"already there","reasoning":"think"}}]}"#;
        let result = lift_reasoning_aliases_payload(payload.as_bytes());
        let result_str = String::from_utf8_lossy(&result);
        // Should not add another reasoning_content since one already exists
        assert!(result_str.contains("already there"));
    }
}
