//! Read-numbered (line-numbered file dump) truncation.
//! Port of `internal/tokensaver/read_numbered.go`.

use crate::compress::MinCompressSize;
use crate::config::SmartTruncMin;

/// ReadNumberedMinLines is upstream's SMART_TRUNCATE_MIN_LINES. A dump with
/// fewer lines than this is left alone.
pub const ReadNumberedMinLines: usize = SmartTruncMin;

/// ReadNumberedMinHitRatio is upstream's READ_NUMBERED_MIN_HIT_RATIO.
pub const ReadNumberedMinHitRatio: f64 = 0.7;

/// ReadNumberedSampleLines is the number of leading lines the hit ratio is
/// computed over.
pub const ReadNumberedSampleLines: usize = 100;

/// ReadNumberedMinNonEmptyLines is the smallest sample that can carry a
/// meaningful ratio.
pub const ReadNumberedMinNonEmptyLines: usize = 5;

crate::lazy_re! {
    re_read_numbered_line: &str = r"^\s*\d+\|",
}

pub fn is_line_numbered_dump(s: &str) -> bool {
    let lines: Vec<&str> = s.split('\n').collect();
    if lines.len() < ReadNumberedMinLines {
        return false;
    }
    is_line_numbered_sample(&lines)
}

pub fn is_line_numbered_sample(lines: &[&str]) -> bool {
    let sample: &[&str] = if lines.len() > ReadNumberedSampleLines {
        &lines[..ReadNumberedSampleLines]
    } else {
        lines
    };
    let mut non_empty = 0usize;
    let mut hits = 0usize;
    for line in sample {
        if line.is_empty() {
            continue;
        }
        non_empty += 1;
        if re_read_numbered_line().is_match(line) {
            hits += 1;
        }
    }
    if non_empty < ReadNumberedMinNonEmptyLines {
        return false;
    }
    (hits as f64) / (non_empty as f64) >= ReadNumberedMinHitRatio
}

pub fn compress_read_numbered(s: &str) -> String {
    use crate::config::SmartTruncHead;
    use crate::config::SmartTruncTail;
    let lines: Vec<&str> = s.split('\n').collect();
    if lines.len() < ReadNumberedMinLines {
        return s.to_string();
    }
    let head = &lines[..SmartTruncHead];
    let tail = &lines[lines.len() - SmartTruncTail..];
    let cut = lines.len() - head.len() - tail.len();

    let mut result: Vec<String> = Vec::with_capacity(head.len() + tail.len() + 1);
    for h in head {
        result.push(h.to_string());
    }
    result.push(format!("... +{} lines truncated (file continues)", cut));
    for t in tail {
        result.push(t.to_string());
    }
    result.join("\n")
}

pub fn compress_protected_text(text: &str) -> (String, bool) {
    if text.len() <= MinCompressSize {
        return (text.to_string(), false);
    }
    if !is_line_numbered_dump(text) {
        return (text.to_string(), false);
    }
    let out = compress_read_numbered(text);
    if out == text {
        return (text.to_string(), false);
    }
    (out, true)
}

pub fn compress_protected_parts(parts: &mut [serde_json::Value], accepted_types: &[&str]) -> bool {
    let mut changed = false;
    for part in parts.iter_mut() {
        let Some(part_map) = part.as_object_mut() else {
            continue;
        };
        let part_type = part_map.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if !accepted_types.contains(&part_type) {
            continue;
        }
        let Some(text) = part_map.get("text").and_then(|v| v.as_str()) else {
            continue;
        };
        let (new_text, did_change) = compress_protected_text(text);
        if !did_change {
            continue;
        }
        part_map.insert("text".to_string(), serde_json::Value::String(new_text));
        changed = true;
    }
    changed
}

pub fn compress_protected_block(block: &mut serde_json::Value) -> bool {
    let mut changed = false;
    if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
        if let (new_text, true) = compress_protected_text(text) {
            block
                .as_object_mut()
                .unwrap()
                .insert("text".to_string(), serde_json::Value::String(new_text));
            changed = true;
        }
    }
    if let Some(content) = block.get("content").and_then(|v| v.as_str()) {
        if let (new_content, true) = compress_protected_text(content) {
            block.as_object_mut().unwrap().insert(
                "content".to_string(),
                serde_json::Value::String(new_content),
            );
            changed = true;
        }
    } else if let Some(inner_arr) = block.get_mut("content").and_then(|v| v.as_array_mut()) {
        if compress_protected_parts(inner_arr, &["text"]) {
            changed = true;
        }
    }
    changed
}
