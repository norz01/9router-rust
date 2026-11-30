//! The Rust port of `internal/translator/response.go` (core response parsing).
//! Usage extraction from OpenAI and Claude response bodies.

use serde_json::Value;

use crate::types::*;

/// CachedTokensFromJSON reads cached prompt tokens from every persisted and
/// provider-facing compatibility shape. It returns the first explicit numeric
/// value in precedence order and never treats JSON null as a value.
pub fn cached_tokens_from_json(raw: &[u8]) -> i32 {
    if raw.is_empty() {
        return 0;
    }
    #[derive(serde::Deserialize)]
    struct UsageShape {
        cached_tokens: Option<f64>,
        cache_read_input_tokens: Option<f64>,
        prompt_eval_cached_count: Option<f64>,
        prompt_tokens_details: Option<PromptTokensDetailsRaw>,
        input_tokens_details: Option<InputTokensDetailsRaw>,
    }

    #[derive(serde::Deserialize)]
    struct PromptTokensDetailsRaw {
        cached_tokens: Option<f64>,
    }

    #[derive(serde::Deserialize)]
    struct InputTokensDetailsRaw {
        cached_tokens: Option<f64>,
    }

    let usage: UsageShape = match serde_json::from_slice(raw) {
        Ok(u) => u,
        Err(_) => return 0,
    };

    let prompt_cached = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|d| d.cached_tokens);
    let input_cached = usage
        .input_tokens_details
        .as_ref()
        .and_then(|d| d.cached_tokens);

    for candidate in [
        usage.cached_tokens,
        usage.cache_read_input_tokens,
        prompt_cached,
        input_cached,
        usage.prompt_eval_cached_count,
    ] {
        if let Some(c) = candidate
            && c >= 0.0
        {
            return c as i32;
        }
    }
    0
}

/// ResolveTokensCounts extracts prompt and completion token counts following the
/// upstream usage stats precedence:
/// prompt: tokens.prompt_tokens || tokens.input_tokens || rowPrompt || 0
/// completion: tokens.completion_tokens || tokens.output_tokens || rowCompletion || 0
pub fn resolve_tokens_counts(raw: &[u8], row_prompt: i64, row_completion: i64) -> (i64, i64) {
    let mut prompt = row_prompt;
    let mut completion = row_completion;

    if raw.is_empty() {
        return (prompt, completion);
    }

    #[derive(serde::Deserialize)]
    struct UsageShape {
        prompt_tokens: Option<f64>,
        input_tokens: Option<f64>,
        completion_tokens: Option<f64>,
        output_tokens: Option<f64>,
    }

    let usage: UsageShape = match serde_json::from_slice(raw) {
        Ok(u) => u,
        Err(_) => return (prompt, completion),
    };

    if let Some(pt) = usage.prompt_tokens {
        if pt > 0.0 {
            prompt = pt as i64;
        } else if let Some(it) = usage.input_tokens
            && it > 0.0
        {
            prompt = it as i64;
        }
    } else if let Some(it) = usage.input_tokens
        && it > 0.0
    {
        prompt = it as i64;
    }

    if let Some(ct) = usage.completion_tokens {
        if ct > 0.0 {
            completion = ct as i64;
        } else if let Some(ot) = usage.output_tokens
            && ot > 0.0
        {
            completion = ot as i64;
        }
    } else if let Some(ot) = usage.output_tokens
        && ot > 0.0
    {
        completion = ot as i64;
    }

    (prompt, completion)
}

/// NormalizeClaudeUsage converts a fresh Claude usage record to the canonical
/// OpenAI shape. The source marker makes repeated calls safe.
pub fn normalize_claude_usage(usage: &mut OpenAIUsage) {
    if usage.prompt_cache_included {
        return;
    }
    usage.prompt_tokens += usage.get_cached_tokens() + usage.cache_creation_input_tokens;
    usage.prompt_cache_included = true;
}

/// ParseClaudeUsage extracts usage from a Claude-format response body. Claude
/// prompt cache counters are separate from input_tokens, so canonical OpenAI
/// prompt_tokens must include cache reads and creation.
pub fn parse_claude_usage(body: &[u8]) -> Option<OpenAIUsage> {
    let raw: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return None,
    };

    let usage_val = raw.get("usage")?;
    if usage_val.is_null() {
        return None;
    }

    let keys: Value = match serde_json::from_value(usage_val.clone()) {
        Ok(v) => v,
        Err(_) => return None,
    };
    if !keys.is_object() || !keys.get("input_tokens").is_some() {
        return None;
    }

    let input_tokens = keys
        .get("input_tokens")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    let output_tokens = keys
        .get("output_tokens")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;
    let cache_creation_input_tokens = keys
        .get("cache_creation_input_tokens")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    let mut usage = OpenAIUsage {
        prompt_tokens: input_tokens,
        completion_tokens: output_tokens,
        cached_tokens: cached_tokens_from_json(
            serde_json::to_vec(usage_val).unwrap_or_default().as_slice(),
        ),
        cache_creation_input_tokens,
        ..Default::default()
    };
    normalize_claude_usage(&mut usage);
    Some(usage)
}

/// ParseResponseUsage extracts usage from an OpenAI or Claude response body.
pub fn parse_response_usage(body: &[u8]) -> Option<OpenAIUsage> {
    if let Some(u) = parse_claude_usage(body) {
        return Some(u);
    }

    let raw: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return None,
    };

    let usage_val = raw.get("usage")?;
    if usage_val.is_null() {
        return None;
    }

    let mut usage: OpenAIUsage = match serde_json::from_value(usage_val.clone()) {
        Ok(u) => u,
        Err(_) => return None,
    };
    usage.cached_tokens =
        cached_tokens_from_json(serde_json::to_vec(usage_val).unwrap_or_default().as_slice());
    usage.prompt_cache_included = true;
    Some(usage)
}

/// AccumulateClaudeStreamUsage parses usage from Claude SSE chunks (message_start, message_delta).
/// It returns a new OpenAIUsage on a recognised event, and None otherwise.
pub fn accumulate_claude_stream_usage(
    curr: Option<&OpenAIUsage>,
    chunk: &[u8],
) -> Option<OpenAIUsage> {
    let raw: Value = match serde_json::from_slice(chunk) {
        Ok(v) => v,
        Err(_) => return None,
    };

    let event_type = raw.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if event_type != "message_start" && event_type != "message_delta" {
        return None;
    }

    let mut next = OpenAIUsage {
        prompt_cache_included: true,
        ..Default::default()
    };
    if let Some(c) = curr {
        next = c.clone();
        next.prompt_cache_included = true;
    }

    match event_type {
        "message_start" => {
            if let Some(message) = raw.get("message").and_then(|v| v.as_object())
                && let Some(usage) = message.get("usage").and_then(|v| v.as_object())
            {
                let cache_read = usage
                    .get("cache_read_input_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0) as i32;
                let cache_creation = usage
                    .get("cache_creation_input_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0) as i32;
                let input_tokens = usage
                    .get("input_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0) as i32;

                next.cached_tokens = cache_read;
                next.cache_creation_input_tokens = cache_creation;
                next.prompt_tokens = input_tokens + cache_read + cache_creation;

                // Apply claudeCacheCreation
                if let Some(cc) = usage.get("cache_creation").and_then(|v| v.as_object()) {
                    let ephemeral_5m = cc
                        .get("ephemeral_5m_input_tokens")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0) as i32;
                    let ephemeral_1h = cc
                        .get("ephemeral_1h_input_tokens")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0) as i32;
                    next.cache_creation_5m_input_tokens = Some(ephemeral_5m);
                    next.cache_creation_1h_input_tokens = Some(ephemeral_1h);
                }
            }
        }
        "message_delta" => {
            if let Some(usage) = raw.get("usage").and_then(|v| v.as_object()) {
                next.completion_tokens = usage
                    .get("output_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0) as i32;
            }
        }
        _ => return None,
    }

    Some(next)
}

/// claude_stop_reason maps an OpenAI finish_reason to its Anthropic stop_reason.
pub fn claude_stop_reason(finish: &str) -> &'static str {
    match finish {
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        "content_filter" => "refusal",
        _ => "end_turn",
    }
}

/// claude_final_usage renders the client-facing usage block for the terminal
/// message_delta.
pub fn claude_final_usage(state: &crate::types::StreamState) -> serde_json::Value {
    let usage = state.usage.as_ref();
    let mut input = 0;
    let mut output = 0;
    let mut cached = 0;
    let mut cache_creation = 0;

    if let Some(u) = usage {
        output = u.completion_tokens;
        cached = u.get_cached_tokens();
        cache_creation = u.cache_creation_input_tokens;
        input = u.prompt_tokens - cached;
        if input < 0 {
            input = 0;
        }
    }

    if input == 0 && state.prompt_estimate > 0 {
        input = state.prompt_estimate;
    }

    let mut final_usage = serde_json::Map::new();
    final_usage.insert("input_tokens".to_string(), Value::from(input));
    final_usage.insert("output_tokens".to_string(), Value::from(output));

    if cached > 0 {
        final_usage.insert("cache_read_input_tokens".to_string(), Value::from(cached));
    }
    if cache_creation > 0 {
        final_usage.insert(
            "cache_creation_input_tokens".to_string(),
            Value::from(cache_creation),
        );
    }

    Value::Object(final_usage)
}

/// claude_terminal_events builds the terminal message_delta + message_stop pair.
pub fn claude_terminal_events(state: &crate::types::StreamState) -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({
            "type": "message_delta",
            "delta": {
                "stop_reason": claude_stop_reason(&state.finish_reason),
                "stop_sequence": Value::Null,
            },
            "usage": claude_final_usage(state),
        }),
        serde_json::json!({"type": "message_stop"}),
    ]
}

/// extract_reasoning_text pulls reasoning out of a Chat delta across the three
/// shapes vendors use: reasoning_content, reason_result, and reasoning_details.
pub fn extract_reasoning_text(delta: &crate::types::OpenAIDelta) -> String {
    if !delta.reasoning_content.is_empty() {
        return delta.reasoning_content.clone();
    }
    if !delta.reason_result.is_empty() {
        return delta.reason_result.clone();
    }
    if !delta.reasoning.is_empty() {
        return delta.reasoning.clone();
    }

    let mut b = String::new();
    for detail in &delta.reasoning_details {
        if !detail.text.is_empty() {
            b.push_str(&detail.text);
        } else if !detail.content.is_empty() {
            b.push_str(&detail.content);
        }
    }
    b
}
