//! The Rust port of `internal/proxy/executor/cursor_composer_thinking.go`.
//! Cursor Composer thinking decoder for SSE streams.
//!
//! Cursor Composer wraps visible answer text in thinking blocks delimited by
//! `</think>`. The closing tag can be split across SSE chunks, so the decoder
//! is stateful: it carries a partial-tag tail between chunks and only emits
//! text that appears after the last closing tag.

use serde_json::Value;

/// isComposerModel reports whether a model identifier represents a Cursor
/// Composer model.
pub fn is_composer_model(model: &str) -> bool {
    let id = model.split('/').next_back().unwrap_or("").to_lowercase();
    id.starts_with("composer")
}

/// The Cursor Composer thinking closing tag.
const COMPOSER_THINK_CLOSE: &str = "</think>";

/// thinkClosePrefixTail returns the longest suffix of `s` that is a proper
/// prefix of the closing tag (length 0..7). A `</think>` tag can be split
/// across two SSE chunks (e.g. `</th` + `ink>`), so the tail of a chunk that
/// looks like the start of a closing tag must be carried to the next chunk
/// instead of being dropped. Only the tail needs retaining: anything earlier
/// cannot combine with future bytes to form the tag, so memory stays bounded.
fn think_close_prefix_tail(s: &str) -> String {
    let tag = COMPOSER_THINK_CLOSE;
    for n in (1..tag.len()).rev() {
        if s.ends_with(&tag[..n]) {
            return s[s.len() - n..].to_string();
        }
    }
    String::new()
}

/// visibleComposerContentFromThinking extracts visible response content
/// appearing after the last `</think>` closing tag in a single thinking block.
pub fn visible_composer_content_from_thinking(thinking: &str) -> String {
    if thinking.is_empty() {
        return String::new();
    }
    let idx = thinking.rfind(COMPOSER_THINK_CLOSE);
    let Some(idx) = idx else {
        return String::new();
    };
    thinking[idx + COMPOSER_THINK_CLOSE.len()..]
        .trim_start_matches([' ', '\t', '\r', '\n'])
        .to_string()
}

/// composerThinkingDecoder decodes Cursor Composer visible output across SSE
/// chunks. It is stateful: visible text often continues in subsequent chunks'
/// thinking delta after `</think>`, and the closing tag itself may be split
/// across chunk boundaries.
pub struct ComposerThinkingDecoder {
    pending: String, // carried tail: either a partial </think> tag (<=7 chars)
    // or, once visible, trailing partial-tag bytes
    seen_tag: bool, // whether a </think> closing tag has been observed
}

impl ComposerThinkingDecoder {
    /// Creates a new decoder with no state.
    pub fn new() -> Self {
        ComposerThinkingDecoder {
            pending: String::new(),
            seen_tag: false,
        }
    }

    /// extract_visible returns the visible text newly revealed in this thinking
    /// chunk, updating the decoder state. Everything after the last `</think>`
    /// closing tag in the concatenated (carried + current) stream is visible.
    pub fn extract_visible(&mut self, thinking: &str) -> String {
        let mut s = self.pending.clone();
        s.push_str(thinking);
        self.pending = String::new();
        let tag = COMPOSER_THINK_CLOSE;
        let idx = s.rfind(tag);
        match idx {
            None => {
                if self.seen_tag {
                    // already visible: everything is visible, but a trailing
                    // partial closing tag must be carried to the next chunk,
                    // not emitted.
                    let tail = think_close_prefix_tail(&s);
                    self.pending = tail.clone();
                    return s[..s.len() - tail.len()].to_string();
                }
                // still in private reasoning: carry only a possible partial
                // tag tail.
                let tail = think_close_prefix_tail(&s);
                self.pending = tail;
                String::new()
            }
            Some(idx) => {
                self.seen_tag = true;
                let after = &s[idx + tag.len()..];
                let tail = think_close_prefix_tail(after);
                self.pending = tail.clone();
                after[..after.len() - tail.len()].to_string()
            }
        }
    }

    /// Process rewrites one SSE data payload for a Cursor Composer stream,
    /// emitting visible answer text (appearing after the last `</think>`) into
    /// delta.content. Existing delta.content is preserved and the visible text
    /// is concatenated to it instead of being dropped. Safe to call repeatedly
    /// across chunks of one stream; state carries between calls.
    pub fn process(&mut self, payload: &[u8]) -> Vec<u8> {
        let mut chunk: Value = match serde_json::from_slice(payload) {
            Ok(v) => v,
            Err(_) => return payload.to_vec(),
        };
        let model = chunk.get("model").and_then(|v| v.as_str()).unwrap_or("");
        if !is_composer_model(model) {
            return payload.to_vec();
        }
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
            let raw_thinking = delta
                .get("thinking")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let raw_thinking = if raw_thinking.is_empty() {
                delta
                    .get("reasoning_content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            } else {
                raw_thinking
            };
            if raw_thinking.is_empty() && !self.seen_tag && self.pending.is_empty() {
                continue;
            }
            let visible = self.extract_visible(&raw_thinking);
            if visible.is_empty() {
                continue;
            }
            let existing_content = delta.get("content").and_then(|v| v.as_str()).unwrap_or("");
            delta.insert(
                "content".to_string(),
                Value::String(format!("{}{}", existing_content, visible)),
            );
            changed = true;
        }
        if !changed {
            return payload.to_vec();
        }
        serde_json::to_vec(&chunk).unwrap_or_else(|_| payload.to_vec())
    }
}

impl Default for ComposerThinkingDecoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_composer_model() {
        assert!(is_composer_model("composer-sonnet"));
        assert!(is_composer_model("opencode/composer-sonnet"));
        assert!(is_composer_model("Composer-Sonnet"));
        assert!(!is_composer_model("gpt-4"));
        assert!(!is_composer_model("claude-3"));
    }

    #[test]
    fn test_think_close_prefix_tail() {
        assert_eq!(think_close_prefix_tail("hello</th"), "</th");
        assert_eq!(think_close_prefix_tail("hello</think"), "</think");
        assert_eq!(think_close_prefix_tail("hello</thin"), "</thin");
        assert_eq!(think_close_prefix_tail("hello world"), "");
        assert_eq!(think_close_prefix_tail("xyz</th"), "</th");
    }

    #[test]
    fn test_visible_composer_content_from_thinking() {
        assert_eq!(visible_composer_content_from_thinking(""), "");
        assert_eq!(
            visible_composer_content_from_thinking("reasoning here\n</think>\nvisible answer"),
            "visible answer"
        );
        assert_eq!(
            visible_composer_content_from_thinking("reasoning here\n</think>\n  visible answer"),
            "visible answer"
        );
        assert_eq!(
            visible_composer_content_from_thinking("no closing tag here"),
            ""
        );
    }

    #[test]
    fn test_composer_thinking_decoder_extract_visible() {
        let mut d = ComposerThinkingDecoder::new();
        // No tag seen yet, no visible content
        assert_eq!(d.extract_visible("private thinking"), "");
        assert!(!d.seen_tag);
    }

    #[test]
    fn test_composer_thinking_decoder_process_non_composer() {
        let mut d = ComposerThinkingDecoder::new();
        let payload = r#"{"model":"gpt-4","choices":[{"delta":{"content":"hello"}}]}"#;
        let result = d.process(payload.as_bytes());
        assert_eq!(result, payload.as_bytes());
    }

    #[test]
    fn test_composer_thinking_decoder_process_composer_no_thinking() {
        let mut d = ComposerThinkingDecoder::new();
        let payload = r#"{"model":"composer-sonnet","choices":[{"delta":{"content":"hello"}}]}"#;
        let result = d.process(payload.as_bytes());
        assert_eq!(result, payload.as_bytes());
    }
}
