//! Custom prompt example-turn prepending.
//! Port of `internal/tokensaver/prompts_presets.go`.

use serde_json::Value;

use crate::prompts::{marshal_body, to_message_array};

/// PromptPair is one example user/assistant turn a custom-prompt preset
/// prepends to the conversation.
#[derive(Clone, Debug)]
pub struct PromptPair {
    pub user: String,
    pub assistant: String,
}

pub fn inject_prompt_pairs(
    body: &[u8],
    pairs: &[PromptPair],
    claude_native: bool,
) -> (Vec<u8>, bool) {
    if pairs.is_empty() {
        return (body.to_vec(), false);
    }
    let mut req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (body.to_vec(), false),
    };
    if req.get("previous_response_id").is_some() || req.get("conversation").is_some() {
        return (body.to_vec(), false);
    }
    if claude_native || req.get("system").is_some() {
        return prepend_pair_turns(body, &mut req, "messages", pairs, chat_pair_turn);
    }
    if to_message_array(req.get("input")).is_some() {
        return prepend_pair_turns(body, &mut req, "input", pairs, responses_pair_turn);
    }
    if to_message_array(req.get("messages")).is_some() {
        return prepend_pair_turns(body, &mut req, "messages", pairs, chat_pair_turn);
    }
    (body.to_vec(), false)
}

type PairTurn = fn(&str, &str) -> Value;

fn chat_pair_turn(role: &str, text: &str) -> Value {
    serde_json::json!({"role": role, "content": text})
}

fn responses_pair_turn(role: &str, text: &str) -> Value {
    let block = if role == "assistant" {
        "output_text"
    } else {
        "input_text"
    };
    serde_json::json!({
        "type": "message",
        "role": role,
        "content": [{"type": block, "text": text}]
    })
}

fn prepend_pair_turns(
    body: &[u8],
    req: &mut Value,
    key: &str,
    pairs: &[PromptPair],
    turn: PairTurn,
) -> (Vec<u8>, bool) {
    let arr = match to_message_array(req.get(key)) {
        Some(a) => a,
        None => return (body.to_vec(), false),
    };
    let mut start = 0;
    while start < arr.len() {
        let m = match arr.get(start).and_then(|v| v.as_object()) {
            Some(o) => o,
            None => break,
        };
        if !is_system_role(m.get("role")) {
            break;
        }
        start += 1;
    }
    if start >= arr.len() || turn_is_tool_result(arr.get(start)) {
        return (body.to_vec(), false);
    }
    let mut prefix: Vec<Value> = Vec::with_capacity(pairs.len() * 2);
    for p in pairs {
        prefix.push(turn("user", &p.user));
        prefix.push(turn("assistant", &p.assistant));
    }
    if pairs_already_present(&arr[start..], &prefix) {
        return (body.to_vec(), false);
    }
    let mut out: Vec<Value> = Vec::with_capacity(arr.len() + prefix.len());
    out.extend_from_slice(&arr[..start]);
    out.extend_from_slice(&prefix);
    out.extend_from_slice(&arr[start..]);
    req.as_object_mut()
        .unwrap()
        .insert(key.to_string(), Value::Array(out));
    match serde_json::to_vec(req) {
        Ok(next) => (next, true),
        Err(_) => (body.to_vec(), false),
    }
}

fn pairs_already_present(arr: &[Value], prefix: &[Value]) -> bool {
    if arr.len() < prefix.len() {
        return false;
    }
    for (i, want) in prefix.iter().enumerate() {
        let em = match arr.get(i).and_then(|v| v.as_object()) {
            Some(o) => o,
            None => return false,
        };
        let wm = match want.as_object() {
            Some(o) => o,
            None => return false,
        };
        let role = em.get("role").and_then(|v| v.as_str()).unwrap_or("");
        let want_role = wm.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role != want_role || pair_turn_text(em) != pair_turn_text(wm) {
            return false;
        }
    }
    true
}

fn pair_turn_text(m: &serde_json::Map<String, Value>) -> String {
    if let Some(s) = m.get("content").and_then(|v| v.as_str()) {
        return s.to_string();
    }
    let blocks = match m.get("content").and_then(|v| v.as_array()) {
        Some(b) => b,
        None => return String::new(),
    };
    if blocks.len() == 1 {
        if let Some(bm) = blocks.first().and_then(|v| v.as_object()) {
            if let Some(s) = bm.get("text").and_then(|v| v.as_str()) {
                return s.to_string();
            }
        }
    }
    String::new()
}

fn turn_is_tool_result(turn: Option<&Value>) -> bool {
    let Some(m) = turn.and_then(|v| v.as_object()) else {
        return false;
    };
    if m.get("role").and_then(|v| v.as_str()) == Some("tool") {
        return true;
    }
    if let Some(typ) = m.get("type").and_then(|v| v.as_str()) {
        if typ == "function_call_output" || typ == "custom_tool_call_output" {
            return true;
        }
    }
    let blocks = match m.get("content").and_then(|v| v.as_array()) {
        Some(b) => b,
        None => return false,
    };
    if blocks.is_empty() {
        return false;
    }
    let Some(bm) = blocks.first().and_then(|v| v.as_object()) else {
        return false;
    };
    bm.get("type").and_then(|v| v.as_str()) == Some("tool_result")
}

fn is_system_role(role: Option<&Value>) -> bool {
    let r = role.and_then(|v| v.as_str()).unwrap_or("");
    r == "system" || r == "developer"
}

// These helpers are re-exported from prompts.rs for use here.
#[allow(dead_code)]
fn _marshal_body(req: &Value) -> (Vec<u8>, bool) {
    marshal_body(req)
}
