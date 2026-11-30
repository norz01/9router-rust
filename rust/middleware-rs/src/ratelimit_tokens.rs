//! The Rust port of `internal/middleware/ratelimit_tokens.go`.
//! Prompt token estimation for TPM rate limiting.

/// Estimate prompt tokens from a raw request body.
pub fn estimate_prompt_tokens(body: &[u8]) -> i64 {
    if body.is_empty() {
        return 0;
    }
    let payload: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return body.len().div_ceil(4) as i64,
    };
    let tokens = estimate_prompt_tokens_from_map(&payload);
    if tokens == 0 {
        return body.len().div_ceil(4) as i64;
    }
    tokens
}

/// Estimate prompt tokens from a decoded JSON payload.
pub fn estimate_prompt_tokens_from_map(payload: &serde_json::Value) -> i64 {
    if payload.is_null() || !payload.is_object() {
        return 0;
    }
    let obj = payload.as_object().unwrap();

    let mut chars: i64 = 0;
    // The messages/system/tools triple covers OpenAI chat, Anthropic messages,
    // and the Responses shape.
    for key in ["messages", "system", "tools", "input", "contents"] {
        if let Some(v) = obj.get(key) {
            chars += value_chars(v);
        }
    }
    // Responses-style requests put the whole turn under a single key.
    if chars == 0
        && let Some(v) = obj.get("prompt")
    {
        chars += value_chars(v);
    }
    if chars == 0 {
        return 0;
    }

    let mut tokens = (chars + 3) / 4;
    const MINIMUM_PROMPT_TOKENS: i64 = 1;
    if tokens < MINIMUM_PROMPT_TOKENS {
        tokens = MINIMUM_PROMPT_TOKENS;
    }
    tokens
}

/// Count the character length of a decoded JSON value.
fn value_chars(v: &serde_json::Value) -> i64 {
    match v {
        serde_json::Value::String(s) => s.len() as i64,
        serde_json::Value::Number(_) | serde_json::Value::Bool(_) | serde_json::Value::Null => 4,
        serde_json::Value::Array(items) => items.iter().map(value_chars).sum(),
        serde_json::Value::Object(map) => {
            let mut total: i64 = 0;
            for (key, item) in map {
                total += key.len() as i64 + value_chars(item);
            }
            total
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_estimate_prompt_tokens_empty() {
        assert_eq!(estimate_prompt_tokens(b""), 0);
    }

    #[test]
    fn test_estimate_prompt_tokens_messages() {
        let body = r#"{"messages":[{"role":"user","content":"hello world"}]}"#;
        let tokens = estimate_prompt_tokens(body.as_bytes());
        assert!(tokens > 0);
    }

    #[test]
    fn test_estimate_prompt_tokens_undecodable() {
        let tokens = estimate_prompt_tokens(b"not json");
        assert_eq!(tokens, 2);
    }

    #[test]
    fn test_value_chars() {
        assert_eq!(value_chars(&serde_json::Value::String("hello".into())), 5);
        assert_eq!(value_chars(&serde_json::Value::Null), 4);
        assert_eq!(
            value_chars(&serde_json::json!({"key": "value"})),
            3 + 5 // "key" (3) + "value" (5)
        );
    }
}
