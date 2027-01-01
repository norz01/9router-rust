//! Tool-output deduplication: Deduplicate repeated tool results with a stub
//! reference to the first occurrence.
//! Port of `internal/tokensaver/dedup.go` (hashing uses plain SHA-256 — dedup
//! correctness only needs a stable digest within a run).

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

use crate::compress::{build_tool_call_map, is_error_tool_result, is_protected_tool};

/// DedupMinSize is the smallest payload worth replacing with a reference.
pub const DedupMinSize: usize = 500;
/// DedupMaxPayloadBytes caps the payload this pass will hash.
pub const DedupMaxPayloadBytes: usize = 1 << 20;
/// DedupPreviewChars caps the first-line preview the reference carries.
pub const DedupPreviewChars: usize = 60;

const DEDUP_PART_TYPES: &[&str] = &["text", "input_text"];

#[derive(Clone, Default)]
struct DedupOrigin {
    index: usize,
    preview: String,
}

/// DedupToolOutputs replaces every repeat of an identical tool result with a
/// short reference to its first occurrence, in place on the request body.
pub fn dedup_tool_outputs(body: &[u8]) -> (Vec<u8>, bool) {
    let mut raw_map: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (body.to_vec(), false),
    };
    let Some(obj) = raw_map.as_object_mut() else {
        return (body.to_vec(), false);
    };

    let (key, mut items_value) = match obj.get("messages") {
        Some(v) => ("messages".to_string(), v.clone()),
        None => match obj.get("input") {
            Some(v) => ("input".to_string(), v.clone()),
            None => return (body.to_vec(), false),
        },
    };
    let Some(items_arr) = items_value.as_array() else {
        return (body.to_vec(), false);
    };
    if items_arr.is_empty() {
        return (body.to_vec(), false);
    }

    let tool_items: Vec<Value> = items_arr
        .iter()
        .filter(|v| v.is_object())
        .cloned()
        .collect();
    let (tool_map, _cmd_map) = build_tool_call_map(&tool_items);

    let mut first: HashMap<u64, DedupOrigin> = HashMap::new();
    let mut changed = false;

    // Build a mutable array view so dedup_field can rewrite in place.
    let items_arr_mut = match items_value.as_array_mut() {
        Some(a) => a,
        None => return (body.to_vec(), false),
    };

    for i in 0..items_arr_mut.len() {
        let Some(msg) = items_arr_mut.get_mut(i) else {
            continue;
        };
        let obj = match msg.as_object_mut() {
            Some(o) => o,
            None => continue,
        };
        // OpenAI Responses: function_call_output
        if obj.get("type").and_then(|v| v.as_str()) == Some("function_call_output") {
            let name = dedup_tool_name(obj.get("name"), obj.get("call_id"), &tool_map);
            if dedup_field(obj, "output", &name, i, &mut first) {
                changed = true;
            }
            continue;
        }
        // OpenAI Chat Completions: role == "tool"
        if obj.get("role").and_then(|v| v.as_str()) == Some("tool") {
            let name = dedup_tool_name(obj.get("name"), obj.get("tool_call_id"), &tool_map);
            if dedup_field(obj, "content", &name, i, &mut first) {
                changed = true;
            }
            continue;
        }
        // Claude tool_result in content array
        if let Some(content_arr) = obj.get_mut("content").and_then(|v| v.as_array_mut()) {
            for part in content_arr.iter_mut() {
                let block = match part.as_object_mut() {
                    Some(b) => b,
                    None => continue,
                };
                if block.get("type").and_then(|v| v.as_str()) != Some("tool_result") {
                    continue;
                }
                let name = dedup_tool_name(block.get("name"), block.get("tool_use_id"), &tool_map);
                if dedup_field(block, "text", &name, i, &mut first) {
                    changed = true;
                }
                if dedup_field(block, "content", &name, i, &mut first) {
                    changed = true;
                }
            }
        }
    }
    if !changed {
        return (body.to_vec(), false);
    }

    obj.insert(key, Value::Array(items_value.as_array().unwrap().clone()));
    let out = match serde_json::to_vec(&raw_map) {
        Ok(b) => b,
        Err(_) => return (body.to_vec(), false),
    };
    (out, true)
}

fn dedup_field(
    container: &mut serde_json::Map<String, Value>,
    field: &str,
    name: &str,
    idx: usize,
    first: &mut HashMap<u64, DedupOrigin>,
) -> bool {
    if is_protected_tool(name) {
        return false;
    }
    if is_error_tool_result(&Value::Object(container.clone())) {
        return false;
    }
    match container.get(field) {
        Some(Value::String(s)) => {
            if let Some(stub) = dedup_string(s, idx, first) {
                container.insert(field.to_string(), Value::String(stub));
                return true;
            }
            false
        }
        Some(Value::Array(_)) => {
            let mut changed = false;
            if let Some(arr_mut) = container.get_mut(field).and_then(|v| v.as_array_mut()) {
                for part in arr_mut.iter_mut() {
                    let Some(part_map) = part.as_object_mut() else {
                        continue;
                    };
                    let t = part_map.get("type").and_then(|v| v.as_str());
                    if !DEDUP_PART_TYPES.contains(&t.unwrap_or("")) {
                        continue;
                    }
                    let Some(s) = part_map.get("text").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if let Some(stub) = dedup_string(s, idx, first) {
                        part_map.insert("text".to_string(), Value::String(stub));
                        changed = true;
                    }
                }
            }
            changed
        }
        _ => false,
    }
}

fn dedup_string(s: &str, idx: usize, first: &mut HashMap<u64, DedupOrigin>) -> Option<String> {
    if s.len() < DedupMinSize || s.len() > DedupMaxPayloadBytes {
        return None;
    }
    let hex = dedup_hash_hex(s);
    let key = u64::from_le_bytes([
        hex.as_bytes()[0],
        hex.as_bytes()[1],
        hex.as_bytes()[2],
        hex.as_bytes()[3],
        hex.as_bytes()[4],
        hex.as_bytes()[5],
        hex.as_bytes()[6],
        hex.as_bytes()[7],
    ]);
    match first.get(&key).cloned() {
        None => {
            first.insert(
                key,
                DedupOrigin {
                    index: idx,
                    preview: dedup_preview(s),
                },
            );
            None
        }
        Some(origin) => {
            let stub = dedup_stub(s.len(), &hex, idx - origin.index, &origin.preview);
            if stub.len() >= s.len() / 2 {
                return None;
            }
            Some(stub)
        }
    }
}

fn dedup_preview(s: &str) -> String {
    let mut line = s.trim();
    if let Some(i) = line.find('\n') {
        line = line[..i].trim();
    }
    let runes: Vec<char> = line.chars().collect();
    if runes.len() > DedupPreviewChars {
        format!("{}…", runes[..DedupPreviewChars].iter().collect::<String>())
    } else {
        line.to_string()
    }
}

fn dedup_stub(size: usize, hash: &str, messages_back: usize, preview: &str) -> String {
    format!(
        "[duplicate tool output — identical to the result {} message(s) earlier in this conversation; size {} bytes, sha256 {}; first copy began: {:?}]",
        messages_back,
        size,
        &hash[..12.min(hash.len())],
        preview
    )
}

fn dedup_hash_hex(s: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(s.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn dedup_tool_name(
    name: Option<&Value>,
    call_id: Option<&Value>,
    tool_map: &HashMap<String, String>,
) -> String {
    if let Some(n) = name.and_then(|v| v.as_str()) {
        if !n.is_empty() {
            return n.to_string();
        }
    }
    if let Some(cid) = call_id.and_then(|v| v.as_str()) {
        if !cid.is_empty() {
            if let Some(n) = tool_map.get(cid) {
                return n.clone();
            }
        }
    }
    String::new()
}
