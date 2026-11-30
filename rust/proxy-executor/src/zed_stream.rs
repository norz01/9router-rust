//! The Rust port of `internal/proxy/executor/zed_stream.go`.
//! Zed's completion stream is JSON Lines, not Server-Sent Events.
//!
//! The adapter below rewrites the JSON Lines stream into the SSE framing the
//! existing bridges expect, without changing a single byte of the event
//! payloads themselves.

use std::io::{self, BufRead, Read};

/// zedJSONLToSSE rewrites a JSON Lines stream as SSE.
///
/// Every non-empty line becomes one "data: <line>\n\n" event. A line that is
/// already an SSE "data:" or "event:" line is passed through untouched, so a
/// server that switches to real SSE keeps working. A line that is neither is
/// dropped rather than forwarded: the translators parse the payload as JSON,
/// and a malformed line would abort the whole turn.
pub fn zed_jsonl_to_sse<R: Read>(r: R) -> impl Read {
    ZedJSONLToSSEReader::new(r)
}

struct ZedJSONLToSSEReader<R: Read> {
    inner: std::io::BufReader<R>,
    buffer: Vec<u8>,
    pos: usize,
}

impl<R: Read> ZedJSONLToSSEReader<R> {
    fn new(r: R) -> Self {
        ZedJSONLToSSEReader {
            inner: std::io::BufReader::with_capacity(64 * 1024, r),
            buffer: Vec::new(),
            pos: 0,
        }
    }

    fn fill_buffer(&mut self) -> io::Result<bool> {
        self.buffer.clear();
        self.pos = 0;
        let mut line = Vec::new();
        let bytes_read = self.inner.read_until(b'\n', &mut line)?;
        if bytes_read == 0 {
            return Ok(false);
        }
        // Trim trailing newline
        while !line.is_empty() && (line[line.len() - 1] == b'\n' || line[line.len() - 1] == b'\r') {
            line.pop();
        }
        let trimmed = trim_space(&line);
        if trimmed.is_empty() {
            return Ok(true); // skip empty lines, try next
        }
        if starts_with(trimmed, b"data:") || starts_with(trimmed, b"event:") {
            // Already SSE framing: keep the event, and terminate it.
            self.buffer.extend_from_slice(trimmed);
        } else if trimmed[0] == b'{' || trimmed[0] == b'[' {
            self.buffer.extend_from_slice(b"data: ");
            self.buffer.extend_from_slice(trimmed);
        } else {
            return Ok(true); // drop non-JSON lines, try next
        }
        self.buffer.extend_from_slice(b"\n\n");
        Ok(true)
    }
}

impl<R: Read> Read for ZedJSONLToSSEReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.pos < self.buffer.len() {
                let n = std::cmp::min(buf.len(), self.buffer.len() - self.pos);
                buf[..n].copy_from_slice(&self.buffer[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            let has_more = self.fill_buffer()?;
            if !has_more {
                return Ok(0);
            }
        }
    }
}

/// zedLooksLikeJSONL reports whether a body is a JSON Lines stream rather than
/// an SSE one. A JSON Lines body starts with a JSON object; an SSE body starts
/// with "data:" or "event:".
pub fn zed_looks_like_jsonl(body: &[u8]) -> bool {
    let trimmed = trim_left(body, b" \t\r\n");
    if trimmed.is_empty() {
        return false;
    }
    if starts_with(trimmed, b"data:") || starts_with(trimmed, b"event:") {
        return false;
    }
    trimmed[0] == b'{' || trimmed[0] == b'['
}

/// readAllFramed re-frames a complete JSON Lines body as SSE.
pub fn read_all_framed(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if io::Read::read_to_end(&mut zed_jsonl_to_sse(body), &mut out).is_err() {
        // The adapter only fails when the source reader fails, and a byte
        // slice reader does not. Returning the original body keeps the caller
        // on its own error path instead of losing the payload.
        return body.to_vec();
    }
    out
}

fn trim_space(s: &[u8]) -> &[u8] {
    let s = trim_left(s, b" \t\r\n");
    trim_right(s, b" \t\r\n")
}

fn trim_left<'a>(s: &'a [u8], cutset: &[u8]) -> &'a [u8] {
    let mut i = 0;
    while i < s.len() && cutset.contains(&s[i]) {
        i += 1;
    }
    &s[i..]
}

fn trim_right<'a>(s: &'a [u8], cutset: &[u8]) -> &'a [u8] {
    let mut i = s.len();
    while i > 0 && cutset.contains(&s[i - 1]) {
        i -= 1;
    }
    &s[..i]
}

fn starts_with(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && &haystack[..needle.len()] == needle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_zed_looks_like_jsonl() {
        assert!(zed_looks_like_jsonl(b"{\"type\":\"message_start\"}"));
        assert!(zed_looks_like_jsonl(b"[{\"type\":\"message_start\"}]"));
        assert!(!zed_looks_like_jsonl(b"data: {\"type\":\"message_start\"}"));
        assert!(!zed_looks_like_jsonl(b"event: message_start"));
        assert!(!zed_looks_like_jsonl(b"   "));
        assert!(!zed_looks_like_jsonl(b""));
    }

    #[test]
    fn test_read_all_framed() {
        let body = b"{\"type\":\"message_start\"}\n{\"type\":\"content_block_delta\"}";
        let framed = read_all_framed(body);
        let framed_str = String::from_utf8_lossy(&framed);
        assert!(framed_str.contains("data: {\"type\":\"message_start\"}"));
        assert!(framed_str.contains("data: {\"type\":\"content_block_delta\"}"));
        assert!(framed_str.ends_with("\n\n"));
    }

    #[test]
    fn test_read_all_framed_passthrough_sse() {
        let body = b"data: {\"type\":\"message_start\"}\n\nevent: message_start\n\n";
        let framed = read_all_framed(body);
        assert_eq!(framed, body);
    }

    #[test]
    fn test_read_all_framed_drops_non_json() {
        let body = b"garbage line\n{\"type\":\"message_start\"}";
        let framed = read_all_framed(body);
        let framed_str = String::from_utf8_lossy(&framed);
        assert!(!framed_str.contains("garbage"));
        assert!(framed_str.contains("data: {\"type\":\"message_start\"}"));
    }
}
