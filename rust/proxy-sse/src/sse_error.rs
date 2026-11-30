//! The Rust port of `internal/proxy/sse_error.go`.
//! SSE error handling for terminal frames and stream abort classification.

use serde_json::Value;

/// SSEClientFormat picks the client wire format for a terminal frame emitted
/// after HTTP 200 already went out: the status code can no longer change, so
/// an abort is reportable only in-band (upstream decolua/9router 93001213).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SSEClientFormat {
    OpenAI,
    Claude,
}

#[derive(Debug, Clone, serde::Serialize)]
struct sseErrorPayload {
    error: sseErrorDetail,
}

#[derive(Debug, Clone, serde::Serialize)]
struct sseErrorDetail {
    message: String,
    type_: String,
    code: String,
}

/// sseErrorInfo maps an HTTP status code to the SSE error type and code the
/// upstream sends in-band.
pub fn sse_error_info(code: u16) -> (String, String) {
    match code {
        499 => ("invalid_request_error".to_string(), "request_aborted".to_string()),
        502 => ("server_error".to_string(), "upstream_error".to_string()),
        504 => ("server_error".to_string(), "gateway_timeout".to_string()),
        code if code >= 500 => ("server_error".to_string(), "internal_server_error".to_string()),
        _ => ("invalid_request_error".to_string(), String::new()),
    }
}

/// BuildStreamErrorBytes encodes a terminal error SSE frame for a stream that
/// already sent HTTP 200.
pub fn build_stream_error_bytes(code: u16, message: &str, format: SSEClientFormat) -> Vec<u8> {
    let (typ, err_code) = sse_error_info(code);
    let payload = sseErrorPayload {
        error: sseErrorDetail {
            message: message.to_string(),
            type_: typ,
            code: err_code,
        },
    };
    let encoded = serde_json::to_vec(&payload).unwrap_or_else(|_| {
        br#"{"error":{"message":"upstream stream failed","type":"server_error","code":"internal_server_error"}}"#
            .to_vec()
    });
    match format {
        SSEClientFormat::Claude => {
            let ev = serde_json::to_string(&serde_json::json!({
                "type": "error",
                "error": payload.error
            })).unwrap_or_default();
            format!("event: error\ndata: {ev}\n\n").into_bytes()
        }
        SSEClientFormat::OpenAI => {
            let mut result = format!("data: {}\n\n", String::from_utf8_lossy(&encoded));
            result.extend_from_slice(super::SSE_DONE_FRAME);
            result
        }
    }
}

/// ClassifyStreamAbort turns a mid-stream read failure into the status and
/// message the client sees. A stall watchdog firing and a socket dying are
/// different failures and the client should be able to tell them apart.
pub fn classify_stream_abort(cause: &dyn std::error::Error) -> (u16, String) {
    let mut current: &dyn std::error::Error = cause;
    loop {
        if current.to_string() == "stream stall timeout" {
            return (504, "stream stall timeout".to_string());
        }
        match current.source() {
            Some(src) => {
                if src.is::<std::io::Error>() {
                    if let Some(io_err) = src.downcast_ref::<std::io::Error>() {
                        if io_err.kind() == std::io::ErrorKind::BrokenPipe
                            || io_err.kind() == std::io::ErrorKind::ConnectionAborted
                            || io_err.kind() == std::io::ErrorKind::ConnectionReset
                        {
                            return (499, "upstream request aborted".to_string());
                        }
                    }
                }
                current = src;
            }
            None => break,
        }
    }
    (502, "upstream connection lost".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sse_error_info_499() {
        let (typ, code) = sse_error_info(499);
        assert_eq!(typ, "invalid_request_error");
        assert_eq!(code, "request_aborted");
    }

    #[test]
    fn test_sse_error_info_502() {
        let (typ, code) = sse_error_info(502);
        assert_eq!(typ, "server_error");
        assert_eq!(code, "upstream_error");
    }

    #[test]
    fn test_sse_error_info_504() {
        let (typ, code) = sse_error_info(504);
        assert_eq!(typ, "server_error");
        assert_eq!(code, "gateway_timeout");
    }

    #[test]
    fn test_sse_error_info_500() {
        let (typ, code) = sse_error_info(500);
        assert_eq!(typ, "server_error");
        assert_eq!(code, "internal_server_error");
    }

    #[test]
    fn test_sse_error_info_unknown() {
        let (typ, code) = sse_error_info(400);
        assert_eq!(typ, "invalid_request_error");
        assert_eq!(code, "");
    }

    #[test]
    fn test_build_stream_error_bytes_openai() {
        let result = build_stream_error_bytes(502, "upstream failed", SSEClientFormat::OpenAI);
        let result_str = String::from_utf8_lossy(&result);
        assert!(result_str.contains("data:"));
        assert!(result_str.contains("data: [DONE]\n\n"));
    }

    #[test]
    fn test_build_stream_error_bytes_claude() {
        let result = build_stream_error_bytes(502, "upstream failed", SSEClientFormat::Claude);
        let result_str = String::from_utf8_lossy(&result);
        assert!(result_str.contains("event: error"));
        assert!(result_str.contains("data:"));
    }

    #[test]
    fn test_classify_stream_abort_stall() {
        let stall = super::stream::StreamStall;
        let (code, msg) = classify_stream_abort(&stall);
        assert_eq!(code, 504);
        assert_eq!(msg, "stream stall timeout");
    }

    #[test]
    fn test_classify_stream_abort_unknown() {
        let err = std::io::Error::new(std::io::ErrorKind::Other, "some error");
        let (code, msg) = classify_stream_abort(&err);
        assert_eq!(code, 502);
        assert_eq!(msg, "upstream connection lost");
    }
}
