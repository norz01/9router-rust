//! The Rust port of `internal/proxy/sse_scanner.go`.
//! SSE event scanning: ScanStream, ScanStreamEvents, SSEEvent.

/// SSEEvent is one complete event from an event stream.
#[derive(Debug, Clone)]
pub struct SSEEvent {
    /// Value of the `event:` field, empty when the stream omits it.
    pub event: String,
    /// Value of the `id:` field, empty when absent.
    pub id: String,
    /// `data:` fields of the event, joined with \n.
    pub data: Vec<u8>,
}

/// ScanStream reads an SSE stream from r, accumulates complete events
/// (per the SSE spec: fields separated by \n, an event ends at a blank
/// line), joins all `data:` fields of each event into one payload, and
/// invokes on_chunk once per complete event.
///
/// It correctly handles multi-line `data:` payloads, CRLF line endings, and
/// `data:` keep-alives (empty payload → no callback). A single optional
/// leading space after the colon is stripped per the spec.
pub fn scan_stream<R: std::io::BufRead, F: FnMut(&[u8])>(
    r: &mut R,
    mut on_chunk: F,
) -> std::io::Result<()> {
    scan_stream_events(r, &mut |ev: &SSEEvent| {
        if !ev.data.is_empty() {
            on_chunk(&ev.data);
        }
        true
    })
}

/// ScanStreamEvents is ScanStream with the event's own labels attached and with
/// the option to stop reading early. Returning false from on_event ends the
/// scan without reading further.
pub fn scan_stream_events<R: std::io::BufRead>(
    r: &mut R,
    on_event: &mut dyn FnMut(&SSEEvent) -> bool,
) -> std::io::Result<()> {
    let mut buf = String::new();
    let mut data_lines: Vec<Vec<u8>> = Vec::new();
    let mut event = String::new();
    let mut id = String::new();

    loop {
        buf.clear();
        let n = r.read_line(&mut buf)?;
        if n == 0 {
            // End of stream: emit any pending event
            if !data_lines.is_empty() {
                let payload = if data_lines.len() == 1 {
                    data_lines[0].clone()
                } else {
                    data_lines.join("\n".as_bytes())
                };
                data_lines.clear();
                if !payload.is_empty() {
                    if !on_event(&SSEEvent {
                        event: std::mem::take(&mut event),
                        id: std::mem::take(&mut id),
                        data: payload,
                    }) {
                        return Ok(());
                    }
                }
            }
            return Ok(());
        }

        let line = buf.trim_end_matches(&['\r', '\n'][..]).as_bytes();

        // Blank line terminates the current event.
        if line.is_empty() {
            if !data_lines.is_empty() {
                let payload = if data_lines.len() == 1 {
                    data_lines[0].clone()
                } else {
                    data_lines.join("\n".as_bytes())
                };
                data_lines.clear();
                if !payload.is_empty() {
                    if !on_event(&SSEEvent {
                        event: std::mem::take(&mut event),
                        id: std::mem::take(&mut id),
                        data: payload,
                    }) {
                        return Ok(());
                    }
                }
            }
            event.clear();
            id.clear();
            continue;
        }
        // Comment lines (": keep-alive") are ignored.
        if line.first() == Some(&b':') {
            continue;
        }

        if line.starts_with(b"data:") {
            let mut chunk = &line[5..];
            // Per SSE spec, strip a single optional leading space.
            if !chunk.is_empty() && chunk[0] == b' ' {
                chunk = &chunk[1..];
            }
            data_lines.push(chunk.to_vec());
        } else if line.starts_with(b"event:") {
            event = std::str::from_utf8(&line[6..])
                .unwrap_or("")
                .trim_start_matches(' ')
                .to_string();
        } else if line.starts_with(b"id:") {
            id = std::str::from_utf8(&line[3..])
                .unwrap_or("")
                .trim_start_matches(' ')
                .to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scan_stream_basic() {
        let input = b"event: message\ndata: hello\n\ndata: world\n\n";
        let mut cursor = std::io::Cursor::new(input);
        let mut events = Vec::new();
        scan_stream(&mut cursor, &mut |chunk: &[u8]| {
            events.push(chunk.to_vec());
        }).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], b"hello");
        assert_eq!(events[1], b"world");
    }

    #[test]
    fn test_scan_stream_keep_alive() {
        let input = b": keep-alive\n\ndata: real\n\n";
        let mut cursor = std::io::Cursor::new(input);
        let mut events = Vec::new();
        scan_stream(&mut cursor, &mut |chunk: &[u8]| {
            events.push(chunk.to_vec());
        }).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0], b"real");
    }

    #[test]
    fn test_scan_stream_events_with_labels() {
        let input = b"event: done\ndata: {\"type\":\"done\"}\n\n";
        let mut cursor = std::io::Cursor::new(input);
        let mut events = Vec::new();
        scan_stream_events(&mut cursor, &mut |ev: &SSEEvent| {
            events.push(ev.clone());
            true
        }).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, "done");
        assert_eq!(events[0].data, b"{\"type\":\"done\"}");
    }

    #[test]
    fn test_scan_stream_early_stop() {
        let input = b"data: first\n\ndata: second\n\n";
        let mut cursor = std::io::Cursor::new(input);
        let mut count = 0;
        scan_stream_events(&mut cursor, &mut |_ev: &SSEEvent| {
            count += 1;
            false // stop after first event
        }).unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn test_scan_stream_multiline_data() {
        let input = b"data: line1\ndata: line2\n\n";
        let mut cursor = std::io::Cursor::new(input);
        let mut events = Vec::new();
        scan_stream(&mut cursor, &mut |chunk: &[u8]| {
            events.push(chunk.to_vec());
        }).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0], b"line1\nline2");
    }
}
