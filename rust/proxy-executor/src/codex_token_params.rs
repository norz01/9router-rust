//! The Rust port of `internal/proxy/executor/codex_token_params.go`.
//! Codex token parameter handling: strips unsupported parameters, stored item
//! references, and enforces the Responses API allowlist.

use serde_json::{Value, json};
use std::sync::OnceLock;

// codexServerIDPattern matches server-generated item IDs that must be stripped
// when store=false.
static CODEX_SERVER_ID_PATTERN: OnceLock<regex::Regex> = OnceLock::new();

fn codex_server_id_pattern() -> &'static regex::Regex {
    CODEX_SERVER_ID_PATTERN.get_or_init(|| regex::Regex::new(r"^(rs|fc|resp|msg)_").unwrap())
}

/// codexResponsesAllowlist defines the parameters accepted by the ChatGPT Codex
// Responses API. Port of RESPONSES_API_ALLOWLIST from open-sse/executors/codex.js.
const CODEX_RESPONSES_ALLOWLIST: &[&str] = &[
    "model",
    "input",
    "instructions",
    "tools",
    "tool_choice",
    "stream",
    "store",
    "reasoning",
    "service_tier",
    "include",
    "prompt_cache_key",
    "client_metadata",
    "text",
    "parallel_tool_calls",
];

/// stripCodexStoredItemReferences strips server-generated item references and IDs
/// from input. When store=false, the backend cannot look up stored server item IDs
/// (rs_, fc_, resp_, msg_) and fails or invalidates session state.
/// Port of stripStoredItemReferences from open-sse/executors/codex.js.
pub fn strip_codex_stored_item_references(
    envelope: &mut Value,
    _preserve_lite_prefix: bool,
) -> bool {
    let raw_input = match envelope.get("input") {
        Some(v) => v,
        None => return false,
    };
    let slice = match response_input_items(raw_input) {
        Some(v) => v,
        None => return false,
    };
    if slice.is_empty() {
        return false;
    }
    let mut filtered: Vec<Value> = Vec::with_capacity(slice.len());
    let mut changed = false;
    for item in slice {
        if let Value::String(s) = &item {
            if is_codex_server_id(s) {
                changed = true;
                continue;
            }
            filtered.push(item.clone());
            continue;
        }
        if let Some(m) = item.as_object() {
            if m.get("type").and_then(|v| v.as_str()) == Some("item_reference") {
                changed = true;
                continue;
            }
            if let Some(id) = m.get("id").and_then(|v| v.as_str()) {
                if is_codex_server_id(id) {
                    let is_dev_msg = m.get("role").and_then(|v| v.as_str()) == Some("developer")
                        && id.starts_with("msg_");
                    if !is_dev_msg {
                        changed = true;
                        let mut m2 = m.clone();
                        m2.remove("id");
                        filtered.push(Value::Object(m2));
                        continue;
                    }
                }
            }
        }
        filtered.push(item.clone());
    }
    if changed {
        envelope["input"] = Value::Array(filtered);
    }
    changed
}

/// injectCodexReasoningInclude ensures reasoning encrypted content is included
/// for multi-turn reasoning continuity when store=false.
///
/// We deliberately guard on envelope["include"] != nil so a client-supplied
/// include list (e.g. logprobs) is preserved rather than overwritten
/// unconditionally.
pub fn inject_codex_reasoning_include(envelope: &mut Value) -> bool {
    if envelope.get("include").is_some() {
        return false;
    }
    let r_map = match envelope.get("reasoning").and_then(|v| v.as_object()) {
        Some(m) => m,
        None => return false,
    };
    let eff = r_map.get("effort").and_then(|v| v.as_str()).unwrap_or("");
    if !eff.is_empty() && eff != "none" {
        envelope["include"] = json!(["reasoning.encrypted_content"]);
        return true;
    }
    false
}

/// stripCodexUnsupportedTokenParams removes the parameters the ChatGPT Codex
/// OAuth backend rejects with 400 "Unsupported parameter: ...", strips stored
/// item references, injects reasoning include, and enforces the Responses API
/// allowlist.
pub fn strip_codex_unsupported_token_params(body: &[u8], responses_lite: &[bool]) -> Vec<u8> {
    let mut envelope: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return body.to_vec(),
    };

    let preserve_lite_prefix = !responses_lite.is_empty() && responses_lite[0];
    let mut changed = false;

    for key in [
        "temperature",
        "top_p",
        "frequency_penalty",
        "presence_penalty",
        "logprobs",
        "top_logprobs",
        "n",
        "seed",
        "max_tokens",
        "max_completion_tokens",
        "max_output_tokens",
        "user",
        "prompt_cache_retention",
        "metadata",
        "stream_options",
        "safety_identifier",
        "previous_response_id",
    ] {
        if envelope.get(key).is_some() {
            if let Some(m) = envelope.as_object_mut() {
                m.remove(key);
            }
            changed = true;
        }
    }
    changed = normalize_codex_service_tier(&mut envelope) || changed;
    changed = strip_codex_stored_item_references(&mut envelope, preserve_lite_prefix) || changed;
    changed = inject_codex_reasoning_include(&mut envelope) || changed;

    // Final allowlist filter (preserves internal _ flags like _compact)
    if let Some(m) = envelope.as_object_mut() {
        let keys: Vec<String> = m.keys().cloned().collect();
        for k in keys {
            if !CODEX_RESPONSES_ALLOWLIST.contains(&k.as_str()) && !k.starts_with('_') {
                m.remove(&k);
                changed = true;
            }
        }
    }

    if !changed {
        return body.to_vec();
    }

    proxy_executor_core::marshal_stable(&envelope).unwrap_or_else(|_| body.to_vec())
}

/// normalizeCodexServiceTier applies the Codex backend's service_tier rule and
/// drops the client-only "speed" hint.
pub fn normalize_codex_service_tier(envelope: &mut Value) -> bool {
    let mut changed = false;
    if let Some(raw) = envelope.get("service_tier") {
        let s = raw.as_str();
        match s {
            Some(s) if s == "fast" => {
                if let Some(m) = envelope.as_object_mut() {
                    m.insert(
                        "service_tier".to_string(),
                        Value::String("priority".to_string()),
                    );
                }
                changed = true;
            }
            Some(s) if s == "priority" => {
                // Already the one value the backend accepts; leave it.
            }
            _ if truthy(raw) => {
                if let Some(m) = envelope.as_object_mut() {
                    m.remove("service_tier");
                }
                changed = true;
            }
            _ => {}
        }
    }
    if envelope.get("speed").is_some() {
        if let Some(m) = envelope.as_object_mut() {
            m.remove("speed");
        }
        changed = true;
    }
    changed
}

/// truthy mirrors JavaScript's truthiness for the values JSON can hold.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                f != 0.0
            } else if let Some(i) = n.as_i64() {
                i != 0
            } else {
                true
            }
        }
        Value::Array(_) => true, // an array is truthy in JS
        Value::Object(_) => true,
    }
}

/// responseInputItems coerces an input/tools array to Vec<Value>. The two build
/// paths produce different concrete slices — Vec<Value> for a body that already
/// arrives in Responses shape, Vec<Map<String, Value>> for one converted from
/// Chat Completions — and the lite rewrite has to see whichever it is handed.
/// A type it cannot read is reported so the caller can leave that body alone
/// rather than silently replacing the conversation with the prefix.
fn response_input_items(items: &Value) -> Option<Vec<Value>> {
    match items {
        Value::Null => Some(Vec::new()),
        Value::Array(arr) => Some(arr.clone()),
        _ => None,
    }
}

/// is_codex_server_id reports whether a string matches the server-generated ID
/// pattern (rs_, fc_, resp_, msg_).
fn is_codex_server_id(s: &str) -> bool {
    codex_server_id_pattern().is_match(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strip_codex_unsupported_token_params_basic() {
        let body = br#"{
            "model": "codex-mini",
            "input": "hello",
            "temperature": 0.7,
            "top_p": 1.0,
            "service_tier": "fast",
            "speed": "high",
            "unknown_param": "should_be_removed"
        }"#;
        let result = strip_codex_unsupported_token_params(body, &[]);
        let parsed: Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(parsed["model"], "codex-mini");
        assert_eq!(parsed["input"], "hello");
        assert_eq!(parsed["service_tier"], "priority");
        assert!(parsed.get("temperature").is_none());
        assert!(parsed.get("top_p").is_none());
        assert!(parsed.get("speed").is_none());
        assert!(parsed.get("unknown_param").is_none());
    }

    #[test]
    fn test_strip_codex_unsupported_token_params_no_change() {
        let body = br#"{"model": "codex-mini", "input": "hello"}"#;
        let result = strip_codex_unsupported_token_params(body, &[]);
        assert_eq!(result, body);
    }

    #[test]
    fn test_strip_codex_stored_item_references() {
        let mut envelope: Value = serde_json::from_slice(
            br#"{"input": ["rs_123", {"type": "item_reference", "id": "fc_456"}, {"id": "msg_789", "role": "developer", "type": "message"}]}"#,
        )
        .unwrap();
        let changed = strip_codex_stored_item_references(&mut envelope, false);
        assert!(changed);
        let input = envelope.get("input").unwrap().as_array().unwrap();
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["id"], "msg_789");
    }

    #[test]
    fn test_strip_codex_stored_item_references_preserve_lite() {
        let mut envelope: Value = serde_json::from_slice(
            br#"{"input": [{"id": "msg_789", "role": "developer", "type": "message"}]}"#,
        )
        .unwrap();
        let changed = strip_codex_stored_item_references(&mut envelope, true);
        assert!(!changed); // msg_ with developer role is preserved when preserve_lite_prefix
        let input = envelope.get("input").unwrap().as_array().unwrap();
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["id"], "msg_789");
    }

    #[test]
    fn test_inject_codex_reasoning_include() {
        let mut envelope: Value =
            serde_json::from_slice(br#"{"reasoning": {"effort": "high"}}"#).unwrap();
        let changed = inject_codex_reasoning_include(&mut envelope);
        assert!(changed);
        assert_eq!(envelope["include"], json!(["reasoning.encrypted_content"]));
    }

    #[test]
    fn test_inject_codex_reasoning_include_no_change() {
        let mut envelope: Value = serde_json::from_slice(
            br#"{"include": ["logprobes"], "reasoning": {"effort": "high"}}"#,
        )
        .unwrap();
        let changed = inject_codex_reasoning_include(&mut envelope);
        assert!(!changed);
    }

    #[test]
    fn test_inject_codex_reasoning_include_no_reasoning() {
        let mut envelope: Value = serde_json::from_slice(br#"{}"#).unwrap();
        let changed = inject_codex_reasoning_include(&mut envelope);
        assert!(!changed);
    }

    #[test]
    fn test_normalize_codex_service_tier_fast() {
        let mut envelope: Value = serde_json::from_slice(br#"{"service_tier": "fast"}"#).unwrap();
        let changed = normalize_codex_service_tier(&mut envelope);
        assert!(changed);
        assert_eq!(envelope["service_tier"], "priority");
    }

    #[test]
    fn test_normalize_codex_service_tier_priority() {
        let mut envelope: Value =
            serde_json::from_slice(br#"{"service_tier": "priority"}"#).unwrap();
        let changed = normalize_codex_service_tier(&mut envelope);
        assert!(!changed);
        assert_eq!(envelope["service_tier"], "priority");
    }

    #[test]
    fn test_normalize_codex_service_tier_delete_truthy() {
        let mut envelope: Value = serde_json::from_slice(br#"{"service_tier": "medium"}"#).unwrap();
        let changed = normalize_codex_service_tier(&mut envelope);
        assert!(changed);
        assert!(envelope.get("service_tier").is_none());
    }

    #[test]
    fn test_truthy() {
        assert!(!truthy(&Value::Null));
        assert!(truthy(&Value::Bool(true)));
        assert!(!truthy(&Value::Bool(false)));
        assert!(truthy(&Value::String("hello".to_string())));
        assert!(!truthy(&Value::String("".to_string())));
        assert!(!truthy(&Value::Number(0.into())));
        assert!(!truthy(&json!(0.0)));
        assert!(truthy(&Value::Number(1.into())));
        assert!(truthy(&Value::Array(vec![])));
        assert!(truthy(&Value::Object(serde_json::Map::new())));
    }

    #[test]
    fn test_response_input_items() {
        assert_eq!(response_input_items(&Value::Null), Some(Vec::new()));
        assert_eq!(
            response_input_items(&json!(["a", "b"])),
            Some(vec![json!("a"), json!("b")])
        );
        assert_eq!(response_input_items(&json!("string")), None);
    }

    #[test]
    fn test_is_codex_server_id() {
        assert!(is_codex_server_id("rs_123"));
        assert!(is_codex_server_id("fc_456"));
        assert!(is_codex_server_id("resp_789"));
        assert!(is_codex_server_id("msg_000"));
        assert!(!is_codex_server_id("user_123"));
        assert!(!is_codex_server_id("call_abc"));
    }
}
