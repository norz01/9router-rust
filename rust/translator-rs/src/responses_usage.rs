//! The Rust port of `internal/translator/responses_usage.go`.
//! ParseResponsesUsage reads the usage a Responses-native upstream reports.

use crate::types::{CompletionTokensDetails, OpenAIUsage, PromptTokensDetails};

/// ParseResponsesUsage reads the usage a Responses-native upstream reports,
/// which counts input_tokens/output_tokens instead of the Chat Completions
/// prompt_tokens/completion_tokens. Usage logging and cost estimation read the
/// Chat shape everywhere, so a Responses body relayed untouched would otherwise
/// log zero tokens for every codex, grok-cli or perplexity-agent turn.
pub fn parse_responses_usage(body: &[u8]) -> Option<OpenAIUsage> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        usage: Option<serde_json::Value>,
        response: Option<EnvelopeResponse>,
    }

    #[derive(serde::Deserialize)]
    struct EnvelopeResponse {
        usage: Option<serde_json::Value>,
    }

    let envelope: Envelope = match serde_json::from_slice(body) {
        Ok(e) => e,
        Err(_) => return None,
    };

    let u = envelope
        .usage
        .or_else(|| envelope.response.and_then(|r| r.usage))?;
    if u.is_null() {
        return None;
    }

    let input_tokens = u.get("input_tokens").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let output_tokens = u.get("output_tokens").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let prompt_tokens = u.get("prompt_tokens").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let completion_tokens = u
        .get("completion_tokens")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    let mut prompt = input_tokens;
    if prompt == 0 {
        prompt = prompt_tokens;
    }
    let mut completion = output_tokens;
    if completion == 0 {
        completion = completion_tokens;
    }

    let mut out = OpenAIUsage {
        prompt_tokens: prompt,
        completion_tokens: completion,
        cached_tokens: 0,
        cache_creation_input_tokens: 0,
        cache_creation_5m_input_tokens: None,
        cache_creation_1h_input_tokens: None,
        prompt_tokens_details: None,
        completion_tokens_details: None,
        prompt_cache_included: true,
    };

    let mut cached = 0;
    if let Some(details) = u.get("input_tokens_details").and_then(|v| v.as_object())
        && let Some(c) = details.get("cached_tokens").and_then(|v| v.as_i64())
        && c > 0
    {
        cached = c as i32;
    }
    if cached == 0
        && let Some(details) = u.get("prompt_tokens_details").and_then(|v| v.as_object())
        && let Some(c) = details.get("cached_tokens").and_then(|v| v.as_i64())
        && c > 0
    {
        cached = c as i32;
    }
    if cached == 0 {
        cached = u.get("cached_tokens").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    }
    if cached == 0 {
        cached = u
            .get("cache_read_input_tokens")
            .and_then(|v| v.as_i64())
            .unwrap_or(0) as i32;
    }
    if cached > 0 {
        out.cached_tokens = cached;
        out.prompt_tokens_details = Some(PromptTokensDetails {
            cached_tokens: cached,
        });
    }

    let mut reasoning = 0;
    if let Some(details) = u.get("output_tokens_details").and_then(|v| v.as_object())
        && let Some(r) = details.get("reasoning_tokens").and_then(|v| v.as_i64())
        && r > 0
    {
        reasoning = r as i32;
    }
    if reasoning == 0
        && let Some(details) = u
            .get("completion_tokens_details")
            .and_then(|v| v.as_object())
        && let Some(r) = details.get("reasoning_tokens").and_then(|v| v.as_i64())
        && r > 0
    {
        reasoning = r as i32;
    }
    if reasoning > 0 {
        out.completion_tokens_details = Some(CompletionTokensDetails {
            reasoning_tokens: reasoning,
        });
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_responses_usage_basic() {
        let body = br#"{
            "usage": {
                "input_tokens": 100,
                "output_tokens": 50,
                "total_tokens": 150
            }
        }"#;
        let usage = parse_responses_usage(body);
        assert!(usage.is_some());
        let u = usage.unwrap();
        assert_eq!(u.prompt_tokens, 100);
        assert_eq!(u.completion_tokens, 50);
        assert!(u.prompt_cache_included);
    }

    #[test]
    fn test_parse_responses_usage_with_cached() {
        let body = br#"{
            "usage": {
                "input_tokens": 100,
                "output_tokens": 50,
                "input_tokens_details": {
                    "cached_tokens": 20
                }
            }
        }"#;
        let usage = parse_responses_usage(body);
        assert!(usage.is_some());
        let u = usage.unwrap();
        assert_eq!(u.cached_tokens, 20);
        assert_eq!(u.prompt_tokens_details.unwrap().cached_tokens, 20);
    }

    #[test]
    fn test_parse_responses_usage_with_reasoning() {
        let body = br#"{
            "usage": {
                "input_tokens": 100,
                "output_tokens": 50,
                "output_tokens_details": {
                    "reasoning_tokens": 10
                }
            }
        }"#;
        let usage = parse_responses_usage(body);
        assert!(usage.is_some());
        let u = usage.unwrap();
        assert_eq!(u.completion_tokens_details.unwrap().reasoning_tokens, 10);
    }

    #[test]
    fn test_parse_responses_usage_from_response() {
        let body = br#"{
            "response": {
                "usage": {
                    "input_tokens": 75,
                    "output_tokens": 25
                }
            }
        }"#;
        let usage = parse_responses_usage(body);
        assert!(usage.is_some());
        let u = usage.unwrap();
        assert_eq!(u.prompt_tokens, 75);
        assert_eq!(u.completion_tokens, 25);
    }

    #[test]
    fn test_parse_responses_usage_invalid() {
        let body = b"not json";
        assert!(parse_responses_usage(body).is_none());

        let body = br#"{}"#;
        assert!(parse_responses_usage(body).is_none());
    }
}
