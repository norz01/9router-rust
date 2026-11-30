//! The Rust port of `internal/proxy/executor/claude_images.go`.
//! Converts OpenAI `image_url` content parts into Claude Messages `image` blocks.

/// claude_image_block converts one OpenAI `image_url` content part into the
/// block the Claude Messages API defines for an image.
///
/// Input shapes:
///   - `{"type":"image_url","image_url":{"url":"data:image/png;base64,..."}}`
///     -> `{"type":"image","source":{"type":"base64","media_type":"image/png","data":"..."}}`
///   - `{"type":"image_url","image_url":{"url":"https://..."}}`
///     -> `{"type":"image","source":{"type":"url","url":"https://..."}}`
///
/// `image_url` may be the object form or a bare string (some clients send it).
/// Returns `None` when the URL is neither a base64 data URI nor http(s), which
/// Claude has no way to represent. Mirrors upstream
/// open-sse/translator/request/openai-to-claude.js (IMAGE_URL branch).
pub fn claude_image_block(
    part: &serde_json::Map<String, serde_json::Value>,
) -> Option<serde_json::Value> {
    let url = match part.get("image_url") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Object(m)) => m
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    };
    let url = url.trim();

    if let Some(rest) = url.strip_prefix("data:") {
        // The media type runs up to the FIRST ';' and what follows must be exactly
        // "base64", as in upstream's /^data:([^;]+);base64,([\s\S]+)$/. A
        // parameter such as ";charset=utf-8" would otherwise end up inside
        // media_type, which Anthropic rejects.
        let (meta, rest) = match rest.find(',') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => return None,
        };
        let (media_type, _params) = match meta.split_once(';') {
            Some((m, p)) => (m, p),
            None => (meta, ""),
        };
        if _params != "base64" || media_type.is_empty() || rest.is_empty() {
            return None;
        }
        return Some(serde_json::json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": media_type,
                "data": rest,
            }
        }));
    }
    if url.starts_with("https://") || url.starts_with("http://") {
        return Some(serde_json::json!({
            "type": "image",
            "source": {
                "type": "url",
                "url": url,
            }
        }));
    }
    None
}

/// convert_claude_image_parts rewrites every OpenAI `image_url` part of a content
/// array into a Claude `image` block, and returns the content unchanged when it
/// is not an array or holds none. It never mutates its input.
///
/// Anthropic rejects the OpenAI shape with
/// "messages.<n>.content.<i>: Input tag 'image_url' found using 'type' does not
/// match any of the expected tags", and because the message stays in the
/// client's history, every later request of the conversation failed too. A part
/// Claude cannot represent (see claude_image_block) is dropped rather than
/// forwarded: forwarding it would only reproduce that 400 for the whole session.
/// Used for user turns, replayed assistant turns, and tool_result content, which
/// all accept image blocks.
pub fn convert_claude_image_parts(content: &serde_json::Value) -> serde_json::Value {
    let parts = match content.as_array() {
        Some(p) => p,
        None => return content.clone(),
    };

    // Fast path: return unchanged when no image_url parts exist.
    let has_image_url = parts.iter().any(|p| {
        p.as_object()
            .is_some_and(|m| m.get("type").and_then(|v| v.as_str()) == Some("image_url"))
    });
    if !has_image_url {
        return content.clone();
    }

    let mut out: Vec<serde_json::Value> = Vec::with_capacity(parts.len());
    for p in parts {
        let m = match p.as_object() {
            Some(m) => m,
            None => {
                out.push(p.clone());
                continue;
            }
        };
        if m.get("type").and_then(|v| v.as_str()) != Some("image_url") {
            out.push(p.clone());
            continue;
        }
        if let Some(block) = claude_image_block(m) {
            out.push(block);
        }
        // Parts Claude cannot represent are dropped.
    }
    serde_json::Value::Array(out)
}

/// image_emptied_marker tags an intermediate message whose content array held
/// only image parts that Claude cannot represent, so convert_claude_image_parts
/// left it with nothing. It never reaches the wire: drop_image_emptied_messages
/// removes the message, or the marker, before the body is built.
pub const IMAGE_EMPTIED_MARKER: &str = "\x00imageEmptied";

/// emptied_by_image_drop reports whether converting `before` into `after`
/// removed every part: a non-empty array of image parts that all turned out to
/// be unrepresentable. A message the client itself sent with an empty array is
/// not ours to repair and is not reported.
pub fn emptied_by_image_drop(before: &serde_json::Value, after: &serde_json::Value) -> bool {
    let _in_arr = match before.as_array() {
        Some(a) if !a.is_empty() => a,
        _ => return false,
    };
    let out_arr = match after.as_array() {
        Some(a) => a,
        None => return false,
    };
    out_arr.is_empty()
}

/// drop_image_emptied_messages removes the messages convert_claude_image_parts
/// emptied. Anthropic rejects `content: []` ("messages.<n>: content must not be
/// empty"), and the bad turn stays in the client's history, so every later
/// request of the conversation fails the same way. Only messages emptied by this
/// conversion are touched.
///
/// A conversation this would empty completely keeps its turns (without the
/// marker): an empty `messages` array is its own rejection, and the caller that
/// sent only unrepresentable images should get the provider's reason rather than
/// a silently rewritten request.
pub fn drop_image_emptied_messages(
    messages: &[serde_json::Map<String, serde_json::Value>],
) -> Vec<serde_json::Map<String, serde_json::Value>> {
    let mut kept: Vec<serde_json::Map<String, serde_json::Value>> =
        Vec::with_capacity(messages.len());
    for m in messages {
        if m.get(IMAGE_EMPTIED_MARKER).is_some() {
            continue;
        }
        kept.push(m.clone());
    }
    if kept.is_empty() {
        let mut result: Vec<serde_json::Map<String, serde_json::Value>> = messages.to_vec();
        for m in &mut result {
            m.remove(IMAGE_EMPTIED_MARKER);
        }
        return result;
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, Value, json};

    fn obj(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn test_claude_image_block_data_uri() {
        let part = obj(&[
            ("type", json!("image_url")),
            ("image_url", json!({"url": "data:image/png;base64,abc123"})),
        ]);
        let block = claude_image_block(&part).unwrap();
        assert_eq!(block["type"], "image");
        assert_eq!(block["source"]["type"], "base64");
        assert_eq!(block["source"]["media_type"], "image/png");
        assert_eq!(block["source"]["data"], "abc123");
    }

    #[test]
    fn test_claude_image_block_http_url() {
        let part = obj(&[
            ("type", json!("image_url")),
            ("image_url", json!({"url": "https://example.com/img.png"})),
        ]);
        let block = claude_image_block(&part).unwrap();
        assert_eq!(block["type"], "image");
        assert_eq!(block["source"]["type"], "url");
        assert_eq!(block["source"]["url"], "https://example.com/img.png");
    }

    #[test]
    fn test_claude_image_block_bare_string() {
        let part = obj(&[
            ("type", json!("image_url")),
            ("image_url", json!("data:image/jpeg;base64,xyz")),
        ]);
        let block = claude_image_block(&part).unwrap();
        assert_eq!(block["source"]["media_type"], "image/jpeg");
        assert_eq!(block["source"]["data"], "xyz");
    }

    #[test]
    fn test_claude_image_block_invalid() {
        // Not base64 (missing base64 param)
        let part = obj(&[
            ("type", json!("image_url")),
            (
                "image_url",
                json!({"url": "data:image/png;charset=utf-8,abc"}),
            ),
        ]);
        assert!(claude_image_block(&part).is_none());

        // Not a data URI or http(s)
        let part = obj(&[
            ("type", json!("image_url")),
            ("image_url", json!({"url": "ftp://example.com/img.png"})),
        ]);
        assert!(claude_image_block(&part).is_none());

        // Empty data
        let part = obj(&[
            ("type", json!("image_url")),
            ("image_url", json!({"url": "data:image/png;base64,"})),
        ]);
        assert!(claude_image_block(&part).is_none());
    }

    #[test]
    fn test_convert_claude_image_parts_no_images() {
        let content = json!([{"type": "text", "text": "hello"}]);
        let result = convert_claude_image_parts(&content);
        assert_eq!(result, content);
    }

    #[test]
    fn test_convert_claude_image_parts_with_images() {
        let content = json!([
            {"type": "text", "text": "look at this"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,abc"}},
        ]);
        let result = convert_claude_image_parts(&content);
        let arr = result.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["type"], "text");
        assert_eq!(arr[1]["type"], "image");
        assert_eq!(arr[1]["source"]["data"], "abc");
    }

    #[test]
    fn test_convert_claude_image_parts_non_array() {
        let content = json!("just a string");
        let result = convert_claude_image_parts(&content);
        assert_eq!(result, content);
    }

    #[test]
    fn test_convert_claude_image_parts_unrepresentable_dropped() {
        // ftp:// URL cannot be represented by Claude — should be dropped.
        let content = json!([
            {"type": "image_url", "image_url": {"url": "ftp://example.com/img.png"}},
            {"type": "text", "text": "hello"},
        ]);
        let result = convert_claude_image_parts(&content);
        let arr = result.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["type"], "text");
    }

    #[test]
    fn test_emptied_by_image_drop_true() {
        let before = json!([{"type": "image_url", "image_url": {"url": "ftp://x.png"}}]);
        let after = json!([]);
        assert!(emptied_by_image_drop(&before, &after));
    }

    #[test]
    fn test_emptied_by_image_drop_false_nonempty_before() {
        let before = json!([]);
        let after = json!([]);
        assert!(!emptied_by_image_drop(&before, &after));
    }

    #[test]
    fn test_emptied_by_image_drop_false_after_has_parts() {
        let before = json!([{"type": "image_url", "image_url": {"url": "ftp://x.png"}}]);
        let after = json!([{"type": "text", "text": "hi"}]);
        assert!(!emptied_by_image_drop(&before, &after));
    }

    #[test]
    fn test_drop_image_emptied_messages_keeps_nonempty() {
        let mut m1 = Map::new();
        m1.insert("role".to_string(), json!("user"));
        m1.insert(IMAGE_EMPTIED_MARKER.to_string(), json!(true));

        let mut m2 = Map::new();
        m2.insert("role".to_string(), json!("user"));
        m2.insert("content".to_string(), json!("text"));

        let result = drop_image_emptied_messages(&[m1, m2]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].get("role"), Some(&json!("user")));
        assert!(result[0].get(IMAGE_EMPTIED_MARKER).is_none());
    }

    #[test]
    fn test_drop_image_emptied_messages_all_emptied_keeps_turns() {
        let mut m1 = Map::new();
        m1.insert("role".to_string(), json!("user"));
        m1.insert(IMAGE_EMPTIED_MARKER.to_string(), json!(true));

        let mut m2 = Map::new();
        m2.insert("role".to_string(), json!("user"));
        m2.insert(IMAGE_EMPTIED_MARKER.to_string(), json!(true));

        let result = drop_image_emptied_messages(&[m1, m2]);
        assert_eq!(result.len(), 2);
        assert!(result[0].get(IMAGE_EMPTIED_MARKER).is_none());
        assert!(result[1].get(IMAGE_EMPTIED_MARKER).is_none());
    }
}
