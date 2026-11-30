//! The Rust port of `internal/proxy/sse_inband.go`.
//! SSE in-band error detection for provider-injected error events.

use serde_json::Value;

/// defaultInbandErrorStatus is reported when a provider-injected error event
/// carries no usable status of its own. It matches the rest of the relay,
/// where an unusable upstream body is a 502 the fallback layer retries on.
pub const DEFAULT_INBAND_ERROR_STATUS: u16 = 502;

/// InbandStreamErrorMessage is the gateway wording for a turn killed by a
/// provider-injected error event. The provider's own message is appended after
/// the colon, so the failure stays diagnosable without parroting provider
/// phrasing.
pub const INBAND_STREAM_ERROR_MESSAGE: &str = "upstream event stream carried an error";

/// DetectInbandSSEError inspects one raw SSE line for a provider-injected
/// error event: a `data:` payload (or a bare JSON line) whose top-level
/// `error` field is present and non-null. OpenRouter relays a dead downstream
/// this way (`choices: []` plus `error: {code, message}` on HTTP 200), and
/// Claude-style `event: error` frames carry the same shape in their data line.
///
/// It is provider-agnostic on purpose: any `error` object fails the turn, no
/// provider id or model substring is ever consulted. A nil error, `[DONE]`,
/// comments, heartbeats and plain content lines all report not-found.
pub fn detect_inband_sse_error(line: &[u8]) -> (u16, String, bool) {
    let payload = inband_payload(line);
    if payload.is_none() {
        return (0, String::new(), false);
    }
    parse_inband_error(payload.unwrap())
}

/// isEventErrorLine reports a standalone `event: error` label line. The label
/// carries no payload itself; the following data line holds the error object
/// DetectInbandSSEError reads. Swallowing the label alongside its data line
/// keeps the client from seeing a dangling event with no data.
pub fn is_event_error_line(line: &[u8]) -> bool {
    let trimmed = line.trim_ascii_start();
    let rest = trimmed.strip_prefix(b"event:");
    if rest.is_none() {
        return false;
    }
    rest.unwrap().trim_ascii_start() == b"error"
}

/// inbandPayload extracts the JSON document from one SSE line, or None when
/// the line cannot carry an error event. The `"error"` substring check is a
/// cheap prefilter only; the JSON parse in parse_inband_error is authoritative,
/// so content that merely mentions the word error never matches.
fn inband_payload(line: &[u8]) -> Option<Vec<u8>> {
    let trimmed = line.trim_ascii_start();
    if trimmed.is_empty() || trimmed[0] == b':' {
        return None;
    }
    if trimmed.starts_with(b"event:") {
        return None;
    }
    let payload = if let Some(rest) = trimmed.strip_prefix(b"data:") {
        rest.trim_ascii_start()
    } else {
        trimmed
    };
    if payload == b"[DONE]" {
        return None;
    }
    if payload.is_empty() || payload[0] != b'{' {
        return None;
    }
    if !payload.windows(b"\"error\"".len()).any(|w| w == b"\"error\"") {
        return None;
    }
    Some(payload.to_vec())
}

/// inbandEnvelope reads only the field that decides failure.
#[derive(Debug, Clone, serde::Deserialize)]
struct InbandEnvelope {
    error: Value,
}

/// inbandErrorObject reads the failure detail out of an error object. Code
/// and Status stay raw: providers disagree on the key and on number-vs-string,
/// and http_status_from_json normalizes both. All fields are optional because
/// providers send error objects of many shapes; missing fields default to
/// empty/null so a partial error object still fails the turn.
#[derive(Debug, Clone, serde::Deserialize)]
struct InbandErrorObject {
    #[serde(default)]
    message: String,
    #[serde(default)]
    #[serde(rename = "type")]
    type_: String,
    #[serde(default)]
    code: Value,
    #[serde(default)]
    status: Value,
}

/// parseInbandError classifies the payload inbandPayload extracted. Any
/// present non-null `error` value fails the turn, even one whose shape is
/// unknown — no successful stream ever carries an `error` key.
fn parse_inband_error(payload: Vec<u8>) -> (u16, String, bool) {
    let env: InbandEnvelope = match serde_json::from_slice(&payload) {
        Ok(v) => v,
        Err(_) => return (0, String::new(), false),
    };
    let raw_bytes = env
        .error
        .as_object()
        .map(|m| serde_json::to_vec(m).unwrap_or_default())
        .unwrap_or_default();
    let raw = raw_bytes.trim_ascii_start();
    if raw.is_empty() || raw == b"null" {
        return (0, String::new(), false);
    }
    if raw[0] == b'"' {
        let msg: String = match serde_json::from_slice(raw) {
            Ok(s) => s,
            Err(_) => return (0, String::new(), false),
        };
        if msg.trim().is_empty() {
            return (0, String::new(), false);
        }
        return (
            DEFAULT_INBAND_ERROR_STATUS,
            inband_message(&msg),
            true,
        );
    }
    if raw[0] != b'{' {
        return (DEFAULT_INBAND_ERROR_STATUS, inband_message(""), true);
    }
    let obj: InbandErrorObject = match serde_json::from_slice(raw) {
        Ok(o) => o,
        Err(_) => return (DEFAULT_INBAND_ERROR_STATUS, inband_message(""), true),
    };
    let msg = obj.message;
    let msg = if msg.is_empty() {
        obj.type_
    } else {
        msg
    };
    (
        inband_status_code(&[obj.code, obj.status]),
        inband_message(&msg),
        true,
    )
}

/// inbandMessage words the gateway error, keeping the provider text for
/// diagnosis and classification.
pub fn inband_message(provider_msg: &str) -> String {
    let provider_msg = provider_msg.trim();
    if provider_msg.is_empty() {
        return INBAND_STREAM_ERROR_MESSAGE.to_string();
    }
    format!("{}: {}", INBAND_STREAM_ERROR_MESSAGE, provider_msg)
}

/// inbandStatusCode returns the first usable HTTP status from the candidates,
/// defaulting to DEFAULT_INBAND_ERROR_STATUS (502) if none is found.
pub fn inband_status_code(candidates: &[Value]) -> u16 {
    for raw in candidates {
        if let Some(code) = http_status_from_json(raw) {
            return code;
        }
    }
    DEFAULT_INBAND_ERROR_STATUS
}

/// httpStatusFromJSON reads an HTTP status from a JSON number or numeric
/// string. Anything outside 400-599 is not a usable error status here.
fn http_status_from_json(raw: &Value) -> Option<u16> {
    match raw {
        Value::Number(n) => {
            if let Some(num) = n.as_i64() {
                if (400..600).contains(&num) {
                    return Some(num as u16);
                }
            }
            None
        }
        Value::String(s) => {
            if let Ok(n) = s.trim().parse::<i64>() {
                if (400..600).contains(&n) {
                    return Some(n as u16);
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_event_error_line() {
        assert!(is_event_error_line(b"event: error"));
        assert!(is_event_error_line(b"  event: error"));
        assert!(!is_event_error_line(b"event: message"));
        assert!(!is_event_error_line(b"data: {\"error\":{}}"));
        assert!(!is_event_error_line(b""));
    }

    #[test]
    fn test_inband_payload() {
        // data: line with JSON
        let line = br#"data: {"error":{"message":"test error"}}"#;
        let payload = inband_payload(line);
        assert!(payload.is_some());
        let p = payload.unwrap();
        assert!(p.windows(b"\"error\"".len()).any(|w| w == b"\"error\""));

        // data: line without error
        let line = br#"data: {"choices":[{}]}"#;
        let payload = inband_payload(line);
        assert!(payload.is_none());

        // event: line
        let line = br#"event: error"#;
        let payload = inband_payload(line);
        assert!(payload.is_none());

        // [DONE] line
        let line = br#"data: [DONE]"#;
        let payload = inband_payload(line);
        assert!(payload.is_none());

        // empty line
        let line = br#""#;
        let payload = inband_payload(line);
        assert!(payload.is_none());
    }

    #[test]
    fn test_detect_inband_sse_error() {
        // error event with message
        let line = br#"data: {"error":{"message":"rate limited","type":"error","code":"rate_limit_error"}}"#;
        let (code, msg, found) = detect_inband_sse_error(line);
        assert!(found);
        assert_eq!(code, 502);
        assert!(msg.contains("rate limited"));
    }

    #[test]
    fn test_detect_inband_sse_error_no_error() {
        let line = br#"data: {"choices":[{"delta":{"content":"hello"}}]}"#;
        let (code, msg, found) = detect_inband_sse_error(line);
        assert!(!found);
        assert_eq!(code, 0);
        assert_eq!(msg, "");
    }

    #[test]
    fn test_inband_status_code() {
        // numeric status
        let code = inband_status_code(&[Value::Number(502.into())]);
        assert_eq!(code, 502);

        // string status
        let code = inband_status_code(&[Value::String("429".into())]);
        assert_eq!(code, 429);

        // out of range
        let code = inband_status_code(&[Value::Number(200.into())]);
        assert_eq!(code, DEFAULT_INBAND_ERROR_STATUS);

        // empty
        let code = inband_status_code(&[]);
        assert_eq!(code, DEFAULT_INBAND_ERROR_STATUS);
    }

    #[test]
    fn test_http_status_from_json() {
        // number
        let val = Value::Number(502.into());
        assert_eq!(http_status_from_json(&val), Some(502));

        // string
        let val = Value::String("429".into());
        assert_eq!(http_status_from_json(&val), Some(429));

        // out of range
        let val = Value::Number(200.into());
        assert_eq!(http_status_from_json(&val), None);

        // invalid
        let val = Value::String("not_a_number".into());
        assert_eq!(http_status_from_json(&val), None);
    }

    #[test]
    fn test_inband_message() {
        assert_eq!(
            inband_message("rate limited"),
            "upstream event stream carried an error: rate limited"
        );
        assert_eq!(
            inband_message(""),
            "upstream event stream carried an error"
        );
    }
}
