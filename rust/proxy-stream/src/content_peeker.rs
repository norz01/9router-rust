//! The Rust port of `internal/proxy/stream_peeker.go`.
//! StreamContentPeeker buffers initial SSE frames until content is observed.

use std::sync::Mutex;

/// ErrStreamingZeroContent indicates that an upstream SSE stream completed without producing usable content.
pub const ERR_STREAMING_ZERO_CONTENT: &str = "streaming upstream finished without content";

/// ErrStreamingInbandError is returned by Finish when the stream carried a
/// provider-injected error event.
pub const ERR_STREAMING_INBAND_ERROR: &str = "streaming upstream carried an in-band error";

/// HasSSEContent reports whether an SSE chunk carries client-visible assistant content
/// (visible text, reasoning/thinking, or tool calls).
/// Delta role, empty reasoning/thinking, and empty finish frames do not count as content.
pub fn has_sse_content(chunk: &[u8]) -> bool {
    if chunk.is_empty() {
        return false;
    }
    let s = String::from_utf8_lossy(chunk);
    let mut remaining = s.as_ref();
    loop {
        let (line, rest) = remaining.split_once('\n').unwrap_or((remaining, ""));
        if has_sse_content_line(line) {
            return true;
        }
        if rest.is_empty() {
            return false;
        }
        remaining = rest;
    }
}

fn has_sse_content_line(s: &str) -> bool {
    // OpenAI chat completions
    if s.contains("\"content\":\"") {
        if !s.contains("\"content\":\"\"") && !s.contains("\"content\":null") {
            return true;
        }
    }
    if s.contains("\"reasoning_content\":\"")
        && !s.contains("\"reasoning_content\":\"\"")
        && !s.contains("\"reasoning_content\":null")
    {
        return true;
    }
    if s.contains("\"reasoning\":\"")
        && !s.contains("\"reasoning\":\"\"")
        && !s.contains("\"reasoning\":null")
    {
        return true;
    }
    if s.contains("\"tool_calls\":[") && !s.contains("\"tool_calls\":[]") {
        return true;
    }
    // Anthropic Messages
    if s.contains("\"type\":\"content_block_delta\"") && s.contains("\"text\":\"") {
        if !s.contains("\"text\":\"\"") {
            return true;
        }
    }
    if s.contains("\"type\":\"content_block_delta\"") && s.contains("\"thinking\":\"") {
        if !s.contains("\"thinking\":\"\"") && !s.contains("\"thinking\":null") {
            return true;
        }
    }
    if s.contains("\"type\":\"content_block_delta\"") && s.contains("\"signature_delta\"") {
        return true;
    }
    if s.contains("\"type\":\"content_block_start\"") {
        if s.contains("\"type\":\"tool_use\"")
            || s.contains("\"type\":\"thinking\"")
            || s.contains("\"type\":\"redacted_thinking\"")
        {
            return true;
        }
    }
    if s.contains("\"redacted_thinking\"") {
        return true;
    }
    // Responses API
    if s.contains("\"response.output_text.delta\"") || s.contains("\"response.output_item.added\"")
    {
        return true;
    }
    if s.contains("\"response.reasoning_text.delta\"")
        || s.contains("\"response.reasoning_summary_text.delta\"")
        || s.contains("\"response.reasoning_summary_text.done\"")
    {
        if !s.contains("\"delta\":\"\"") && !s.contains("\"text\":\"\"") {
            return true;
        }
    }
    false
}

/// StreamContentPeeker buffers initial SSE frames until content is observed.
/// All mutable state is guarded by a Mutex for thread safety.
pub struct StreamContentPeeker<W: std::io::Write> {
    mu: Mutex<StreamContentPeekerState<W>>,
}

struct StreamContentPeekerState<W: std::io::Write> {
    committed: bool,
    saw_content: bool,
    saw_inband_error: bool,
    inband_msg: String,
    buf: Vec<u8>,
    w: W,
    status_code: u16,
}

impl<W: std::io::Write> StreamContentPeeker<W> {
    pub fn new(w: W) -> Self {
        Self {
            mu: Mutex::new(StreamContentPeekerState {
                committed: false,
                saw_content: false,
                saw_inband_error: false,
                inband_msg: String::new(),
                buf: Vec::new(),
                w,
                status_code: 200,
            }),
        }
    }

    pub fn write(&self, b: &[u8]) -> std::io::Result<usize> {
        let mut state = self.mu.lock().unwrap();

        if state.committed {
            return state.w.write(b);
        }

        // Check for in-band error frames
        for line in b.split(|x| *x == b'\n') {
            if let Some((_, msg)) = detect_inband_sse_error(line) {
                state.saw_content = true;
                state.saw_inband_error = true;
                state.inband_msg = msg;
                state.committed = true;
                let buf_clone = state.buf.clone();
                state.buf.clear();
                let _ = state.w.write_all(&buf_clone);
                return state.w.write(b);
            }
        }

        if has_sse_content(b) {
            state.saw_content = true;
            state.committed = true;
            let buf_clone = state.buf.clone();
            state.buf.clear();
            let _ = state.w.write_all(&buf_clone);
            return state.w.write(b);
        }

        state.buf.extend_from_slice(b);
        Ok(b.len())
    }

    pub fn finish(&self) -> Result<(), String> {
        let state = self.mu.lock().unwrap();

        if state.saw_inband_error {
            return Err(format!(
                "{ERR_STREAMING_INBAND_ERROR}: {}",
                state.inband_msg
            ));
        }
        if !state.saw_content {
            return Err(ERR_STREAMING_ZERO_CONTENT.to_string());
        }
        Ok(())
    }

    pub fn saw_content(&self) -> bool {
        self.mu.lock().unwrap().saw_content
    }

    pub fn saw_inband_error(&self) -> bool {
        self.mu.lock().unwrap().saw_inband_error
    }
}

/// detect_inband_sse_error inspects one raw SSE line for a provider-injected
/// error event.
fn detect_inband_sse_error(line: &[u8]) -> Option<(i32, String)> {
    let trimmed = trim_ws(line);
    if trimmed.is_empty() || trimmed.starts_with(b":") || trimmed.starts_with(b"event:") {
        return None;
    }
    let payload = trimmed.strip_prefix(b"data:").unwrap_or(trimmed);
    let payload = trim_ws(payload);
    if payload == b"[DONE]" || payload.is_empty() || !payload.starts_with(b"{") {
        return None;
    }
    if !contains_error_payload(payload) {
        return None;
    }
    if let Ok(obj) = serde_json::from_slice::<serde_json::Value>(payload) {
        if let Some(err) = obj.get("error") {
            if !err.is_null() {
                let code = err.get("code").and_then(|v| v.as_i64()).unwrap_or(502) as i32;
                let message = err
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                return Some((code, message));
            }
        }
    }
    Some((502, "provider error".to_string()))
}

fn trim_ws(s: &[u8]) -> &[u8] {
    let start = s
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(s.len());
    let end = s
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map(|i| i + 1)
        .unwrap_or(start);
    &s[start..end]
}

fn contains_error_payload(payload: &[u8]) -> bool {
    payload.windows(7).any(|w| w == b"\"error\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_has_sse_content() {
        assert!(!has_sse_content(b""));
        assert!(!has_sse_content(b"data: [DONE]\n\n"));
        assert!(has_sse_content(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n"
        ));
        assert!(!has_sse_content(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"\"}}]}\n\n"
        ));
    }

    #[test]
    fn test_has_sse_content_line() {
        assert!(has_sse_content_line(
            r#"data: {"choices":[{"delta":{"content":"hello"}}]}"#
        ));
        assert!(!has_sse_content_line(
            r#"data: {"choices":[{"delta":{"content":""}}]}"#
        ));
        assert!(!has_sse_content_line("data: [DONE]"));
    }

    #[test]
    fn test_stream_content_peeker() {
        let mut buf = Vec::new();
        let peeker = StreamContentPeeker::new(&mut buf);

        // Write non-content data - should be buffered
        peeker.write(b": keep-alive\n\n").unwrap();
        assert!(!peeker.saw_content());

        // Write content - should commit and pass through
        peeker
            .write(b"data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n")
            .unwrap();
        assert!(peeker.saw_content());

        // Finish should succeed
        assert!(peeker.finish().is_ok());
    }

    #[test]
    fn test_stream_content_peeker_zero_content() {
        let mut buf = Vec::new();
        let peeker = StreamContentPeeker::new(&mut buf);

        // Write only non-content data
        peeker.write(b": keep-alive\n\n").unwrap();
        assert!(!peeker.saw_content());

        // Finish should return zero content error
        assert!(peeker.finish().is_err());
    }
}
