//! Error classification for upstream LLM failures.
//! Port of `internal/errclass/`: `errclass.go`, `classify.go`, `kinds.go`,
//! `bodycode.go`.
//!
//! Deterministic string and JSON-body matching — no I/O, no cgo, standard library
//! only (serde_json for JSON parsing).

use serde_json::Value;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Kinds and scopes
// ---------------------------------------------------------------------------

/// Kind names what kind of upstream failure occurred.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Scope(pub &'static str);

pub const SCOPE_REQUEST: Scope = Scope("request");
pub const SCOPE_MODEL: Scope = Scope("model");
pub const SCOPE_ACCOUNT: Scope = Scope("account");
pub const SCOPE_PROVIDER: Scope = Scope("provider");

/// Classification is the outcome of classifying one upstream error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Classification {
    pub kind: Kind,
    pub scope: Scope,
    pub status_code: i32,
    pub message: String,
}

impl Classification {
    pub fn effective_scope(&self) -> Scope {
        if !self.scope.0.is_empty() {
            return self.scope.clone();
        }
        match self.kind.0 {
            "model_unavailable" | "context_window" => SCOPE_MODEL.clone(),
            "auth" | "rate_limit" | "quota_exhausted" => SCOPE_ACCOUNT.clone(),
            "upstream" | "timeout" => SCOPE_PROVIDER.clone(),
            _ => SCOPE_REQUEST.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Context window detection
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

fn contains_any(lower: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| lower.contains(*p))
}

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
    // present, so the compound check avoids a bare mention of either clause.
    if s.contains("current length is") && s.contains("while limit is") {
        return true;
    }
    if s.contains("maximum input length is") && s.contains("tokens") {
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Auth detection
// ---------------------------------------------------------------------------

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

pub fn looks_like_auth_error(body: &str) -> bool {
    if body.is_empty() {
        return false;
    }
    contains_any(&body.to_lowercase(), AUTH_PHRASES)
}

// ---------------------------------------------------------------------------
// Content filter detection
// ---------------------------------------------------------------------------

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

pub fn looks_like_content_filter(body: &str) -> bool {
    if body.is_empty() {
        return false;
    }
    contains_any(&body.to_lowercase(), CONTENT_FILTER_PHRASES)
}

// ---------------------------------------------------------------------------
// Classification
// ---------------------------------------------------------------------------

fn status_from_code_and_status(code: i32, status: &str) -> i32 {
    if code != 0 {
        return code;
    }
    match strings::to_upper_trim(status).as_str() {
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

fn classify_type(lower_type: &str) -> (Kind, Scope, i32, bool) {
    match lower_type {
        "overloaded_error" => (KIND_UPSTREAM, SCOPE_PROVIDER, 529, true),
        "rate_limit_error"
        | "rate_limit_exceeded"
        | "throttling_error"
        | "tokens"
        | "requests"
        | "insufficient_quota" => (KIND_RATE_LIMIT, SCOPE_ACCOUNT, 429, true),
        "authentication_error" | "permission_error" | "invalid_api_key" => {
            (KIND_AUTH, SCOPE_ACCOUNT, 0, true)
        }
        "billing_error" => (KIND_QUOTA_EXHAUSTED, SCOPE_ACCOUNT, 0, true),
        "not_found_error" | "model_not_found" => (KIND_MODEL_UNAVAILABLE, SCOPE_MODEL, 0, true),
        "api_error" | "internal_server_error" | "server_error" | "service_unavailable_error" => {
            (KIND_UPSTREAM, SCOPE_PROVIDER, 500, true)
        }
        "timeout_error" => (KIND_TIMEOUT, SCOPE_PROVIDER, 0, true),
        _ => (KIND_UPSTREAM, SCOPE_PROVIDER, 0, false),
    }
}

const CREDITS_EXHAUSTED_PHRASES: &[&str] = &[
    "insufficient_quota",
    "billing_hard_limit_reached",
    "exceeded your current quota",
    "exceeded your current usage quota",
    "credit_balance_too_low",
    "credit_balance_exhausted",
    "your credit balance is too low",
    "credit balance is too low",
    "credits exhausted",
    "credit exhausted",
    "exhausted all your credits",
    "out of credits",
    "out of funds",
    "insufficient_user_quota",
    "insufficient balance",
    "insufficient_balance",
    "insufficient credit",
    "insufficient credit balance",
    "insufficient points",
    "insufficient_points",
    "no remaining credits",
    "payment required",
    "quota exceeded",
    "insufficient quota",
    "exceeded quota",
    "exceed quota",
    "monthly limit",
    "monthly quota",
    "per month limit",
    "per-month limit",
    "frequency limit",
    "free allowance",
    "billing cap",
    "balance=0",
    "individual quota reached",
    "enable overages",
    "billing required",
    "tier has been exhausted",
    "free tier of the model has been exhausted",
    "hard limit",
    "plan limit",
    "余额不足",
    "无可用资源包",
];

fn looks_like_credits_exhausted(body: &str) -> bool {
    contains_any(&body.to_lowercase(), CREDITS_EXHAUSTED_PHRASES)
}

fn classify_message(
    lower_msg: &str,
    quota_reads_as_exhausted: bool,
    credit_code_admitted: bool,
) -> (Kind, Scope, bool) {
    if looks_like_context_window(lower_msg) {
        return (KIND_CONTEXT_WINDOW, SCOPE_MODEL, true);
    }
    if looks_like_content_filter(lower_msg) {
        return (KIND_CONTENT_FILTER, SCOPE_REQUEST, true);
    }
    if looks_like_auth_error(lower_msg) {
        return (KIND_AUTH, SCOPE_ACCOUNT, true);
    }
    if credit_code_admitted || (quota_reads_as_exhausted && looks_like_credits_exhausted(lower_msg))
    {
        return (KIND_QUOTA_EXHAUSTED, SCOPE_ACCOUNT, true);
    }
    if contains_any(
        lower_msg,
        &[
            "rate limit",
            "rate_limit",
            "tokens per min",
            "too many requests",
            "resource exhausted",
        ],
    ) {
        return (KIND_RATE_LIMIT, SCOPE_ACCOUNT, true);
    }
    if contains_any(
        lower_msg,
        &[
            "quota exceeded",
            "insufficient quota",
            "exceeded your current quota",
        ],
    ) {
        // Quota wording whose credit reading was not admitted at this status
        // (a 400 whose only evidence is this prose): it is request text, so
        // leave the verdict to the numeric status.
        return (KIND_UPSTREAM, SCOPE_PROVIDER, false);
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
        return (KIND_UPSTREAM, SCOPE_PROVIDER, true);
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
        return (KIND_MODEL_UNAVAILABLE, SCOPE_MODEL, true);
    }
    if lower_msg.contains("degraded") {
        return (KIND_MODEL_UNAVAILABLE, SCOPE_MODEL, true);
    }
    (KIND_UPSTREAM, SCOPE_PROVIDER, false)
}

fn classify_status(code: i32) -> (Kind, Scope) {
    match code {
        429 => (KIND_RATE_LIMIT, SCOPE_ACCOUNT),
        401 | 403 => (KIND_AUTH, SCOPE_ACCOUNT),
        402 => (KIND_QUOTA_EXHAUSTED, SCOPE_ACCOUNT),
        404 => (KIND_MODEL_UNAVAILABLE, SCOPE_MODEL),
        408 | 504 => (KIND_TIMEOUT, SCOPE_PROVIDER),
        code if (400..500).contains(&code) => (KIND_BAD_REQUEST, SCOPE_REQUEST),
        _ => (KIND_UPSTREAM, SCOPE_PROVIDER),
    }
}

/// ClassifyDetail maps a provider error type/code/status/message tuple to a
/// Classification the failover policy can act on.
pub fn classify_detail(err_type: &str, code: i32, status: &str, message: &str) -> Classification {
    let mut c = Classification {
        kind: KIND_UPSTREAM,
        scope: SCOPE_PROVIDER,
        status_code: status_from_code_and_status(code, status),
        message: if message.is_empty() {
            err_type.to_string()
        } else {
            message.to_string()
        },
    };

    if let (kind, scope, type_status, true) = classify_type(&err_type.to_lowercase()) {
        c.kind = kind;
        c.scope = scope;
        if c.status_code == 0 {
            c.status_code = type_status;
        }
        return c;
    }

    // On a 400 a structured credit code is the only admitted verdict: the code is
    // the upstream's own word, while prose alone is a request rejection whose text
    // can be the caller's echo (creditsExhaustedForStatus).
    let code_admitted = looks_like_credit_error_code_string(&c.message)
        || credits_exhausted_for_status(c.status_code, &c.message, None);
    if let (kind, scope, true) =
        classify_message(&c.message.to_lowercase(), code_admitted, code_admitted)
    {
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
// Stream error frame
// ---------------------------------------------------------------------------

pub fn stream_error_frame(payload: &[u8]) -> (Classification, bool) {
    let trimmed = match std::str::from_utf8(payload) {
        Ok(s) => s.trim(),
        Err(_) => return (Classification::default(), false),
    };
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return (Classification::default(), false);
    }
    if !trimmed.contains("\"error\"") {
        return (Classification::default(), false);
    }
    let env: Value = match serde_json::from_str(trimmed) {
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
    let env_type = env.get("type").and_then(Value::as_str).unwrap_or("");
    if !env_type.is_empty() && env_type != "error" {
        return (Classification::default(), false);
    }

    let detail_type: String;
    let detail_message: String;
    let detail_code: Option<Value>;
    let detail_status: String;

    match err_raw {
        Value::Object(obj) => {
            detail_type = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            detail_message = obj
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            detail_code = obj.get("code").cloned();
            detail_status = obj
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
        }
        Value::String(s) => {
            if s.is_empty() {
                return (Classification::default(), false);
            }
            detail_type = String::new();
            detail_message = s.clone();
            detail_code = None;
            detail_status = String::new();
        }
        _ => return (Classification::default(), false),
    }

    if detail_message.is_empty() && detail_type.is_empty() {
        return (Classification::default(), false);
    }

    let code_int = code_to_int(detail_code.as_ref());
    (
        classify_detail(&detail_type, code_int, &detail_status, &detail_message),
        true,
    )
}

fn code_to_int(v: Option<&Value>) -> i32 {
    let Some(v) = v else { return 0 };
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64()
                && (0..1000).contains(&i)
            {
                return i as i32;
            }
            if let Some(f) = n.as_f64()
                && (0.0..1000.0).contains(&f)
            {
                return f as i32;
            }
            0
        }
        Value::String(s) => {
            let s = s.trim();
            if s.len() == 3 && (b'1'..=b'5').contains(&s.as_bytes()[0]) && s.parse::<i32>().is_ok()
            {
                return s.parse::<i32>().unwrap();
            }
            0
        }
        _ => 0,
    }
}

fn status_to_code(status: &str) -> i32 {
    match strings::to_upper_trim(status).as_str() {
        "RESOURCE_EXHAUSTED" => 429,
        "UNAVAILABLE" => 503,
        "DEADLINE_EXCEEDED" => 504,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Body error code
// ---------------------------------------------------------------------------

pub fn body_error_code(body: &[u8]) -> i32 {
    if body.is_empty() || body[0] != b'{' {
        return 0;
    }
    let env: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return 0,
    };
    if let Some(error) = env.get("error") {
        if let Some(code) = error.get("code") {
            let c = code_to_int(Some(code));
            if c > 0 {
                return c;
            }
        }
        if let Some(status) = error.get("status").and_then(Value::as_str) {
            let c = status_to_code(status);
            if c > 0 {
                return c;
            }
        }
    }
    code_to_int(env.get("code"))
}

const RATE_LIMIT_WRAPPED_PHRASES: &[&str] = &[
    "resource exhausted",
    "resource_exhausted",
    "request too large",
    "service tier capacity exceeded",
    "quota exceeded",
];

pub fn looks_like_rate_limit_wrapped(body: &[u8]) -> bool {
    if body_error_code(body) == 429 {
        return true;
    }
    let s = String::from_utf8_lossy(body).to_lowercase();
    contains_any(&s, RATE_LIMIT_WRAPPED_PHRASES)
}

pub fn looks_like_credits_exhausted_public(body: &str) -> bool {
    looks_like_credits_exhausted(body)
}

pub fn looks_like_credit_error_code(body: &[u8]) -> bool {
    let body = match std::str::from_utf8(body) {
        Ok(s) => s.trim(),
        Err(_) => return false,
    };
    if body.is_empty() || !body.starts_with('{') {
        return false;
    }
    let env: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let top_code = env.get("code");
    let error_code = env.get("error").and_then(|e| e.get("code"));
    is_credit_error_code(top_code) || is_credit_error_code(error_code)
}

fn is_credit_error_code(v: Option<&Value>) -> bool {
    let Some(Value::String(s)) = v else {
        return false;
    };
    looks_like_credit_error_code_string(s)
}

pub fn looks_like_credit_error_code_string(code: &str) -> bool {
    matches!(
        code.to_lowercase().trim(),
        "insufficient_user_quota"
            | "insufficient_quota"
            | "insufficient_balance"
            | "billing_hard_limit_reached"
            | "credit_balance_too_low"
            | "credit_balance_exhausted"
            | "insufficient_points"
    )
}

pub fn credits_exhausted_for_status(status: i32, body: &str, structured: Option<&[u8]>) -> bool {
    if status == 400 {
        return looks_like_credit_error_code(body.as_bytes())
            || structured
                .map(looks_like_credit_error_code)
                .unwrap_or(false);
    }
    looks_like_credits_exhausted(body)
}

// ---------------------------------------------------------------------------
// Retry-After
// ---------------------------------------------------------------------------

pub const MAX_RETRY_AFTER_HEADER: Duration = Duration::from_secs(60 * 60);

pub fn cap_retry_after(d: Duration) -> Duration {
    if d > MAX_RETRY_AFTER_HEADER {
        return MAX_RETRY_AFTER_HEADER;
    }
    d
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

mod strings {
    pub fn to_upper_trim(s: &str) -> String {
        s.trim().to_uppercase()
    }
}

impl Default for Classification {
    fn default() -> Self {
        Classification {
            kind: KIND_UPSTREAM,
            scope: SCOPE_PROVIDER,
            status_code: 0,
            message: String::new(),
        }
    }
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
                "LooksLikeContextWindow({body:?}) = false, want true"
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
                "LooksLikeContextWindow({body:?}) = true, want false"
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
                "LooksLikeAuthError({body:?}) = false, want true"
            );
        }

        let negative_bodies = [r#"{"error":{"message":"internal server error"}}"#, ""];
        for body in negative_bodies {
            assert!(
                !looks_like_auth_error(body),
                "LooksLikeAuthError({body:?}) = true, want false"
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
                "LooksLikeContentFilter({body:?}) = false, want true"
            );
        }

        let negative_bodies = [r#"{"error":{"message":"model not found"}}"#, ""];
        for body in negative_bodies {
            assert!(
                !looks_like_content_filter(body),
                "LooksLikeContentFilter({body:?}) = true, want false"
            );
        }
    }

    #[test]
    fn test_status_from_code_and_status() {
        assert_eq!(status_from_code_and_status(0, "RESOURCE_EXHAUSTED"), 429);
        assert_eq!(status_from_code_and_status(0, "UNAVAILABLE"), 503);
        assert_eq!(status_from_code_and_status(0, "DEADLINE_EXCEEDED"), 504);
        assert_eq!(status_from_code_and_status(0, "PERMISSION_DENIED"), 403);
        assert_eq!(status_from_code_and_status(0, "UNAUTHENTICATED"), 403);
        assert_eq!(status_from_code_and_status(0, "NOT_FOUND"), 404);
        assert_eq!(status_from_code_and_status(0, "INVALID_ARGUMENT"), 400);
        assert_eq!(status_from_code_and_status(0, "FAILED_PRECONDITION"), 400);
        assert_eq!(status_from_code_and_status(0, "INTERNAL"), 500);
        assert_eq!(status_from_code_and_status(0, "UNKNOWN"), 0);
        // code takes precedence
        assert_eq!(status_from_code_and_status(500, "RESOURCE_EXHAUSTED"), 500);
    }

    #[test]
    fn test_classify_type() {
        assert_eq!(
            classify_type("overloaded_error"),
            (KIND_UPSTREAM, SCOPE_PROVIDER, 529, true)
        );
        assert_eq!(
            classify_type("rate_limit_error"),
            (KIND_RATE_LIMIT, SCOPE_ACCOUNT, 429, true)
        );
        assert_eq!(
            classify_type("authentication_error"),
            (KIND_AUTH, SCOPE_ACCOUNT, 0, true)
        );
        assert_eq!(
            classify_type("billing_error"),
            (KIND_QUOTA_EXHAUSTED, SCOPE_ACCOUNT, 0, true)
        );
        assert_eq!(
            classify_type("not_found_error"),
            (KIND_MODEL_UNAVAILABLE, SCOPE_MODEL, 0, true)
        );
        assert_eq!(
            classify_type("api_error"),
            (KIND_UPSTREAM, SCOPE_PROVIDER, 500, true)
        );
        assert_eq!(
            classify_type("timeout_error"),
            (KIND_TIMEOUT, SCOPE_PROVIDER, 0, true)
        );
        assert_eq!(
            classify_type("unknown_type"),
            (KIND_UPSTREAM, SCOPE_PROVIDER, 0, false)
        );
    }

    #[test]
    fn test_classify_status() {
        assert_eq!(classify_status(429), (KIND_RATE_LIMIT, SCOPE_ACCOUNT));
        assert_eq!(classify_status(401), (KIND_AUTH, SCOPE_ACCOUNT));
        assert_eq!(classify_status(403), (KIND_AUTH, SCOPE_ACCOUNT));
        assert_eq!(classify_status(402), (KIND_QUOTA_EXHAUSTED, SCOPE_ACCOUNT));
        assert_eq!(classify_status(404), (KIND_MODEL_UNAVAILABLE, SCOPE_MODEL));
        assert_eq!(classify_status(408), (KIND_TIMEOUT, SCOPE_PROVIDER));
        assert_eq!(classify_status(504), (KIND_TIMEOUT, SCOPE_PROVIDER));
        assert_eq!(classify_status(400), (KIND_BAD_REQUEST, SCOPE_REQUEST));
        assert_eq!(classify_status(500), (KIND_UPSTREAM, SCOPE_PROVIDER));
    }

    #[test]
    fn test_classify_detail() {
        // Type takes precedence
        let c = classify_detail("authentication_error", 0, "", "");
        assert_eq!(c.kind, KIND_AUTH);
        assert_eq!(c.scope, SCOPE_ACCOUNT);

        // Message: context window
        let c = classify_detail(
            "",
            0,
            "",
            "This model's maximum context length is 128000 tokens",
        );
        assert_eq!(c.kind, KIND_CONTEXT_WINDOW);
        assert_eq!(c.scope, SCOPE_MODEL);

        // Message: auth error
        let c = classify_detail("", 0, "", "Invalid api key");
        assert_eq!(c.kind, KIND_AUTH);
        assert_eq!(c.scope, SCOPE_ACCOUNT);

        // Status fallback: 429
        let c = classify_detail("", 429, "", "");
        assert_eq!(c.kind, KIND_RATE_LIMIT);
        assert_eq!(c.scope, SCOPE_ACCOUNT);
        assert_eq!(c.status_code, 429);
    }

    #[test]
    fn test_body_error_code() {
        assert_eq!(body_error_code(r#"{"error":{"code":429}}"#.as_bytes()), 429);
        assert_eq!(
            body_error_code(r#"{"error":{"code":"429"}}"#.as_bytes()),
            429
        );
        assert_eq!(body_error_code(r#"{"code":429}"#.as_bytes()), 429);
        assert_eq!(
            body_error_code(r#"{"error":{"status":"RESOURCE_EXHAUSTED"}}"#.as_bytes()),
            429
        );
        assert_eq!(body_error_code(b""), 0);
        assert_eq!(body_error_code(b"not json"), 0);
    }

    #[test]
    fn test_code_to_int() {
        assert_eq!(code_to_int(Some(&Value::from(429))), 429);
        assert_eq!(code_to_int(Some(&Value::from("429"))), 429);
        assert_eq!(code_to_int(Some(&Value::from("insufficient_quota"))), 0);
        assert_eq!(code_to_int(None), 0);
    }

    #[test]
    fn test_looks_like_rate_limit_wrapped() {
        assert!(looks_like_rate_limit_wrapped(
            r#"{"error":{"code":429}}"#.as_bytes()
        ));
        assert!(looks_like_rate_limit_wrapped(
            "Resource exhausted".as_bytes()
        ));
        assert!(!looks_like_rate_limit_wrapped(b"internal error"));
    }

    #[test]
    fn test_looks_like_credit_error_code_string() {
        assert!(looks_like_credit_error_code_string("insufficient_quota"));
        assert!(looks_like_credit_error_code_string("insufficient_balance"));
        assert!(!looks_like_credit_error_code_string("upstream_error"));
    }

    #[test]
    fn test_credits_exhausted_for_status() {
        assert!(credits_exhausted_for_status(
            402,
            "insufficient balance",
            None
        ));
        assert!(!credits_exhausted_for_status(
            400,
            "insufficient balance",
            None
        ));
        assert!(credits_exhausted_for_status(
            400,
            "",
            Some(r#"{"error":{"code":"insufficient_quota"}}"#.as_bytes())
        ));
    }

    #[test]
    fn test_cap_retry_after() {
        assert_eq!(
            cap_retry_after(Duration::from_secs(30)),
            Duration::from_secs(30)
        );
        assert_eq!(
            cap_retry_after(Duration::from_secs(7200)),
            MAX_RETRY_AFTER_HEADER
        );
    }

    #[test]
    fn test_effective_scope() {
        let c = Classification {
            kind: KIND_CONTEXT_WINDOW,
            scope: Scope(""), // empty scope → derived from kind
            status_code: 0,
            message: String::new(),
        };
        assert_eq!(c.effective_scope(), SCOPE_MODEL);

        let c = Classification {
            kind: KIND_AUTH,
            scope: Scope(""),
            status_code: 0,
            message: String::new(),
        };
        assert_eq!(c.effective_scope(), SCOPE_ACCOUNT);
    }

    #[test]
    fn test_stream_error_frame() {
        // Object error envelope
        let payload = r#"{"type":"error","error":{"message":"rate limit exceeded","code":429}}"#;
        let (c, found) = stream_error_frame(payload.as_bytes());
        assert!(found);
        assert_eq!(c.kind, KIND_RATE_LIMIT);
        assert_eq!(c.status_code, 429);

        // String error envelope
        let payload = r#"{"type":"error","error":"rate limit"}"#;
        let (c, found) = stream_error_frame(payload.as_bytes());
        assert!(found);
        assert_eq!(c.message, "rate limit");

        // Non-error type
        let payload = r#"{"type":"content","error":"something"}"#;
        let (_, found) = stream_error_frame(payload.as_bytes());
        assert!(!found);

        // Empty payload
        let (_, found) = stream_error_frame(b"");
        assert!(!found);
    }
}
