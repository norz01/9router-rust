//! The Rust port of `internal/errclass`.
//!
//! Classifies an upstream LLM error into a small, provider-agnostic taxonomy:
//! a Kind (what failed) and a Scope (the narrowest routing resource it
//! implicates).

use serde_json::Value;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Kind / Scope / Classification
// ---------------------------------------------------------------------------

/// Kind names what kind of upstream failure occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Kind(pub &'static str);

pub const KIND_AUTH: Kind = Kind("auth");
pub const KIND_RATE_LIMIT: Kind = Kind("rate_limit");
pub const KIND_QUOTA_EXHAUSTED: Kind = Kind("quota_exhausted");
pub const KIND_UPSTREAM: Kind = Kind("upstream");
pub const KIND_TIMEOUT: Kind = Kind("timeout");
pub const KIND_BAD_REQUEST: Kind = Kind("bad_request");
pub const KIND_CONTEXT_WINDOW: Kind = Kind("context_window");
pub const KIND_CONTENT_FILTER: Kind = Kind("content_filter");
pub const KIND_MODEL_UNAVAILABLE: Kind = Kind("model_unavailable");

/// Scope names the narrowest resource a failure implicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scope(pub &'static str);

pub const SCOPE_REQUEST: Scope = Scope("request");
pub const SCOPE_MODEL: Scope = Scope("model");
pub const SCOPE_ACCOUNT: Scope = Scope("account");
pub const SCOPE_PROVIDER: Scope = Scope("provider");

/// Classification is the outcome of classifying one upstream error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    pub kind: Kind,
    pub scope: Scope,
    pub status_code: i32,
    pub message: String,
}

impl Default for Classification {
    fn default() -> Self {
        Self {
            kind: Kind(""),
            scope: Scope(""),
            status_code: 0,
            message: String::new(),
        }
    }
}

/// EffectiveScope returns the failure scope, falling back to a conservative
/// default derived from the Kind when Scope was left empty.
impl Classification {
    pub fn effective_scope(&self) -> Scope {
        if !self.scope.0.is_empty() {
            return self.scope;
        }
        match self.kind.0 {
            "model_unavailable" | "context_window" => SCOPE_MODEL,
            "auth" | "rate_limit" | "quota_exhausted" => SCOPE_ACCOUNT,
            "upstream" | "timeout" => SCOPE_PROVIDER,
            _ => SCOPE_REQUEST,
        }
    }
}

// ---------------------------------------------------------------------------
// Phrase tables (lowercase, stored as &str so no per-call allocation)
// ---------------------------------------------------------------------------

const CONTEXT_WINDOW_PHRASES: &[&str] = &[
    "context_length_exceeded",
    "context length exceeded",
    "exceed context limit",
    "exceeds the context window",
    "exceeds context window",
    "this model's maximum context length is",
    "model's maximum context limit",
    "maximum context length",
    "is longer than the model's context length",
    "input tokens exceed the configured limit",
    "`inputs` tokens + `max_new_tokens` must be",
    "exceeds the available context size",
    "exceeds the maximum number of tokens allowed",
    "prompt is too long",
    "prompt: length",
    "input is too long",
    "too many input tokens",
    "too many tokens",
    "request payload size exceeds",
    "string too long. expected a string with maximum length",
    "input length and `max_tokens` exceed context limit",
];

const CONTEXT_WINDOW_EXCLUSIONS: &[&str] = &["string_above_max_length"];

const RATE_LIMIT_NOT_CONTEXT_PHRASES: &[&str] = &[
    "rate limit",
    "rate_limit",
    "per min",
    "per minute",
    "per second",
    "per hour",
];

const AUTH_PHRASES: &[&str] = &[
    "authentication failed",
    "authentication error",
    "invalid api key",
    "invalid api token",
    "invalid token",
    "incorrect api key",
    "unauthorized",
    "invalid x-api-key",
    "api key not valid",
    "invalid authentication",
];

const CONTENT_FILTER_PHRASES: &[&str] = &[
    "content_policy_violation",
    "content_filter_policy",
    "responsibleaipolicyviolation",
    "content management policy",
    "your task failed as a result of our safety system",
    "your request was rejected as a result of our safety system",
    "request was rejected as a result of the safety system",
    "violating our usage policy",
    "content filtering policy",
    "the response was blocked",
    "output blocked by content filtering policy",
    "blocked by content filter",
    "prohibited_content",
];

const RATE_LIMIT_WRAPPED_PHRASES: &[&str] = &[
    "resource exhausted",
    "resource_exhausted",
    "request too large",
    "service tier capacity exceeded",
    "quota exceeded",
];

// MaxRetryAfterHeader caps upstream Retry-After hints taken from headers.
pub const MAX_RETRY_AFTER_HEADER: Duration = Duration::from_secs(3600);

// ---------------------------------------------------------------------------
// containsAny
// ---------------------------------------------------------------------------

fn contains_any(lower: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| lower.contains(*p))
}

// ---------------------------------------------------------------------------
// LooksLike* body classifiers
// ---------------------------------------------------------------------------

/// LooksLikeContextWindow reports whether an error body describes a prompt that
/// does not fit the model's context window.
pub fn looks_like_context_window(body: &str) -> bool {
    if body.is_empty() {
        return false;
    }
    let s = body.to_lowercase();
    if contains_any(&s, CONTEXT_WINDOW_EXCLUSIONS) {
        return false;
    }
    if s.contains("invalid 'user'") && s.contains("string too long") {
        return false;
    }
    if contains_any(&s, RATE_LIMIT_NOT_CONTEXT_PHRASES) {
        return false;
    }
    if contains_any(&s, CONTEXT_WINDOW_PHRASES) {
        return true;
    }
    // Cerebras: "current length is N while limit is M"; HF: "maximum input
    // length is N tokens". These only read as overflow when both halves are
    // present.
    if s.contains("current length is") && s.contains("while limit is") {
        return true;
    }
    if s.contains("maximum input length is") && s.contains("tokens") {
        return true;
    }
    false
}

/// LooksLikeAuthError reports whether an error body describes rejected
/// credentials regardless of the HTTP status it came with.
pub fn looks_like_auth_error(body: &str) -> bool {
    if body.is_empty() {
        return false;
    }
    contains_any(&body.to_lowercase(), AUTH_PHRASES)
}

/// LooksLikeContentFilter reports whether an error body describes a
/// content-policy rejection rather than a transport or model condition.
pub fn looks_like_content_filter(body: &str) -> bool {
    if body.is_empty() {
        return false;
    }
    contains_any(&body.to_lowercase(), CONTENT_FILTER_PHRASES)
}

// ---------------------------------------------------------------------------
// statusFromCodeAndStatus / statusToCode
// ---------------------------------------------------------------------------

fn status_from_code_and_status(code: i32, status: &str) -> i32 {
    if code != 0 {
        return code;
    }
    let s = status.trim().to_uppercase();
    match s.as_str() {
        "RESOURCE_EXHAUSTED" => 429,
        "UNAVAILABLE" => 503,
        "DEADLINE_EXCEEDED" => 504,
        "PERMISSION_DENIED" | "UNAUTHENTICATED" => 403,
        "NOT_FOUND" => 404,
        "INVALID_ARGUMENT" | "FAILED_PRECONDITION" => 400,
        "INTERNAL" => 500,
        _ => 0,
    }
}

fn status_to_code(status: &str) -> i32 {
    let s = status.trim().to_uppercase();
    match s.as_str() {
        "RESOURCE_EXHAUSTED" => 429,
        "UNAVAILABLE" => 503,
        "DEADLINE_EXCEEDED" => 504,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// classifyType / classifyMessage / classifyStatus
// ---------------------------------------------------------------------------

fn classify_type(lower_type: &str) -> Option<(Kind, Scope, i32)> {
    match lower_type {
        "overloaded_error" => Some((KIND_UPSTREAM, SCOPE_PROVIDER, 529)),
        "rate_limit_error"
        | "rate_limit_exceeded"
        | "throttling_error"
        | "tokens"
        | "requests"
        | "insufficient_quota" => Some((KIND_RATE_LIMIT, SCOPE_ACCOUNT, 429)),
        "authentication_error" | "permission_error" | "invalid_api_key" => {
            Some((KIND_AUTH, SCOPE_ACCOUNT, 0))
        }
        "billing_error" => Some((KIND_QUOTA_EXHAUSTED, SCOPE_ACCOUNT, 0)),
        "not_found_error" | "model_not_found" => Some((KIND_MODEL_UNAVAILABLE, SCOPE_MODEL, 0)),
        "api_error" | "internal_server_error" | "server_error" | "service_unavailable_error" => {
            Some((KIND_UPSTREAM, SCOPE_PROVIDER, 500))
        }
        "timeout_error" => Some((KIND_TIMEOUT, SCOPE_PROVIDER, 0)),
        _ => None,
    }
}

fn classify_message(lower_msg: &str) -> Option<(Kind, Scope)> {
    if looks_like_context_window(lower_msg) {
        return Some((KIND_CONTEXT_WINDOW, SCOPE_MODEL));
    }
    if looks_like_content_filter(lower_msg) {
        return Some((KIND_CONTENT_FILTER, SCOPE_REQUEST));
    }
    if looks_like_auth_error(lower_msg) {
        return Some((KIND_AUTH, SCOPE_ACCOUNT));
    }
    if contains_any(
        lower_msg,
        &[
            "rate limit",
            "rate_limit",
            "tokens per min",
            "too many requests",
            "resource exhausted",
            "quota exceeded",
        ],
    ) {
        return Some((KIND_RATE_LIMIT, SCOPE_ACCOUNT));
    }
    if contains_any(
        lower_msg,
        &[
            "at capacity",
            "overloaded",
            "server_is_overloaded",
            "model_at_capacity",
        ],
    ) {
        return Some((KIND_UPSTREAM, SCOPE_PROVIDER));
    }
    if lower_msg.contains("model")
        && contains_any(
            lower_msg,
            &[
                "not supported",
                "not available",
                "not found",
                "does not exist",
            ],
        )
    {
        return Some((KIND_MODEL_UNAVAILABLE, SCOPE_MODEL));
    }
    None
}

fn classify_status(code: i32) -> (Kind, Scope) {
    match code {
        429 => (KIND_RATE_LIMIT, SCOPE_ACCOUNT),
        401 | 403 => (KIND_AUTH, SCOPE_ACCOUNT),
        402 => (KIND_QUOTA_EXHAUSTED, SCOPE_ACCOUNT),
        404 => (KIND_MODEL_UNAVAILABLE, SCOPE_MODEL),
        408 | 504 => (KIND_TIMEOUT, SCOPE_PROVIDER),
        400..=499 => (KIND_BAD_REQUEST, SCOPE_REQUEST),
        _ => (KIND_UPSTREAM, SCOPE_PROVIDER),
    }
}

// ---------------------------------------------------------------------------
// ClassifyDetail
// ---------------------------------------------------------------------------

/// ClassifyDetail maps a provider error type/code/status/message tuple to a
/// Classification the failover policy can act on.
///
/// Precedence is type, then message, then numeric status — the most precise
/// and least wording-dependent carrier wins.
pub fn classify_detail(err_type: &str, code: i32, status: &str, message: &str) -> Classification {
    let mut owned_message = message.to_string();
    if owned_message.is_empty() {
        owned_message = err_type.to_string();
    }
    let mut c = Classification {
        kind: Kind(""),
        scope: Scope(""),
        status_code: status_from_code_and_status(code, status),
        message: owned_message,
    };
    if let Some((kind, scope, type_status)) = classify_type(&err_type.to_lowercase()) {
        c.kind = kind;
        c.scope = scope;
        if c.status_code == 0 {
            c.status_code = type_status;
        }
        return c;
    }
    if let Some((kind, scope)) = classify_message(&message.to_lowercase()) {
        c.kind = kind;
        c.scope = scope;
        return c;
    }
    let (kind, scope) = classify_status(c.status_code);
    c.kind = kind;
    c.scope = scope;
    c
}

// ---------------------------------------------------------------------------
// stream_error_frame
// ---------------------------------------------------------------------------

/// StreamErrorFrame reports whether an SSE data payload is an in-band error
/// frame and, if so, returns its Classification.
pub fn stream_error_frame(payload: &[u8]) -> (Classification, bool) {
    let trimmed = std::str::from_utf8(payload).unwrap_or("").trim();
    if trimmed.len() < 8 || trimmed.as_bytes().first() != Some(&b'{') {
        return (Classification::default(), false);
    }
    if !trimmed.contains("\"error\"") {
        return (Classification::default(), false);
    }
    let env: Value = match serde_json::from_slice(trimmed.as_bytes()) {
        Ok(v) => v,
        Err(_) => return (Classification::default(), false),
    };
    let err_raw = match env.get("error") {
        Some(v) => v,
        None => return (Classification::default(), false),
    };
    if err_raw.is_null() {
        return (Classification::default(), false);
    }
    let env_type = env.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if !env_type.is_empty() && env_type != "error" {
        return (Classification::default(), false);
    }

    let (detail_type, detail_code, detail_status, detail_message) = match err_raw {
        Value::Object(obj) => {
            let detail_type = obj
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let detail_code = obj.get("code").and_then(code_to_int_value).unwrap_or(0);
            let detail_status = obj
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let detail_message = obj
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            (detail_type, detail_code, detail_status, detail_message)
        }
        Value::String(msg) => ("".to_string(), 0, "".to_string(), msg.to_string()),
        _ => return (Classification::default(), false),
    };

    if detail_message.is_empty() && detail_type.is_empty() {
        return (Classification::default(), false);
    }
    let c = classify_detail(&detail_type, detail_code, &detail_status, &detail_message);
    (c, true)
}

/// code_to_int reads a JSON code value that providers send as either a number
/// or a 3-digit numeric string. Anything else yields None.
fn code_to_int_value(v: &Value) -> Option<i32> {
    match v {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if f > 0.0 && f < 1000.0 {
                    return Some(f as i32);
                }
            }
            None
        }
        Value::String(s) => {
            let s = s.trim();
            if s.len() == 3 {
                let bytes = s.as_bytes();
                if bytes[0] >= b'1' && bytes[0] <= b'5' && s.bytes().all(|b| b.is_ascii_digit()) {
                    return s.parse::<i32>().ok();
                }
            }
            None
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// BodyErrorCode / codeToInt / smallInt / LooksLikeRateLimitWrapped
// ---------------------------------------------------------------------------

/// BodyErrorCode extracts a numeric status from common JSON error envelopes.
pub fn body_error_code(body: &[u8]) -> i32 {
    if body.is_empty() || body[0] != b'{' {
        return 0;
    }
    let env: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return 0,
    };
    if let Some(error_obj) = env.get("error").and_then(|v| v.as_object()) {
        if let Some(code_val) = error_obj.get("code") {
            if let Some(c) = code_to_int_value(code_val) {
                if c > 0 {
                    return c;
                }
            }
        }
        if let Some(status_val) = error_obj.get("status").and_then(|v| v.as_str()) {
            let c = status_to_code(status_val);
            if c > 0 {
                return c;
            }
        }
    }
    if let Some(code_val) = env.get("code") {
        if let Some(c) = code_to_int_value(code_val) {
            return c;
        }
    }
    0
}

/// LooksLikeRateLimitWrapped reports whether a response that is not a 429
/// actually carries a rate-limit signal.
pub fn looks_like_rate_limit_wrapped(body: &[u8]) -> bool {
    if body_error_code(body) == 429 {
        return true;
    }
    contains_any(
        &String::from_utf8_lossy(body).to_lowercase(),
        RATE_LIMIT_WRAPPED_PHRASES,
    )
}

/// CapRetryAfter clamps an upstream-suggested wait to MaxRetryAfterHeader.
pub fn cap_retry_after(d: Duration) -> Duration {
    if d > MAX_RETRY_AFTER_HEADER {
        return MAX_RETRY_AFTER_HEADER;
    }
    d
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_looks_like_context_window() {
        let positive_bodies = [
            r#"{"error":{"message":"This model's maximum context length is 128000 tokens. However, your messages resulted in 130000 tokens.","code":"context_length_exceeded"}}"#,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#,
            r#"{"error":{"code":400,"message":"The input token count (1200000) exceeds the maximum number of tokens allowed (1048576)."}}"#,
            "Input is too long for requested model.",
            r#"{"error":{"message":"current length is 300000 while limit is 200000"}}"#,
            r#"{"error":{"message":"maximum input length is 5120 tokens, but you requested 6000"}}"#,
        ];
        for body in positive_bodies {
            assert!(
                looks_like_context_window(body),
                "LooksLikeContextWindow({:?}) = false, want true",
                body
            );
        }

        let negative_bodies = [
            "Rate limit reached for gpt-5-codex: too many tokens per min. Limit 30000, Requested 31000.",
            r#"{"error":{"message":"Invalid 'user': string too long. Expected a string with maximum length 256"}}"#,
            r#"{"error":{"message":"string_above_max_length"}}"#,
            r#"{"error":{"message":"Incorrect API key provided"}}"#,
            "",
        ];
        for body in negative_bodies {
            assert!(
                !looks_like_context_window(body),
                "LooksLikeContextWindow({:?}) = true, want false",
                body
            );
        }
    }

    #[test]
    fn test_looks_like_auth_error() {
        let positive_bodies = [
            r#"{"errors":[{"code":9106,"message":"Authentication failed"}]}"#,
            r#"{"error":"invalid api key"}"#,
            "Incorrect API key provided",
            r#"{"error":{"message":"Invalid x-api-key"}}"#,
            r#"{"error":{"message":"Authorization: invalid token"}}"#,
        ];
        for body in positive_bodies {
            assert!(
                looks_like_auth_error(body),
                "LooksLikeAuthError({:?}) = false, want true",
                body
            );
        }

        let negative_bodies = [r#"{"error":{"message":"internal server error"}}"#, ""];
        for body in negative_bodies {
            assert!(
                !looks_like_auth_error(body),
                "LooksLikeAuthError({:?}) = true, want false",
                body
            );
        }
    }

    #[test]
    fn test_looks_like_content_filter() {
        let positive_bodies = [
            r#"{"error":{"code":"content_policy_violation","message":"Your request was rejected"}}"#,
            "The response was filtered due to the prompt triggering Azure OpenAI's content management policy.",
            r#"{"error":{"message":"The response was blocked"}}"#,
        ];
        for body in positive_bodies {
            assert!(
                looks_like_content_filter(body),
                "LooksLikeContentFilter({:?}) = false, want true",
                body
            );
        }

        let negative_bodies = [r#"{"error":{"message":"model not found"}}"#, ""];
        for body in negative_bodies {
            assert!(
                !looks_like_content_filter(body),
                "LooksLikeContentFilter({:?}) = true, want false",
                body
            );
        }
    }

    #[test]
    fn test_body_error_code() {
        let cases = [
            (
                "gemini resource exhausted",
                r#"{"error":{"code":429,"message":"Resource exhausted","status":"RESOURCE_EXHAUSTED"}}"#,
                429,
            ),
            (
                "string code 429",
                r#"{"error":{"code":"429","message":"x"}}"#,
                429,
            ),
            (
                "status resource exhausted",
                r#"{"error":{"status":"RESOURCE_EXHAUSTED","message":"x"}}"#,
                429,
            ),
            (
                "status unavailable",
                r#"{"error":{"status":"UNAVAILABLE"}}"#,
                503,
            ),
            (
                "status deadline exceeded",
                r#"{"error":{"status":"DEADLINE_EXCEEDED"}}"#,
                504,
            ),
            ("top-level code 503", r#"{"code":503}"#, 503),
            (
                "non-numeric code",
                r#"{"error":{"code":"insufficient_quota"}}"#,
                0,
            ),
            ("out-of-range number", r#"{"error":{"code":6000}}"#, 0),
            ("not json", "not json", 0),
            ("empty", "", 0),
        ];
        for (name, body, want) in cases {
            let got = body_error_code(body.as_bytes());
            assert_eq!(
                got, want,
                "BodyErrorCode({:?}) = {}, want {} ({})",
                body, got, want, name
            );
        }
    }

    #[test]
    fn test_looks_like_rate_limit_wrapped() {
        let positive_bodies = [
            r#"{"error":{"code":429,"message":"Resource exhausted"}}"#,
            r#"{"error":{"message":"Request too large for gpt-4o on tokens per min (TPM)"}}"#,
            r#"{"error":{"message":"service tier capacity exceeded"}}"#,
            r#"{"error":{"message":"quota exceeded"}}"#,
            r#"{"error":{"status":"RESOURCE_EXHAUSTED"}}"#,
        ];
        for body in positive_bodies {
            assert!(
                looks_like_rate_limit_wrapped(body.as_bytes()),
                "LooksLikeRateLimitWrapped({:?}) = false, want true",
                body
            );
        }

        let negative_bodies = [
            r#"{"error":{"message":"internal error"}}"#,
            r#"{"error":{"message":"not found"}}"#,
        ];
        for body in negative_bodies {
            assert!(
                !looks_like_rate_limit_wrapped(body.as_bytes()),
                "LooksLikeRateLimitWrapped({:?}) = true, want false",
                body
            );
        }
    }

    #[test]
    fn test_cap_retry_after() {
        let cases = [
            ("short wait unchanged", 30.0_f64, 30.0_f64),
            ("exactly the cap unchanged", 3600.0_f64, 3600.0_f64),
            ("above the cap clamped to the cap", 86400.0_f64, 3600.0_f64),
            ("zero unchanged", 0.0_f64, 0.0_f64),
        ];
        for (name, in_secs, want_secs) in cases {
            let in_d = Duration::from_secs_f64(in_secs);
            let want_d = Duration::from_secs_f64(want_secs);
            let got = cap_retry_after(in_d);
            assert_eq!(
                got, want_d,
                "CapRetryAfter({}) = {:?}, want {:?} ({})",
                in_secs, got, want_d, name
            );
        }
    }

    #[test]
    fn test_stream_error_frame() {
        let cases = [
            (
                "anthropic overloaded",
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
                KIND_UPSTREAM,
                SCOPE_PROVIDER,
                529,
            ),
            (
                "anthropic rate limit",
                r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
                KIND_RATE_LIMIT,
                SCOPE_ACCOUNT,
                429,
            ),
            (
                "openai code 429",
                r#"{"error":{"message":"Rate limit reached","type":"tokens","code":"429"}}"#,
                KIND_RATE_LIMIT,
                SCOPE_ACCOUNT,
                429,
            ),
            (
                "openai context",
                r#"{"error":{"message":"This model's maximum context length is 8192 tokens","type":"invalid_request_error","code":"context_length_exceeded"}}"#,
                KIND_CONTEXT_WINDOW,
                SCOPE_MODEL,
                0,
            ),
            (
                "gemini resource exhausted",
                r#"{"error":{"code":429,"message":"Resource has been exhausted","status":"RESOURCE_EXHAUSTED"}}"#,
                KIND_RATE_LIMIT,
                SCOPE_ACCOUNT,
                429,
            ),
            (
                "gemini unavailable",
                r#"{"error":{"code":503,"message":"The model is overloaded.","status":"UNAVAILABLE"}}"#,
                KIND_UPSTREAM,
                SCOPE_PROVIDER,
                503,
            ),
            (
                "string error model gone",
                r#"{"error":"model not found: foo"}"#,
                KIND_MODEL_UNAVAILABLE,
                SCOPE_MODEL,
                0,
            ),
            (
                "auth",
                r#"{"error":{"message":"invalid x-api-key","type":"authentication_error"}}"#,
                KIND_AUTH,
                SCOPE_ACCOUNT,
                0,
            ),
            (
                "auth message only, no type or status",
                r#"{"error":{"message":"Invalid API key provided."}}"#,
                KIND_AUTH,
                SCOPE_ACCOUNT,
                0,
            ),
            (
                "content filter",
                r#"{"error":{"message":"Your request was rejected as a result of our safety system"}}"#,
                KIND_CONTENT_FILTER,
                SCOPE_REQUEST,
                0,
            ),
        ];
        for (name, payload, want_kind, want_scope, want_status) in cases {
            let (c, ok) = stream_error_frame(payload.as_bytes());
            assert!(
                ok,
                "StreamErrorFrame({:?}) = not-found, want a classification",
                payload
            );
            assert_eq!(
                c.kind, want_kind,
                "Kind = {:?}, want {:?} ({})",
                c.kind, want_kind, name
            );
            assert_eq!(
                c.effective_scope(),
                want_scope,
                "Scope = {:?}, want {:?} ({})",
                c.effective_scope(),
                want_scope,
                name
            );
            assert_eq!(
                c.status_code, want_status,
                "StatusCode = {}, want {} ({})",
                c.status_code, want_status, name
            );
        }

        let not_error_payloads = [
            r#"{"choices":[{"delta":{"content":"no error here"}}]}"#,
            r#"{"type":"message_start","message":{"usage":{"input_tokens":1}}}"#,
            r#"{"error":null,"choices":[]}"#,
            r#"{"type":"response.failed","error":{"message":"handled by its codec"}}"#,
            "[DONE]",
            "",
            "{}",
        ];
        for payload in not_error_payloads {
            let (_, ok) = stream_error_frame(payload.as_bytes());
            assert!(
                !ok,
                "StreamErrorFrame({:?}) = found, want not-found",
                payload
            );
        }
    }

    #[test]
    fn test_classify_detail_precedence() {
        let cases = [
            (
                "type beats message",
                "rate_limit_error",
                503,
                "",
                "model not found",
                KIND_RATE_LIMIT,
                SCOPE_ACCOUNT,
                503,
            ),
            (
                "overloaded type carries no code gets 529",
                "overloaded_error",
                0,
                "",
                "",
                KIND_UPSTREAM,
                SCOPE_PROVIDER,
                529,
            ),
            (
                "message beats status",
                "",
                400,
                "",
                "your request was rejected as a result of our safety system",
                KIND_CONTENT_FILTER,
                SCOPE_REQUEST,
                400,
            ),
            (
                "context window message beats 400",
                "",
                400,
                "",
                "prompt is too long",
                KIND_CONTEXT_WINDOW,
                SCOPE_MODEL,
                400,
            ),
            (
                "auth message only, no type or status",
                "",
                0,
                "",
                "Invalid API key provided.",
                KIND_AUTH,
                SCOPE_ACCOUNT,
                0,
            ),
            (
                "auth message beats a misfiring 429",
                "",
                429,
                "",
                "invalid api key",
                KIND_AUTH,
                SCOPE_ACCOUNT,
                429,
            ),
            (
                "status-only 429",
                "",
                429,
                "",
                "",
                KIND_RATE_LIMIT,
                SCOPE_ACCOUNT,
                429,
            ),
            (
                "status-only 404",
                "",
                404,
                "",
                "",
                KIND_MODEL_UNAVAILABLE,
                SCOPE_MODEL,
                404,
            ),
            (
                "status-only 504",
                "",
                504,
                "",
                "",
                KIND_TIMEOUT,
                SCOPE_PROVIDER,
                504,
            ),
            (
                "status-only 400",
                "",
                400,
                "",
                "",
                KIND_BAD_REQUEST,
                SCOPE_REQUEST,
                400,
            ),
            (
                "status-only 503",
                "",
                503,
                "",
                "",
                KIND_UPSTREAM,
                SCOPE_PROVIDER,
                503,
            ),
            (
                "resource exhausted status to 429",
                "",
                0,
                "RESOURCE_EXHAUSTED",
                "",
                KIND_RATE_LIMIT,
                SCOPE_ACCOUNT,
                429,
            ),
            (
                "unknown 5xx is upstream",
                "",
                500,
                "",
                "",
                KIND_UPSTREAM,
                SCOPE_PROVIDER,
                500,
            ),
            (
                "type beats message and status",
                "billing_error",
                429,
                "RESOURCE_EXHAUSTED",
                "rate limit reached",
                KIND_QUOTA_EXHAUSTED,
                SCOPE_ACCOUNT,
                429,
            ),
        ];
        for (name, type_arg, code, status, message, want_kind, want_scope, want_status) in cases {
            let c = classify_detail(type_arg, code, status, message);
            assert_eq!(
                c.kind, want_kind,
                "Kind = {:?}, want {:?} ({})",
                c.kind, want_kind, name
            );
            assert_eq!(
                c.effective_scope(),
                want_scope,
                "Scope = {:?}, want {:?} ({})",
                c.effective_scope(),
                want_scope,
                name
            );
            assert_eq!(
                c.status_code, want_status,
                "StatusCode = {}, want {} ({})",
                c.status_code, want_status, name
            );
        }
    }

    #[test]
    fn test_effective_scope_defaults() {
        let cases = [
            (KIND_MODEL_UNAVAILABLE, SCOPE_MODEL),
            (KIND_CONTEXT_WINDOW, SCOPE_MODEL),
            (KIND_AUTH, SCOPE_ACCOUNT),
            (KIND_RATE_LIMIT, SCOPE_ACCOUNT),
            (KIND_QUOTA_EXHAUSTED, SCOPE_ACCOUNT),
            (KIND_UPSTREAM, SCOPE_PROVIDER),
            (KIND_TIMEOUT, SCOPE_PROVIDER),
            (KIND_BAD_REQUEST, SCOPE_REQUEST),
            (KIND_CONTENT_FILTER, SCOPE_REQUEST),
            (Kind(""), SCOPE_REQUEST),
        ];
        for (kind, want) in cases {
            let got = Classification {
                kind,
                scope: Scope(""),
                status_code: 0,
                message: String::new(),
            }
            .effective_scope();
            assert_eq!(
                got, want,
                "EffectiveScope({:?}) = {:?}, want {:?}",
                kind.0, got.0, want.0
            );
        }
        // An explicit Scope always wins over the derived default.
        let c = Classification {
            kind: KIND_AUTH,
            scope: SCOPE_MODEL,
            status_code: 0,
            message: String::new(),
        };
        assert_eq!(
            c.effective_scope(),
            SCOPE_MODEL,
            "explicit Scope = {:?}, want {:?}",
            c.effective_scope().0,
            SCOPE_MODEL.0
        );
    }
}
