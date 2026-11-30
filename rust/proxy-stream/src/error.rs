//! The Rust port of `internal/proxy/empty_success.go` error types.
//! UpstreamFailure, EmptyUpstreamError, IsZeroContentResponse, completion probes.

use serde_json::{Value, json};

/// A 200 response is not proof of an answer. Upstreams return 200 with an
/// empty body, an HTML error page, or a `{"error": ...}` envelope whenever a
/// gateway or WAF in front of them fails.
///
/// `NO_COMPLETION_IN_STREAM` is the one wording for the failure every event-stream
/// fold shares: the stream carried no completion chunk, so there is no answer
/// to serve.
pub const NO_COMPLETION_IN_STREAM: &str = "upstream event stream carried no completion chunk";

/// UpstreamFailure builds the error an unusable 200 body is reported as.
/// Pass a status that providers.RetryableStatusCodes lists (502) so the
/// fallback layer both retries the next connection and records the lock.
#[derive(Debug)]
pub struct UpstreamFailure {
    pub code: i32,
    pub message: String,
    pub body: Vec<u8>,
}

impl UpstreamFailure {
    pub fn new(code: i32, message: &str) -> Self {
        let body = serde_json::to_vec(&json!({
            "error": {
                "message": message,
                "type": "upstream_error",
                "code": code,
            }
        })).unwrap_or_else(|_| {
            br#"{"error":{"message":"upstream returned an unusable body","type":"upstream_error","code":502}}"#.to_vec()
        });
        Self {
            code,
            message: message.to_string(),
            body,
        }
    }

    pub fn code(&self) -> i32 {
        self.code
    }
    pub fn message(&self) -> &str {
        &self.message
    }
    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

impl std::fmt::Display for UpstreamFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "upstream failure {}: {}", self.code, self.message)
    }
}

impl std::error::Error for UpstreamFailure {}

/// NoCompletionInStream is the one wording for the failure every event-stream
/// fold shares.
pub fn no_completion_in_stream() -> &'static str {
    NO_COMPLETION_IN_STREAM
}

/// trim_ws removes leading and trailing ASCII whitespace from a byte slice.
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

/// LooksLikeSSE reports whether a body is an event stream rather than a single
/// JSON document. Only the leading field name decides: a JSON document starts
/// with `{`, so requiring an SSE prefix there cannot misfire on one.
pub fn looks_like_sse(body: &[u8]) -> bool {
    let trimmed = trim_ws(body);
    trimmed.starts_with(b"data:") || trimmed.starts_with(b"event:")
}

/// EmptyUpstreamError reports whether a body that arrived with HTTP 200
/// carries a completion the client can read. It returns None for a body that
/// does, and an UpstreamError for an empty body, a non-JSON body, a 200
/// error envelope, or a completion whose content is blank.
///
/// Callers must fold an event stream into a single document first; a stream
/// that is still SSE here is left to the caller.
pub fn empty_upstream_error(body: &[u8]) -> Option<UpstreamFailure> {
    let trimmed = trim_ws(body);
    if trimmed.is_empty() {
        return Some(UpstreamFailure::new(
            502,
            "upstream returned an empty body with status 200",
        ));
    }
    if looks_like_sse(trimmed) {
        return None;
    }
    if trimmed.first() != Some(&b'{') {
        return Some(UpstreamFailure::new(
            502,
            &format!(
                "upstream returned {} instead of a completion with status 200",
                describe_body_kind(trimmed)
            ),
        ));
    }

    let probe: CompletionProbe = match serde_json::from_slice(trimmed) {
        Ok(p) => p,
        Err(_) => {
            return Some(UpstreamFailure::new(
                502,
                "upstream returned an unparseable body with status 200",
            ));
        }
    };
    if let Some(msg) = error_envelope_message(&probe.error) {
        return Some(UpstreamFailure::new(
            error_envelope_status(&probe.error),
            &format!("upstream answered 200 with an error: {msg}"),
        ));
    }
    if let Some(reason) = missing_completion(&probe) {
        return Some(UpstreamFailure::new(
            502,
            &format!("upstream answered 200 without a completion: {reason}"),
        ));
    }
    None
}

/// completionProbe reads only the envelope fields that decide whether a
/// response carries an answer.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct CompletionProbe {
    pub error: Value,
    pub choices: Option<Value>,
    pub content: Option<Value>,
    pub output: Option<Value>,
    pub status: Option<String>,
    pub stop_reason: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ChoiceProbe {
    pub message: MessageProbe,
    pub delta: MessageProbe,
    pub text: String,
    pub finish_reason: String,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct MessageProbe {
    pub content: Option<Value>,
    pub tool_calls: Option<Value>,
    pub function_call: Option<Value>,
    pub reasoning_content: Option<Value>,
    pub reasoning: Option<Value>,
    pub refusal: Option<Value>,
}

/// missingCompletion names the specific gap in a 200 body, or None when it
/// carries a completion.
pub fn missing_completion(p: &CompletionProbe) -> Option<String> {
    if let Some(choices) = &p.choices {
        let choices_arr: Vec<ChoiceProbe> = match serde_json::from_value(choices.clone()) {
            Ok(c) => c,
            Err(_) => return None, // a shape this probe does not model: relay, do not guess
        };
        if choices_arr.is_empty() {
            return Some("choices is empty".to_string());
        }
        let c = &choices_arr[0];
        if !c.text.is_empty() {
            return None; // legacy completions carry the answer under text
        }
        if c.message.carries_answer() || c.delta.carries_answer() {
            return None;
        }
        if c.finish_reason == "length" {
            return None; // cut off by max_tokens: a short turn, not a missing one
        }
        return Some("the first choice carries no content, tool call or reasoning".to_string());
    }
    if let Some(content) = &p.content {
        if carries_value(content) {
            return None;
        }
        if p.stop_reason.as_deref() == Some("max_tokens") {
            return None;
        }
        return Some("content is empty".to_string());
    }
    if let Some(output) = &p.output {
        let output_arr: Vec<Value> = match serde_json::from_value(output.clone()) {
            Ok(o) => o,
            Err(_) => return None,
        };
        if output_arr.is_empty() && !terminal_output_status(p.status.as_deref()) {
            return Some("output is empty".to_string());
        }
        return None;
    }
    Some("no choices, content or output".to_string())
}

/// terminalOutputStatus reports a Responses status that ends the turn on its
/// own, so an empty output array under it is the answer rather than a gap.
pub fn terminal_output_status(status: Option<&str>) -> bool {
    matches!(
        status,
        Some("incomplete") | Some("failed") | Some("cancelled") | Some("cancelling")
    )
}

/// carriesValue reports whether a raw JSON value holds content rather than
/// null, an empty string, or an empty array/object.
pub fn carries_value(raw: &Value) -> bool {
    match raw {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        _ => true,
    }
}

/// errorEnvelopeMessage returns a human-readable message from an `error`
/// envelope, or None when there is none.
pub fn error_envelope_message(raw: &Value) -> Option<String> {
    let obj = raw.as_object()?;
    if let Some(msg) = obj.get("message").and_then(|v| v.as_str()) {
        if !msg.is_empty() {
            return Some(msg.to_string());
        }
    }
    if let Some(typ) = obj.get("type").and_then(|v| v.as_str()) {
        if !typ.is_empty() {
            return Some(typ.to_string());
        }
    }
    Some("error object".to_string())
}

/// errorEnvelopeStatus reads the status a `{"error":{...}}` envelope carries.
pub fn error_envelope_status(raw: &Value) -> i32 {
    let obj = match raw.as_object() {
        Some(o) => o,
        None => return 502,
    };
    if let Some(status) = obj.get("status") {
        if let Some(s) = status_from_value(status) {
            return s;
        }
    }
    502
}

/// statusFromValue accepts both the numeric form (`"status":429`) and the
/// string form (`"status":"429"`).
fn status_from_value(v: &Value) -> Option<i32> {
    match v {
        Value::Number(n) => {
            if let Some(status) = n.as_i64() {
                if (400..=599).contains(&status) {
                    return Some(status as i32);
                }
            }
            None
        }
        Value::String(s) => {
            if let Ok(status) = s.trim().parse::<i32>() {
                if (400..=599).contains(&status) {
                    return Some(status);
                }
            }
            None
        }
        _ => None,
    }
}

/// describeBodyKind names a non-JSON body for the log.
fn describe_body_kind(trimmed: &[u8]) -> String {
    let head: Vec<u8> = trimmed.iter().take(512).cloned().collect();
    let lower: String = head
        .iter()
        .map(|b| b.to_ascii_lowercase() as char)
        .collect();
    if lower.contains("<html") || lower.contains("<!doctype") {
        return "an HTML error page".to_string();
    }
    "a non-JSON body".to_string()
}

/// ZeroContentError is returned by the response path when a 2xx JSON body
/// carries zero usable content while the zero-content probe is armed.
#[derive(Debug)]
pub struct ZeroContentError {
    pub body: Vec<u8>,
}

impl ZeroContentError {
    pub fn new(body: Vec<u8>) -> Self {
        Self { body }
    }
}

impl std::fmt::Display for ZeroContentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "upstream returned HTTP 200 with zero usable content")
    }
}

impl std::error::Error for ZeroContentError {}

/// IsZeroContentResponse reports whether a 2xx JSON body carries no usable
/// content: no text, no tool call, no reasoning, and a finish that is not a
/// normal completion.
pub fn is_zero_content_response(body: &[u8]) -> bool {
    let trimmed = trim_ws(body);
    if trimmed.is_empty() || trimmed.first() != Some(&b'{') || looks_like_sse(trimmed) {
        return false;
    }

    let probe: serde_json::Value = match serde_json::from_slice(trimmed) {
        Ok(v) => v,
        Err(_) => return false,
    };

    // OpenAI chat format
    if let Some(choices) = probe.get("choices") {
        if choices.is_array() {
            let choice_arr = choices.as_array().unwrap();
            if choice_arr.is_empty() {
                return true;
            }
            let c = &choice_arr[0];
            // upstream: const msg = choice.message || choice.delta;
            // `||` tests truthiness, not presence
            let msg_raw =
                if probe_message_falls_through_to_delta(c.get("message").unwrap_or(&Value::Null)) {
                    c.get("delta").unwrap_or(&Value::Null)
                } else {
                    c.get("message").unwrap_or(&Value::Null)
                };

            let msg_obj = msg_raw.as_object().cloned().unwrap_or_default();
            let has_content = probe_has_content(msg_obj.get("content"));
            let has_tool_calls =
                probe_has_tool_calls(msg_obj.get("tool_calls"), msg_obj.get("function_call"));
            let has_reasoning = probe_has_reasoning(msg_obj.get("reasoning_content"));

            let mut finish = String::new();
            if let Some(fr) = c.get("finish_reason") {
                if let Some(fr_str) = fr.as_str() {
                    finish = fr_str.to_string();
                } else if let Some(fr_num) = fr.as_i64() {
                    finish = fr_num.to_string();
                }
            }
            let normal_finish = matches!(
                finish.as_str(),
                "stop" | "length" | "tool_calls" | "function_call"
            );

            if !has_content
                && !has_tool_calls
                && !has_reasoning
                && (!normal_finish || finish == "in_progress" || finish == "incomplete")
            {
                return true;
            }
        }
    }

    // Anthropic messages format
    if let Some(content) = probe.get("content") {
        if content.is_array() {
            let blocks = content.as_array().unwrap();
            let mut has_content = false;
            for b in blocks {
                let b_type = b.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let b_text = b.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let b_thinking = b.get("thinking").and_then(|v| v.as_str()).unwrap_or("");
                if (b_type == "text" && !b_text.trim().is_empty())
                    || b_type == "tool_use"
                    || (b_type == "thinking" && !b_thinking.trim().is_empty())
                {
                    has_content = true;
                    break;
                }
            }
            let stop_reason = probe
                .get("stop_reason")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !has_content
                && (stop_reason.is_empty()
                    || stop_reason == "in_progress"
                    || stop_reason == "incomplete")
            {
                return true;
            }
        }
    }

    false
}

/// probeMessageFallsThroughToDelta reports whether upstream's
/// `choice.message || choice.delta` reads delta for this message value.
fn probe_message_falls_through_to_delta(raw: &Value) -> bool {
    match raw {
        Value::Null => true,
        Value::Bool(false) => true,
        Value::Bool(true) => false,
        Value::String(s) => s.is_empty(),
        Value::Array(_) | Value::Object(_) => false,
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                f == 0.0
            } else {
                false
            }
        }
    }
}

fn probe_has_reasoning(raw: Option<&Value>) -> bool {
    match raw {
        Some(Value::String(s)) => !s.trim().is_empty(),
        _ => false,
    }
}

fn probe_has_content(raw: Option<&Value>) -> bool {
    match raw {
        None => false,
        Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        _ => false,
    }
}

fn probe_has_tool_calls(tool_calls: Option<&Value>, function_call: Option<&Value>) -> bool {
    if let Some(tc) = tool_calls {
        if let Some(arr) = tc.as_array() {
            if !arr.is_empty() {
                return true;
            }
        }
    }
    if let Some(fc) = function_call {
        if !fc.is_null() {
            return true;
        }
    }
    false
}

impl MessageProbe {
    fn carries_answer(&self) -> bool {
        carries_value(self.content.as_ref().unwrap_or(&Value::Null))
            || carries_value(self.tool_calls.as_ref().unwrap_or(&Value::Null))
            || carries_value(self.function_call.as_ref().unwrap_or(&Value::Null))
            || carries_value(self.reasoning_content.as_ref().unwrap_or(&Value::Null))
            || carries_value(self.reasoning.as_ref().unwrap_or(&Value::Null))
            || carries_value(self.refusal.as_ref().unwrap_or(&Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    #[test]
    fn test_is_zero_content_response_empty_choices() {
        assert!(is_zero_content_response(r#"{"choices":[]}"#.as_bytes()));
    }

    #[test]
    fn test_is_zero_content_response_blank_content_stop() {
        assert!(!is_zero_content_response(
            r#"{"choices":[{"message":{"content":""},"finish_reason":"stop"}]}"#.as_bytes()
        ));
    }

    #[test]
    fn test_is_zero_content_response_blank_content_length() {
        assert!(!is_zero_content_response(
            r#"{"choices":[{"message":{"content":""},"finish_reason":"length"}]}"#.as_bytes()
        ));
    }

    #[test]
    fn test_is_zero_content_response_in_progress() {
        assert!(is_zero_content_response(
            r#"{"choices":[{"message":{"content":""},"finish_reason":"in_progress"}]}"#.as_bytes()
        ));
    }

    #[test]
    fn test_is_zero_content_response_incomplete() {
        assert!(is_zero_content_response(
            r#"{"choices":[{"message":{"content":""},"finish_reason":"incomplete"}]}"#.as_bytes()
        ));
    }

    #[test]
    fn test_is_zero_content_response_no_finish_reason() {
        assert!(is_zero_content_response(
            r#"{"choices":[{"message":{"content":""}}]}"#.as_bytes()
        ));
    }

    #[test]
    fn test_is_zero_content_response_tool_calls() {
        assert!(!is_zero_content_response(r#"{"choices":[{"message":{"content":"","tool_calls":[{"id":"call_1","type":"function","function":{"name":"search"}}]},"finish_reason":"in_progress"}]}"#.as_bytes()));
    }

    #[test]
    fn test_is_zero_content_response_function_call() {
        assert!(!is_zero_content_response(r#"{"choices":[{"message":{"content":"","function_call":{"name":"search","arguments":"{}"}},"finish_reason":"in_progress"}]}"#.as_bytes()));
    }

    #[test]
    fn test_is_zero_content_response_reasoning_content() {
        assert!(!is_zero_content_response(r#"{"choices":[{"message":{"content":"","reasoning_content":"thought process"},"finish_reason":"in_progress"}]}"#.as_bytes()));
    }

    #[test]
    fn test_is_zero_content_response_content_present() {
        assert!(!is_zero_content_response(
            r#"{"choices":[{"message":{"content":"Hello world"},"finish_reason":"stop"}]}"#
                .as_bytes()
        ));
    }

    #[test]
    fn test_is_zero_content_response_anthropic_text_block() {
        assert!(!is_zero_content_response(
            r#"{"content":[{"type":"text","text":"hello"}],"stop_reason":"end_turn"}"#.as_bytes()
        ));
    }

    #[test]
    fn test_is_zero_content_response_anthropic_empty() {
        assert!(is_zero_content_response(r#"{"content":[]}"#.as_bytes()));
    }

    #[test]
    fn test_is_zero_content_response_anthropic_in_progress() {
        assert!(is_zero_content_response(
            r#"{"content":[],"stop_reason":"in_progress"}"#.as_bytes()
        ));
    }

    #[test]
    fn test_is_zero_content_response_non_json() {
        assert!(!is_zero_content_response(b"upstream error 500"));
    }

    #[test]
    fn test_is_zero_content_response_empty_body() {
        assert!(!is_zero_content_response(b""));
    }

    #[test]
    fn test_empty_upstream_error_empty_body() {
        let err = empty_upstream_error(b"");
        assert!(err.is_some());
        assert_eq!(err.unwrap().code, 502);
    }

    #[test]
    fn test_empty_upstream_error_sse_passthrough() {
        let err = empty_upstream_error(b"data: hello\n\n");
        assert!(err.is_none());
    }

    #[test]
    fn test_carries_value() {
        assert!(!carries_value(&Value::Null));
        assert!(!carries_value(&Value::String("".to_string())));
        assert!(carries_value(&Value::String("hello".to_string())));
        assert!(!carries_value(&Value::Array(vec![])));
        assert!(carries_value(&Value::Array(vec![Value::Null])));
        assert!(!carries_value(&Value::Object(Map::new())));
        assert!(carries_value(&Value::Object(
            serde_json::json!({"a": 1}).as_object().unwrap().clone()
        )));
    }

    #[test]
    fn test_error_envelope_status() {
        assert_eq!(error_envelope_status(&Value::Null), 502);
        assert_eq!(error_envelope_status(&json!({"status": 429})), 429);
        assert_eq!(error_envelope_status(&json!({"status": "429"})), 429);
        assert_eq!(error_envelope_status(&json!({"status": 200})), 502);
    }

    #[test]
    fn test_probe_message_falls_through_to_delta() {
        assert!(probe_message_falls_through_to_delta(&Value::Null));
        assert!(probe_message_falls_through_to_delta(&Value::Bool(false)));
        assert!(!probe_message_falls_through_to_delta(&Value::Bool(true)));
        assert!(probe_message_falls_through_to_delta(&Value::String(
            "".to_string()
        )));
        assert!(!probe_message_falls_through_to_delta(&Value::String(
            "hello".to_string()
        )));
        assert!(!probe_message_falls_through_to_delta(&Value::Array(vec![])));
        assert!(!probe_message_falls_through_to_delta(&Value::Object(
            Map::new()
        )));
        assert!(probe_message_falls_through_to_delta(&Value::Number(
            serde_json::Number::from(0)
        )));
        assert!(!probe_message_falls_through_to_delta(&Value::Number(
            serde_json::Number::from(1)
        )));
    }
}
