//! Custom prefix/suffix system-prompt slots.
//! Port of `internal/tokensaver/prompts_custom.go`.

use serde_json::Value;

use crate::prompts::{
    append_responses_prompt, marshal_body, new_responses_system_item, responses_content_has_prompt,
    responses_item_type, to_message_array,
};

#[derive(PartialEq, Eq, Clone, Copy, Default)]
pub enum Slot {
    #[default]
    Prefix,
    Suffix,
}

/// InjectPrefixSystemPrompt puts text at the very front of the conversation's
/// system prompt.
pub fn inject_prefix_system_prompt(
    body: &[u8],
    text: &str,
    claude_native: bool,
) -> (Vec<u8>, bool) {
    inject_custom_slot(body, text, claude_native, Slot::Prefix)
}

/// InjectSuffixSystemPrompt puts text at the very end of the conversation's
/// system prompt.
pub fn inject_suffix_system_prompt(
    body: &[u8],
    text: &str,
    claude_native: bool,
) -> (Vec<u8>, bool) {
    inject_custom_slot(body, text, claude_native, Slot::Suffix)
}

fn inject_custom_slot(
    _body: &[u8],
    text: &str,
    claude_native: bool,
    slot: Slot,
) -> (Vec<u8>, bool) {
    if text.trim().is_empty() {
        return (_body.to_vec(), false);
    }
    let mut req: Value = match serde_json::from_slice(_body) {
        Ok(v) => v,
        Err(_) => return (_body.to_vec(), false),
    };
    if claude_native || req.get("system").is_some() {
        return inject_claude_slot(&mut req, text, slot);
    }
    if req.get("instructions").is_some() || to_message_array(req.get("input")).is_some() {
        return inject_responses_slot(&mut req, text, slot);
    }
    let arr = match to_message_array(req.get("messages")) {
        Some(a) => a,
        None => return (_body.to_vec(), false),
    };
    inject_chat_slot(_body, &mut req, arr, text, slot)
}

fn join_custom(current: &str, text: &str, slot: Slot) -> Option<String> {
    if current.contains(text) {
        return None;
    }
    Some(match (current.is_empty(), slot) {
        (true, _) => text.to_string(),
        (_, Slot::Prefix) => format!("{}\n\n{}", text, current),
        (_, Slot::Suffix) => format!("{}\n\n{}", current, text),
    })
}

fn inject_claude_slot(req: &mut Value, text: &str, slot: Slot) -> (Vec<u8>, bool) {
    match req.get("system") {
        Some(Value::String(sys)) => {
            let merged = match join_custom(sys, text, slot) {
                Some(m) => m,
                None => return (Vec::new(), false),
            };
            req.as_object_mut()
                .unwrap()
                .insert("system".to_string(), Value::String(merged));
            marshal_body(req)
        }
        Some(Value::Array(blocks)) => {
            if claude_blocks_carry(blocks, text) {
                return (Vec::new(), false);
            }
            let block = serde_json::json!({"type": "text", "text": text});
            let mut sys = blocks.clone();
            match slot {
                Slot::Prefix => sys.insert(0, block),
                Slot::Suffix => sys.push(block),
            }
            req.as_object_mut()
                .unwrap()
                .insert("system".to_string(), Value::Array(sys));
            marshal_body(req)
        }
        _ => {
            req.as_object_mut()
                .unwrap()
                .insert("system".to_string(), Value::String(text.to_string()));
            marshal_body(req)
        }
    }
}

fn claude_blocks_carry(blocks: &[Value], text: &str) -> bool {
    blocks.iter().any(|block| {
        block
            .as_object()
            .and_then(|b| b.get("text").and_then(|v| v.as_str()))
            .map_or(false, |t| t.contains(text))
    })
}

fn inject_chat_slot(
    _body: &[u8],
    req: &mut Value,
    arr: Vec<Value>,
    text: &str,
    slot: Slot,
) -> (Vec<u8>, bool) {
    let mut clone: Vec<Value> = arr.clone();
    let mut target: Option<usize> = None;
    for (i, m) in clone.iter_mut().enumerate() {
        let msg = match m.as_object_mut() {
            Some(o) => o,
            None => continue,
        };
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role != "system" && role != "developer" {
            continue;
        }
        if msg.get("content").map(|v| v.is_string()) != Some(true) {
            continue;
        }
        target = Some(i);
        if slot == Slot::Prefix {
            break;
        }
    }
    match target {
        Some(i) => {
            let msg = clone.get_mut(i).unwrap().as_object_mut().unwrap();
            let content = msg.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let merged = match join_custom(content, text, slot) {
                Some(m) => m,
                None => return (Vec::new(), false),
            };
            msg.insert("content".to_string(), Value::String(merged));
            req.as_object_mut()
                .unwrap()
                .insert("messages".to_string(), Value::Array(clone));
            marshal_body(req)
        }
        None => {
            let new_msg = serde_json::json!({"role": "system", "content": text});
            let mut new_clone = match slot {
                Slot::Prefix => vec![new_msg.clone()],
                Slot::Suffix => Vec::new(),
            };
            new_clone.extend(clone.into_iter());
            if slot == Slot::Suffix {
                new_clone.push(new_msg);
            }
            req.as_object_mut()
                .unwrap()
                .insert("messages".to_string(), Value::Array(new_clone));
            marshal_body(req)
        }
    }
}

fn inject_responses_slot(req: &mut Value, text: &str, slot: Slot) -> (Vec<u8>, bool) {
    if let Some(instr) = req.get("instructions").and_then(|v| v.as_str()) {
        let merged = match join_custom(instr, text, slot) {
            Some(m) => m,
            None => return (Vec::new(), false),
        };
        req.as_object_mut()
            .unwrap()
            .insert("instructions".to_string(), Value::String(merged));
        return marshal_body(req);
    }
    let arr = match to_message_array(req.get("input")) {
        Some(a) => a,
        None => return (Vec::new(), false),
    };
    let mut clone: Vec<Value> = arr.clone();
    let mut target: Option<usize> = None;
    for (i, item) in clone.iter_mut().enumerate() {
        let item_map = match item.as_object() {
            Some(m) => m,
            None => continue,
        };
        if responses_item_type(item) != "message" {
            continue;
        }
        let role = item_map.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role != "system" && role != "developer" {
            continue;
        }
        target = Some(i);
        if slot == Slot::Prefix {
            break;
        }
    }
    match target {
        Some(i) => {
            let item = clone.get_mut(i).unwrap();
            if responses_content_has_prompt(item.get("content"), text) {
                return (Vec::new(), false);
            }
            let new_item = match slot {
                Slot::Prefix => prepend_responses_prompt(item.get("content"), text),
                Slot::Suffix => append_responses_prompt(item, text)["content"].clone(),
            };
            item.as_object_mut()
                .unwrap()
                .insert("content".to_string(), new_item);
            req.as_object_mut()
                .unwrap()
                .insert("input".to_string(), Value::Array(clone));
            marshal_body(req)
        }
        None => {
            let new_item = match slot {
                Slot::Prefix => {
                    let mut nc = vec![new_responses_system_item(text)];
                    nc.extend(clone.into_iter());
                    nc
                }
                Slot::Suffix => {
                    let mut nc = clone;
                    nc.push(new_responses_system_item(text));
                    nc
                }
            };
            req.as_object_mut()
                .unwrap()
                .insert("input".to_string(), Value::Array(new_item));
            marshal_body(req)
        }
    }
}

fn prepend_responses_prompt(content: Option<&Value>, prompt: &str) -> Value {
    let block = serde_json::json!({"type": "input_text", "text": prompt});
    match content {
        Some(Value::String(c)) => Value::Array(vec![
            block,
            serde_json::json!({"type": "input_text", "text": c}),
        ]),
        Some(Value::Array(_)) => Value::Array(std::iter::once(block).collect()),
        _ => Value::Array(vec![block]),
    }
}
