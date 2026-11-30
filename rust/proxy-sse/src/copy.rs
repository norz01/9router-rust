//! The Rust port of `internal/proxy/sse_copy.go` core logic.
//! SSECopy forwards raw SSE bytes while tracking line boundaries, injecting
/// terminal frames, and swallowing provider-injected error events.

use std::io::{self, Read, Write};

/// Frames appended when an upstream OpenAI SSE stream ends without the
/// terminal frame a strict client requires.
const SSE_DONE_FRAME: &[u8] = b"data: [DONE]\n\n";
const SSE_STOP_TERMINAL: &[u8] =
    b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
const SSE_TRUNCATED_TERMINAL: &[u8] =
    b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"network_error\"}]}\n\n";

const MAX_SSE_HOLDBACK: usize = 4096;
const SSE_TAIL_SIZE: usize = 64;

/// UpstreamFailure represents a turn failure from a stream error.
#[derive(Debug)]
pub struct UpstreamFailure {
    pub code: i32,
    pub message: String,
}

impl std::fmt::Display for UpstreamFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "upstream failure {}: {}", self.code, self.message)
    }
}

impl std::error::Error for UpstreamFailure {}

/// SSECopy reads from upstream in a raw loop and writes each chunk to the client.
/// A simplified passthrough that does NOT parse SSE framing deeply — handles
/// [DONE] sentinel, terminal frame injection, and EOF truncation.
///
/// `on_chunk` is called for each chunk before writing (for metrics/TTFT tracking).
/// Returns the first upstream or write error so a truncated stream is not
/// reported as a successful completion.
pub fn sse_copy<W: Write, R: Read>(
    w: &mut W,
    upstream: &mut R,
    mut on_chunk: Option<&mut dyn FnMut(&[u8])>,
) -> io::Result<()> {
    let mut buf = [0u8; 4096];
    let mut copier = SSECopier::new();

    loop {
        match upstream.read(&mut buf) {
            Ok(n) => {
                if n > 0 {
                    let chunk = &buf[..n];
                    if let Some(on_chunk) = on_chunk.as_mut() {
                        on_chunk(chunk);
                    }
                    copier.feed(w, chunk)?;
                    if copier.has_done {
                        return copier.inband_failure();
                    }
                } else {
                    // EOF
                    return copier.finish(w);
                }
            }
            Err(e) => {
                // HTTP 200 is already on the wire, so the abort cannot be
                // reported as a status code. Close it in-band instead.
                copier.abort(w, &e)?;
                return Err(e);
            }
        }
    }
}

/// SSECopier forwards raw SSE bytes while tracking line boundaries.
struct SSECopier {
    pending: Vec<u8>,
    tail: [u8; SSE_TAIL_SIZE],
    tail_len: usize,
    trailing_nl: usize,
    has_terminal: bool,
    has_done: bool,
    seen_sse: bool,
    seen_inband_error: bool,
    inband_code: i32,
    inband_msg: String,
}

impl SSECopier {
    fn new() -> Self {
        Self {
            pending: Vec::new(),
            tail: [0u8; SSE_TAIL_SIZE],
            tail_len: 0,
            trailing_nl: 2,
            has_terminal: false,
            has_done: false,
            seen_sse: false,
            seen_inband_error: false,
            inband_code: 0,
            inband_msg: String::new(),
        }
    }

    /// feed observes a raw read, forwards complete lines, and holds back the
    /// trailing unterminated fragment for the next read.
    fn feed<W: Write>(&mut self, w: &mut W, chunk: &[u8]) -> io::Result<()> {
        self.observe(chunk);

        if self.pending.is_empty() {
            return self.process_complete(w, chunk);
        }

        let mut combined = Vec::with_capacity(self.pending.len() + chunk.len());
        combined.extend_from_slice(&self.pending);
        combined.extend_from_slice(chunk);
        self.pending.clear();
        self.process_complete(w, &combined)
    }

    /// Process complete lines from data, holding back trailing fragment.
    fn process_complete<W: Write>(&mut self, w: &mut W, data: &[u8]) -> io::Result<()> {
        if let Some(idx) = data.iter().rposition(|&b| b == b'\n') {
            self.write_events(w, &data[..=idx])?;
            if self.has_done {
                return Ok(());
            }
            return self.hold(w, &data[idx + 1..]);
        }
        self.hold(w, data)
    }

    /// hold retains an unterminated line fragment.
    fn hold<W: Write>(&mut self, w: &mut W, frag: &[u8]) -> io::Result<()> {
        if frag.is_empty() {
            return Ok(());
        }
        if frag.len() > MAX_SSE_HOLDBACK {
            let write_len = frag.len() - MAX_SSE_HOLDBACK;
            self.write_raw(w, &frag[..write_len])?;
        }
        self.pending.extend_from_slice(frag);
        Ok(())
    }

    /// write_events forwards lines that all end with '\n'.
    fn write_events<W: Write>(&mut self, w: &mut W, complete: &[u8]) -> io::Result<()> {
        let mut start = 0;
        let mut seg_start = 0;

        while start < complete.len() {
            let eol = complete[start..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|i| start + i)
                .unwrap_or(complete.len());
            let line = &complete[start..=eol];

            if sse_payload_is_done(line) {
                self.write_raw(w, &complete[seg_start..start])?;
                return self.write_done_line(w, line);
            }
            if self.swallow_inband_error(line) {
                self.write_raw(w, &complete[seg_start..start])?;
                seg_start = eol + 1;
                start = eol + 1;
                continue;
            }
            start = eol + 1;
        }
        self.write_raw(w, &complete[seg_start..])
    }

    /// write_done_line closes the stream on the [DONE] sentinel.
    fn write_done_line<W: Write>(&mut self, w: &mut W, line: &[u8]) -> io::Result<()> {
        if self.seen_inband_error && !self.has_terminal {
            return self.write_error_close(w);
        }
        if !self.has_terminal {
            self.ensure_blank(w)?;
            self.write_raw(w, SSE_STOP_TERMINAL)?;
            self.has_terminal = true;
        }
        self.write_raw(w, line)?;
        self.has_done = true;
        Ok(())
    }

    /// swallow_inband_error reports whether line is a provider-injected error event.
    fn swallow_inband_error(&mut self, line: &[u8]) -> bool {
        if self.has_terminal {
            return false;
        }
        if is_event_error_line(line) {
            return true;
        }
        if let Some((code, msg)) = detect_inband_sse_error(line) {
            if !self.seen_inband_error {
                self.seen_inband_error = true;
                self.inband_code = code;
                self.inband_msg = msg;
            }
            return true;
        }
        false
    }

    /// inband_failure converts a recorded provider error into the turn failure.
    fn inband_failure(&self) -> io::Result<()> {
        if self.seen_inband_error && !self.has_terminal {
            return Err(io::Error::other(UpstreamFailure {
                code: self.inband_code,
                message: self.inband_msg.clone(),
            }));
        }
        Ok(())
    }

    /// write_error_close ends an error-only turn with the gateway's error frame.
    fn write_error_close<W: Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.ensure_blank(w)?;
        let error_frame = format!(
            "data: {{\"error\":{{\"message\":\"{}\",\"type\":\"server_error\",\"code\":\"internal_server_error\"}}}}\n\ndata: [DONE]\n\n",
            self.inband_msg
        );
        self.write_raw(w, error_frame.as_bytes())?;
        self.has_terminal = true;
        self.has_done = true;
        Err(io::Error::other(UpstreamFailure {
            code: self.inband_code,
            message: self.inband_msg.clone(),
        }))
    }

    /// finish flushes any held fragment and closes an unterminated SSE stream.
    fn finish<W: Write>(&mut self, w: &mut W) -> io::Result<()> {
        if !self.pending.is_empty() {
            let frag = std::mem::take(&mut self.pending);
            if sse_payload_is_done(&frag) {
                if self.seen_inband_error && !self.has_terminal {
                    return self.write_error_close(w);
                }
                if !self.has_terminal {
                    let _ = self.ensure_blank(w);
                    self.write_raw(w, SSE_STOP_TERMINAL)?;
                    self.has_terminal = true;
                }
                self.write_raw(w, SSE_DONE_FRAME)?;
                self.has_done = true;
                return Ok(());
            }
            let _ = self.write_raw(w, &frag);
        }
        if self.seen_sse && !self.has_done {
            if self.seen_inband_error && !self.has_terminal {
                return self.write_error_close(w);
            }
            let _ = self.ensure_blank(w);
            if !self.has_terminal {
                self.write_raw(w, SSE_TRUNCATED_TERMINAL)?;
            }
            self.write_raw(w, SSE_DONE_FRAME)?;
            self.has_done = true;
        }
        self.inband_failure()
    }

    /// abort closes a stream that died after HTTP 200 with an in-band error frame.
    fn abort<W: Write>(&mut self, w: &mut W, cause: &dyn std::error::Error) -> io::Result<()> {
        if !self.pending.is_empty() {
            let frag = std::mem::take(&mut self.pending);
            let _ = self.write_raw(w, &frag);
        }
        if !self.seen_sse || self.has_done {
            return Ok(());
        }
        let (code, message) = crate::error::classify_stream_abort(cause);
        self.inband_code = code;
        let msg = message.clone();
        self.inband_msg = message;
        let _ = self.ensure_blank(w);
        let error_frame = format!(
            "data: {{\"error\":{{\"message\":\"{}\",\"type\":\"server_error\",\"code\":\"internal_server_error\"}}}}\n\ndata: [DONE]\n\n",
            msg
        );
        let _ = self.write_raw(w, error_frame.as_bytes());
        self.has_terminal = true;
        self.has_done = true;
        Ok(())
    }

    /// observe records terminal tokens from raw bytes.
    fn observe(&mut self, chunk: &[u8]) {
        if !self.has_terminal {
            if sse_has_terminal_token(chunk) {
                self.has_terminal = true;
            } else if self.tail_len > 0 {
                let head_len = chunk.len().min(32);
                let mut win = Vec::with_capacity(self.tail_len + head_len);
                win.extend_from_slice(&self.tail[..self.tail_len]);
                win.extend_from_slice(&chunk[..head_len]);
                if sse_has_terminal_token(&win) {
                    self.has_terminal = true;
                }
            }
        }
        if chunk.len() >= SSE_TAIL_SIZE {
            let start = chunk.len() - SSE_TAIL_SIZE;
            self.tail.copy_from_slice(&chunk[start..]);
            self.tail_len = SSE_TAIL_SIZE;
            return;
        }
        let total = self.tail_len + chunk.len();
        if total > SSE_TAIL_SIZE {
            let drop = total - SSE_TAIL_SIZE;
            if drop >= self.tail_len {
                self.tail.copy_from_slice(&chunk[drop - self.tail_len..]);
            } else {
                self.tail.copy_within(drop..self.tail_len, 0);
                self.tail[self.tail_len - drop..].copy_from_slice(chunk);
            }
            self.tail_len = SSE_TAIL_SIZE;
            return;
        }
        self.tail[self.tail_len..].copy_from_slice(chunk);
        self.tail_len += chunk.len();
    }

    /// write_raw writes bytes.
    fn write_raw<W: Write>(&mut self, w: &mut W, p: &[u8]) -> io::Result<()> {
        if p.is_empty() {
            return Ok(());
        }
        w.write_all(p)?;
        self.note_written(p);
        Ok(())
    }

    /// ensure_blank emits the newlines needed so the next frame starts fresh.
    fn ensure_blank<W: Write>(&mut self, w: &mut W) -> io::Result<()> {
        match self.trailing_nl {
            0 => self.write_raw(w, b"\n\n"),
            1 => self.write_raw(w, b"\n"),
            _ => Ok(()),
        }
    }

    fn note_written(&mut self, p: &[u8]) {
        let mut trail = 0;
        for &b in p.iter().rev() {
            if b != b'\n' {
                break;
            }
            trail += 1;
            if trail == 2 {
                break;
            }
        }
        if trail == p.len() {
            self.trailing_nl += trail;
            if self.trailing_nl > 2 {
                self.trailing_nl = 2;
            }
            return;
        }
        self.trailing_nl = trail;
    }
}

/// sse_payload_is_done reports whether a single SSE line is the [DONE] sentinel.
fn sse_payload_is_done(line: &[u8]) -> bool {
    let trimmed = trim_bytes(line);
    if trimmed == b"[DONE]" {
        return true;
    }
    if !trimmed.starts_with(b"data:") {
        return false;
    }
    let payload = trim_bytes(&trimmed[5..]);
    payload == b"[DONE]"
}

/// sse_has_terminal_token reports whether bytes carry a non-null terminal token.
fn sse_has_terminal_token(p: &[u8]) -> bool {
    if memmem(p, b"\"message_stop\"").is_some() {
        return true;
    }
    if sse_has_responses_terminal(p) {
        return true;
    }
    sse_has_non_null_value(p, b"\"stop_reason\"") || sse_has_non_null_value(p, b"\"finish_reason\"")
}

/// sse_has_responses_terminal reports a Responses API turn-end event.
fn sse_has_responses_terminal(p: &[u8]) -> bool {
    memmem(p, b"\"type\":\"response.completed\"").is_some()
        || memmem(p, b"\"type\":\"response.done\"").is_some()
        || memmem(p, b"\"type\":\"response.incomplete\"").is_some()
}

/// sse_has_non_null_value reports whether key appears with a non-null value.
fn sse_has_non_null_value(p: &[u8], key: &[u8]) -> bool {
    let needle = [key, b":"].concat();
    let mut p = p;
    while !p.is_empty() {
        if let Some(idx) = memmem(p, &needle) {
            let mut rest = &p[idx + needle.len()..];
            while !rest.is_empty() && (rest[0] == b' ' || rest[0] == b'\t') {
                rest = &rest[1..];
            }
            if rest.is_empty() {
                return false;
            }
            if rest[0] != b'n' {
                return true;
            }
            p = rest;
        } else {
            return false;
        }
    }
    false
}

/// memmem finds the first occurrence of needle in haystack.
fn memmem(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// is_event_error_line reports a standalone `event: error` label line.
fn is_event_error_line(line: &[u8]) -> bool {
    let trimmed = trim_bytes(line);
    let Some(rest) = trimmed.strip_prefix(b"event:") else {
        return false;
    };
    let rest = trim_bytes(rest);
    rest == b"error"
}

/// detect_inband_sse_error inspects one raw SSE line for a provider-injected
/// error event.
pub fn detect_inband_sse_error(line: &[u8]) -> Option<(i32, String)> {
    let trimmed = trim_bytes(line);
    if trimmed.is_empty() || trimmed.starts_with(b":") || trimmed.starts_with(b"event:") {
        return None;
    }
    let payload = trimmed
        .strip_prefix(b"data:")
        .unwrap_or(trimmed);
    let payload = trim_bytes(payload);
    if payload == b"[DONE]" || payload.is_empty() || !payload.starts_with(b"{") {
        return None;
    }
    if memmem(payload, b"\"error\"").is_none() {
        return None;
    }
    if let Ok(obj) = serde_json::from_slice::<serde_json::Value>(payload) {
        if let Some(err) = obj.get("error") {
            if !err.is_null() {
                let code = err
                    .get("code")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(502);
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

/// trim_bytes removes leading and trailing whitespace from a byte slice.
fn trim_bytes(s: &[u8]) -> &[u8] {
    let start = s.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(s.len());
    let end = s.iter().rposition(|b| !b.is_ascii_whitespace()).map(|i| i + 1).unwrap_or(start);
    &s[start..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sse_payload_is_done() {
        assert!(sse_payload_is_done(b"[DONE]"));
        assert!(sse_payload_is_done(b"data: [DONE]"));
        assert!(sse_payload_is_done(b"  data: [DONE]  "));
        assert!(!sse_payload_is_done(b"data: something"));
        assert!(!sse_payload_is_done(b"data: [DONE] extra"));
    }

    #[test]
    fn test_sse_has_terminal_token() {
        assert!(sse_has_terminal_token(b"\"finish_reason\":\"stop\""));
        assert!(sse_has_terminal_token(b"\"message_stop\""));
        assert!(!sse_has_terminal_token(b"\"finish_reason\":null"));
        assert!(!sse_has_terminal_token(b"hello world"));
    }

    #[test]
    fn test_is_event_error_line() {
        assert!(is_event_error_line(b"event: error"));
        assert!(is_event_error_line(b"  event: error  "));
        assert!(!is_event_error_line(b"event: message"));
        assert!(!is_event_error_line(b"data: error"));
    }
}
