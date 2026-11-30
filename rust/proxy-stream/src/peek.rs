//! The Rust port of `internal/proxy/stream_peek.go`.
//! PeekFirstStreamEvent reads just enough of an event stream to decide whether
/// the upstream is actually serving a turn.
use std::io::{self, BufRead, BufReader, Cursor, Read};

use crate::error::UpstreamFailure;

/// DefaultPeekBytes bounds how much of a stream is read before the caller
/// is allowed to commit headers.
pub const DEFAULT_PEEK_BYTES: usize = 16 * 1024;

/// MaxPeekBytes is the hard ceiling.
pub const MAX_PEEK_BYTES: usize = 10 * 1024 * 1024;

/// ReplayReader replays peeked bytes first, then reads from the upstream reader.
struct ReplayReader<'a, R: Read + ?Sized + 'a> {
    peeked: Cursor<Vec<u8>>,
    upstream: &'a mut R,
    stage: Stage,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Peeking,
    Upstream,
}

impl<'a, R: Read + ?Sized + 'a> Read for ReplayReader<'a, R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self.stage {
            Stage::Peeking => {
                let n = self.peeked.read(b)?;
                if n > 0 {
                    return Ok(n);
                }
                self.stage = Stage::Upstream;
                // Fall through to read from upstream
            }
            Stage::Upstream => {}
        }
        self.upstream.read(b)
    }
}

/// PeekFirstStreamEvent reads just enough of an event stream to decide whether
/// the upstream is actually serving a turn, and returns the bytes it consumed
/// along with a reader that reproduces them exactly.
///
/// The returned reader is the peeked bytes followed by the untouched upstream,
/// so the caller relays the original bytes rather than a re-serialised stream.
///
/// max_bytes <= 0 selects DEFAULT_PEEK_BYTES; anything above MAX_PEEK_BYTES is
/// clamped.
pub fn peek_first_stream_event<'a>(
    r: &'a mut dyn Read,
    max_bytes: usize,
) -> Result<(Vec<u8>, Box<dyn Read + 'a>), UpstreamFailure> {
    let max_bytes = if max_bytes == 0 {
        DEFAULT_PEEK_BYTES
    } else if max_bytes > MAX_PEEK_BYTES {
        MAX_PEEK_BYTES
    } else {
        max_bytes
    };

    let mut buf = Vec::new();
    let mut carried = false;
    let mut overflow = false;
    let mut refusal: Option<UpstreamFailure> = None;

    let mut br = BufReader::new(&mut *r);

    loop {
        let mut line = String::new();
        match br.read_line(&mut line) {
            Ok(0) => break, // EOF
            Ok(_n) => {
                let line_bytes = line.as_bytes();
                buf.extend_from_slice(line_bytes);

                if buf.len() >= max_bytes {
                    overflow = true;
                    break;
                }

                // Check if this is a blank line (end of an SSE event)
                if line_bytes == b"\n" || line_bytes == b"\r\n" {
                    // Process the accumulated event
                    let event_data = &buf[..buf.len() - line_bytes.len()];
                    if let Some(err) = check_event_line(event_data) {
                        refusal = Some(err);
                        break;
                    }
                    if stream_event_carries_answer(event_data) {
                        carried = true;
                        break;
                    }
                    // Clear buffer for next event, but keep the blank line
                    buf = line_bytes.to_vec();
                }
            }
            Err(e) => return Err(UpstreamFailure::new(502, &e.to_string())),
        }
    }

    // Handle any remaining data in buf as a final event
    if refusal.is_none() && !carried && !buf.is_empty() {
        let trimmed = &buf[..];
        if trimmed != b"\n" && trimmed != b"\r\n" {
            if let Some(err) = check_event_line(trimmed) {
                refusal = Some(err);
            } else if stream_event_carries_answer(trimmed) {
                carried = true;
            }
        }
    }

    if let Some(err) = refusal {
        return Err(err);
    }

    if !carried && !overflow {
        return Err(UpstreamFailure::new(
            502,
            "upstream event stream carried no completion chunk",
        ));
    }

    let peeked = buf.clone();
    let replay = Box::new(ReplayReader {
        peeked: Cursor::new(peeked),
        upstream: r,
        stage: Stage::Peeking,
    }) as Box<dyn Read + 'a>;

    Ok((buf, replay))
}

fn contains_error_payload(payload: &[u8]) -> bool {
    payload.windows(7).any(|w| w == b"\"error\"")
}

/// check_event_line checks if an SSE event line carries a provider error.
fn check_event_line(data: &[u8]) -> Option<UpstreamFailure> {
    let trimmed = trim_ws(data);
    if trimmed.is_empty() || trimmed.starts_with(b":") {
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
                return Some(UpstreamFailure::new(code, &message));
            }
        }
    }
    Some(UpstreamFailure::new(502, "provider error"))
}

/// streamEventCarriesAnswer reports whether one event's payload holds something
/// a client can act on.
fn stream_event_carries_answer(data: &[u8]) -> bool {
    let trimmed = trim_ws(data);
    if trimmed.is_empty() || trimmed == b"[DONE]" {
        return false;
    }
    if trimmed.first() != Some(&b'{') {
        return true; // opaque payload: relay rather than guess
    }
    let probe: serde_json::Value = match serde_json::from_slice(trimmed) {
        Ok(v) => v,
        Err(_) => return true,
    };
    let choices = probe.get("choices");
    let content = probe.get("content");
    let output = probe.get("output");
    if choices.is_none() && content.is_none() && output.is_none() {
        return true; // an envelope this probe does not model
    }
    missing_completion_simple(&probe).is_none()
}

fn missing_completion_simple(probe: &serde_json::Value) -> Option<String> {
    if let Some(choices) = probe.get("choices") {
        if choices.is_array() && choices.as_array().map(|a| a.is_empty()).unwrap_or(false) {
            return Some("choices is empty".to_string());
        }
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stream_event_carries_answer() {
        assert!(!stream_event_carries_answer(b""));
        assert!(!stream_event_carries_answer(b"[DONE]"));
        assert!(stream_event_carries_answer(
            b"data: {\"choices\":[{\"message\":{\"content\":\"hi\"}}]}"
        ));
        assert!(stream_event_carries_answer(b"opaque payload"));
    }

    #[test]
    fn test_trim_ws() {
        assert_eq!(trim_ws(b"  hello  "), b"hello");
        assert_eq!(trim_ws(b""), b"");
        assert_eq!(trim_ws(b"\n"), b"");
    }
}
