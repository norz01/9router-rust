//! The Rust port of `internal/proxy/sse_error.go`.
//! SSE client formats, error payloads, stream terminal frames, abort classification.

use serde::Serialize;

/// SSEClientFormat picks the client wire format for a terminal frame emitted
/// after HTTP 200 already went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SSEClientFormat {
    OpenAI = 0,
    Claude = 1,
}

#[derive(Debug, Clone, Serialize)]
struct SSEErrorDetail {
    message: String,
    r#type: String,
    code: String,
}

#[derive(Debug, Clone, Serialize)]
struct SSEErrorPayload {
    error: SSEErrorDetail,
}

fn sse_error_info(code: i32) -> (String, String) {
    match code {
        499 => ("invalid_request_error".to_string(), "request_aborted".to_string()),
        502 => ("server_error".to_string(), "upstream_error".to_string()),
        504 => ("server_error".to_string(), "gateway_timeout".to_string()),
        c if c >= 500 => ("server_error".to_string(), "internal_server_error".to_string()),
        _ => ("invalid_request_error".to_string(), String::new()),
    }
}

/// BuildStreamErrorBytes builds an SSE error frame plus [DONE] for OpenAI,
/// or a Claude `event: error` frame.
pub fn build_stream_error_bytes(code: i32, message: &str, format: SSEClientFormat) -> Vec<u8> {
    let (typ, err_code) = sse_error_info(code);
    let payload = SSEErrorPayload {
        error: SSEErrorDetail {
            message: message.to_string(),
            r#type: typ,
            code: err_code,
        },
    };
    let encoded = serde_json::to_vec(&payload).unwrap_or_else(|_| {
        br#"{"error":{"message":"upstream stream failed","type":"server_error","code":"internal_server_error"}}"#.to_vec()
    });
    match format {
        SSEClientFormat::Claude => {
            let ev = serde_json::to_vec(&serde_json::json!({
                "type": "error",
                "error": payload.error
            })).unwrap_or_default();
            format!("event: error\ndata: {}\n\n", String::from_utf8_lossy(&ev)).into_bytes()
        }
        SSEClientFormat::OpenAI => {
            let mut out = Vec::new();
            out.extend_from_slice(b"data: ");
            out.extend_from_slice(&encoded);
            out.extend_from_slice(b"\n\n");
            out.extend_from_slice(b"data: [DONE]\n\n");
            out
        }
    }
}

/// ClassifyStreamAbort turns a mid-stream read failure into the status and
/// message the client sees.
pub fn classify_stream_abort(cause: &dyn std::error::Error) -> (i32, String) {
    let cause_str = cause.to_string();
    if cause_str.contains("stream stall") || cause_str.contains("stall") {
        return (504, "stream stall timeout".to_string());
    }
    if cause_str.contains("context canceled") || cause_str.contains("aborted") {
        return (499, "upstream request aborted".to_string());
    }
    (502, "upstream connection lost".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sse_error_info() {
        let (typ, code) = sse_error_info(499);
        assert_eq!(typ, "invalid_request_error");
        assert_eq!(code, "request_aborted");

        let (typ, code) = sse_error_info(502);
        assert_eq!(typ, "server_error");
        assert_eq!(code, "upstream_error");

        let (typ, code) = sse_error_info(504);
        assert_eq!(typ, "server_error");
        assert_eq!(code, "gateway_timeout");

        let (typ, code) = sse_error_info(500);
        assert_eq!(typ, "server_error");
        assert_eq!(code, "internal_server_error");

        let (typ, code) = sse_error_info(400);
        assert_eq!(typ, "invalid_request_error");
        assert_eq!(code, "");
    }

    #[test]
    fn test_build_stream_error_bytes_openai() {
        let bytes = build_stream_error_bytes(502, "upstream failed", SSEClientFormat::OpenAI);
        let s = String::from_utf8_lossy(&bytes);
        assert!(s.contains("data: [DONE]"));
        assert!(s.contains("upstream failed"));
        assert!(s.contains("server_error"));
    }

    #[test]
    fn test_build_stream_error_bytes_claude() {
        let bytes = build_stream_error_bytes(499, "aborted", SSEClientFormat::Claude);
        let s = String::from_utf8_lossy(&bytes);
        assert!(s.contains("event: error"));
        assert!(s.contains("aborted"));
    }

    #[test]
    fn test_classify_stream_abort() {
        let err = std::io::Error::new(std::io::ErrorKind::Other, "stream stall timeout");
        let (code, msg) = classify_stream_abort(&err);
        assert_eq!(code, 504);
        assert_eq!(msg, "stream stall timeout");

        let err = std::io::Error::new(std::io::ErrorKind::Other, "context canceled");
        let (code, msg) = classify_stream_abort(&err);
        assert_eq!(code, 499);
        assert_eq!(msg, "upstream request aborted");

        let err = std::io::Error::new(std::io::ErrorKind::Other, "connection lost");
        let (code, msg) = classify_stream_abort(&err);
        assert_eq!(code, 502);
        assert_eq!(msg, "upstream connection lost");
    }
}
