//! The Rust port of `internal/proxy/executor/output_budget.go`.
//! Output-budget floor for reasoning models.
//!
//! Reasoning models spend the same max_tokens ceiling on chain-of-thought as on
//! the visible answer. A client asking for a small budget — a health probe, a
//! title generator, a one-word reply — can have the entire budget consumed while
//! the model is still thinking, and the upstream answers 200 with an empty
//! message and finish_reason "length". No error, no content.

use providers_rs::port::get_capabilities_for_model;
use serde_json::Value;

const OUTPUT_MIN_ANSWER_TOKENS: i64 = 1024;
const OUTPUT_THINKING_HEADROOM: i64 = 4096;

/// OUTPUT_REASONING_FLOOR is the smallest budget a reasoning model can be given
/// and still answer: room to think plus room to reply.
pub const OUTPUT_REASONING_FLOOR: i64 = OUTPUT_MIN_ANSWER_TOKENS + OUTPUT_THINKING_HEADROOM;

/// OUTPUT_MIN_PLAIN_TOKENS is the floor for a model that does not reason: it
/// only needs room for the answer itself.
pub const OUTPUT_MIN_PLAIN_TOKENS: i64 = 512;

/// OUTPUT_BUDGET_DEFAULT_CEILING bounds the raise when the capability table
/// declares no MaxOutput for the model.
pub const OUTPUT_BUDGET_DEFAULT_CEILING: i64 = 131072;

/// museSparkOutputBudgetFields are the three spellings an OpenAI-shaped request
/// may use for its output cap: Chat Completions' max_tokens, Responses'
/// max_output_tokens, and the OpenAI-compatible max_completion_tokens.
pub const MUSE_SPARK_OUTPUT_BUDGET_FIELDS: &[&str] =
    &["max_tokens", "max_output_tokens", "max_completion_tokens"];

/// clampOutputBudget raises a caller-set output budget to the floor its model
/// needs, and returns the fields it changed.
//
// reasoning reports whether the model spends its budget on chain-of-thought;
// ceiling is the model's declared MaxOutput (0 = unknown).
//
// It is a floor, not an addition. Upstream's formula is
// "min(max(requested, 1024) + 4096, modelMaxOutput)", which adds headroom to
// every reasoning request — including one that already asked for 128k, where the
// extra 4k neither helps nor is honoured by most models. Raising only what is
// below the floor fixes the empty-answer failure (where both forms agree) while
// leaving a caller's deliberate large budget exactly as they wrote it. The
// caller-supplied value is never lowered, and a request that set no budget at
// all keeps none: synthesizing a cap the caller never asked for would silently
// shorten real answers.
pub fn clamp_output_budget(m: &mut Value, reasoning: bool, ceiling: i64) -> Vec<String> {
    if m.is_null() {
        return Vec::new();
    }
    let mut floor = OUTPUT_MIN_PLAIN_TOKENS;
    if reasoning {
        floor = OUTPUT_REASONING_FLOOR;
    }
    let mut ceiling = ceiling;
    if ceiling <= 0 {
        ceiling = OUTPUT_BUDGET_DEFAULT_CEILING;
    }
    // A model whose declared ceiling is under the floor cannot honour it, so the
    // ceiling wins: asking for more output than the model has would turn a
    // recovered request into a 400.
    if floor > ceiling {
        floor = ceiling;
    }
    let mut raised = Vec::new();
    for field in MUSE_SPARK_OUTPUT_BUDGET_FIELDS {
        let budget = output_budget_of(m.get(field));
        match budget {
            Some(b) if b >= floor => continue,
            None => continue,
            _ => {}
        }
        m[field] = Value::Number(serde_json::Number::from(floor));
        raised.push(field.to_string());
    }
    raised
}

/// clampOpenCodeOutputBudget applies the floor to a body on one of the OpenCode
// lanes. It reports the fields raised, so a caller can log which budget it had
// to widen.
//
// The reasoning flag and the ceiling both come from the capability table rather
// than a hardcoded model list: every free OpenCode id reasons today, but keying
// on the table means a future non-reasoning model is not silently given the
// larger floor.
pub fn clamp_open_code_output_budget(
    m: &mut Value,
    provider: &str,
    clean_model: &str,
) -> Vec<String> {
    let caps_value = get_capabilities_for_model(provider.to_string(), clean_model.to_string())
        .ok()
        .unwrap_or(Value::Null);
    let reasoning = caps_value
        .get("Reasoning")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_output = caps_value
        .get("MaxOutput")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    clamp_output_budget(m, reasoning, max_output)
}

/// includeStreamUsage asks the upstream to report token counts on a streaming
// request.
//
// A streamed Chat Completions response carries no usage unless the caller sets
// stream_options.include_usage, so the free lanes — which always stream — sent
// nothing, and a non-streaming client got a re-aggregated body with no usage
// field at all. The dashboard then billed the turn at zero and TPM settlement
// reconciled against nothing. Upstream answers the flag with a final chunk
// carrying usage and an empty choices array; sseToOpenAIJSON reads that chunk
// before its choices guard.
//
// A caller that already spoke for itself keeps its own setting: overriding
// stream_options could add a key its upstream validates strictly.
pub fn include_stream_usage(m: &mut Value) {
    if m.is_null() {
        return;
    }
    if m.get("stream_options").is_some() && !m["stream_options"].is_null() {
        return;
    }
    m["stream_options"] = serde_json::json!({"include_usage": true});
}

/// outputBudgetOf reads the numeric shape an output cap decodes to. A JSON
// integer may arrive as int64, int or float64 depending on how the body was
// decoded, so all three are accepted; a string ("1024") is not a budget and a
// non-finite float is not one either.
pub fn output_budget_of(v: Option<&Value>) -> Option<i64> {
    let Some(v) = v else {
        return None;
    };
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(_) => None,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clamp_output_budget_reasoning_raises_to_floor() {
        let mut m = serde_json::json!({"max_tokens": 50});
        let raised = clamp_output_budget(&mut m, true, 0);
        assert!(raised.contains(&"max_tokens".to_string()));
        assert_eq!(m["max_tokens"], OUTPUT_REASONING_FLOOR);
    }

    #[test]
    fn test_clamp_output_budget_plain_raises_to_floor() {
        let mut m = serde_json::json!({"max_tokens": 100});
        let raised = clamp_output_budget(&mut m, false, 0);
        assert!(raised.contains(&"max_tokens".to_string()));
        assert_eq!(m["max_tokens"], OUTPUT_MIN_PLAIN_TOKENS);
    }

    #[test]
    fn test_clamp_output_budget_above_floor_no_change() {
        let mut m = serde_json::json!({"max_tokens": 50000});
        let raised = clamp_output_budget(&mut m, true, 0);
        assert!(raised.is_empty());
        assert_eq!(m["max_tokens"], 50000);
    }

    #[test]
    fn test_clamp_output_budget_ceiling_under_floor() {
        let mut m = serde_json::json!({"max_tokens": 100});
        let raised = clamp_output_budget(&mut m, true, 500);
        assert_eq!(m["max_tokens"], 500);
    }

    #[test]
    fn test_clamp_output_budget_null_body() {
        let mut m = Value::Null;
        let raised = clamp_output_budget(&mut m, true, 0);
        assert!(raised.is_empty());
    }

    #[test]
    fn test_include_stream_usage_adds_flag() {
        let mut m = serde_json::json!({});
        include_stream_usage(&mut m);
        assert_eq!(m["stream_options"]["include_usage"], true);
    }

    #[test]
    fn test_include_stream_usage_preserves_existing() {
        let mut m = serde_json::json!({"stream_options": {"include_usage": false}});
        include_stream_usage(&mut m);
        assert_eq!(m["stream_options"]["include_usage"], false);
    }

    #[test]
    fn test_output_budget_of_number() {
        assert_eq!(
            output_budget_of(Some(&Value::Number(1024.into()))),
            Some(1024)
        );
    }

    #[test]
    fn test_output_budget_of_string() {
        assert_eq!(
            output_budget_of(Some(&Value::String("1024".to_string()))),
            None
        );
    }

    #[test]
    fn test_output_budget_of_null() {
        assert_eq!(output_budget_of(None), None);
    }
}
