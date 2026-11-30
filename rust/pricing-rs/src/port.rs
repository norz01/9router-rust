//! The Rust port of `internal/pricing`.
//!
//! Model pricing: per-million-token rates, cost calculation, and model
//! classification (free vs paid).

use serde_json::{json, Value};

/// Model pricing: per-million-token rates, in USD.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ModelPricing {
    pub input_per_1m: f64,
    pub output_per_1m: f64,
    pub cached_per_1m: f64,
    pub reasoning_per_1m: f64,
    pub cache_creation_per_1m: f64,
}

/// Token counts for cost calculation.
#[derive(Debug, Clone, Default)]
pub struct TokenCounts {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cached_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_creation_1h_tokens: i64,
    pub reasoning_tokens: i64,
}

/// Free model namespaces: models billed at zero based on prefix.
const FREE_MODEL_NAMESPACES: &[&str] = &["cline-free/"];

// Known free models billed at zero that lack a standard -free suffix.
const KNOWN_FREE_MODELS: [&str; 1] = ["big-pickle"];

// Zero pricing for free models.
const ZERO_PRICING: ModelPricing = ModelPricing {
    input_per_1m: 0.0,
    output_per_1m: 0.0,
    cached_per_1m: 0.0,
    reasoning_per_1m: 0.0,
    cache_creation_per_1m: 0.0,
};

// Minimal pricing catalog (subset of the full upstream table).
// Populate from internal/pricing/tables.go as needed.
const MODEL_PRICING: &[(&str, ModelPricing)] = &[
    (
        "claude-3-5-sonnet-20241022",
        ModelPricing {
            input_per_1m: 3.0,
            output_per_1m: 15.0,
            cached_per_1m: 1.5,
            reasoning_per_1m: 15.0,
            cache_creation_per_1m: 3.0,
        },
    ),
    (
        "claude-haiku-3-5-20241022",
        ModelPricing {
            input_per_1m: 0.25,
            output_per_1m: 1.25,
            cached_per_1m: 0.03,
            reasoning_per_1m: 1.25,
            cache_creation_per_1m: 0.25,
        },
    ),
    (
        "deepseek-chat",
        ModelPricing {
            input_per_1m: 0.14,
            output_per_1m: 0.28,
            cached_per_1m: 0.0028,
            reasoning_per_1m: 0.28,
            cache_creation_per_1m: 0.14,
        },
    ),
];

/// IsFreeModel reports whether a model id sits in a free namespace or is a known free model.
pub fn is_free_model(model: String) -> Result<bool, String> {
    let lower = model.to_lowercase();
    for ns in FREE_MODEL_NAMESPACES {
        if lower.starts_with(ns) {
            return Ok(true);
        }
    }
    for id in KNOWN_FREE_MODELS {
        if lower == *id {
            return Ok(true);
        }
    }
    Ok(false)
}

/// GetPricingForModel resolves the rates for a model.
/// Returns (pricing, true) if found, (zero pricing, false) if not.
pub fn get_pricing_for_model(provider: String, model: String) -> Result<Value, String> {
    let _ = provider; // provider not used in current implementation
    let model_lower = model.to_lowercase();

    // Check free models first
    if is_free_model(model.clone())? {
        return Ok(json!(ZERO_PRICING));
    }

    // Check exact match
    for (name, pricing) in MODEL_PRICING {
        if *name == model_lower {
            return Ok(json!({
                "input_per_1m": pricing.input_per_1m,
                "output_per_1m": pricing.output_per_1m,
                "cached_per_1m": pricing.cached_per_1m,
                "reasoning_per_1m": pricing.reasoning_per_1m,
                "cache_creation_per_1m": pricing.cache_creation_per_1m,
            }));
        }
    }

    // Check with provider prefix stripped
    if let Some(idx) = model_lower.rfind('/') {
        let base = &model_lower[idx + 1..];
        for (name, pricing) in MODEL_PRICING {
            if *name == base {
                return Ok(json!({
                    "input_per_1m": pricing.input_per_1m,
                    "output_per_1m": pricing.output_per_1m,
                    "cached_per_1m": pricing.cached_per_1m,
                    "reasoning_per_1m": pricing.reasoning_per_1m,
                    "cache_creation_per_1m": pricing.cache_creation_per_1m,
                }));
            }
        }
    }

    // Check pattern matching (simplified - exact match only)
    for (name, pricing) in MODEL_PRICING {
        if name.contains('*') {
            // Simple pattern matching: * matches anything
            let pattern = name.replace('*', "");
            if model_lower.starts_with(pattern.as_str()) || model_lower.ends_with(pattern.as_str()) {
                return Ok(json!({
                    "input_per_1m": pricing.input_per_1m,
                    "output_per_1m": pricing.output_per_1m,
                    "cached_per_1m": pricing.cached_per_1m,
                    "reasoning_per_1m": pricing.reasoning_per_1m,
                    "cache_creation_per_1m": pricing.cache_creation_per_1m,
                }));
            }
        }
    }

    Ok(json!(ZERO_PRICING))
}

/// CalculateCost computes the cost for token counts given pricing.
pub fn calculate_cost(tokens: Value, p: Value) -> Result<f64, String> {
    let prompt_tokens = tokens.get("promptTokens").and_then(|v| v.as_i64()).unwrap_or(0);
    let completion_tokens = tokens.get("completionTokens").and_then(|v| v.as_i64()).unwrap_or(0);
    let cached_tokens = tokens.get("cachedTokens").and_then(|v| v.as_i64()).unwrap_or(0);
    let cache_creation_tokens = tokens.get("cacheCreationTokens").and_then(|v| v.as_i64()).unwrap_or(0);
    let reasoning_tokens = tokens.get("reasoningTokens").and_then(|v| v.as_i64()).unwrap_or(0);

    let input_per_1m = p.get("input_per_1m").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let output_per_1m = p.get("output_per_1m").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let cached_per_1m = p.get("cached_per_1m").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let reasoning_per_1m = p.get("reasoning_per_1m").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let cache_creation_per_1m = p.get("cache_creation_per_1m").and_then(|v| v.as_f64()).unwrap_or(0.0);

    let mut non_cached_input = prompt_tokens - cached_tokens - cache_creation_tokens;
    if non_cached_input < 0 {
        non_cached_input = 0;
    }

    let mut cost = (non_cached_input as f64) / 1_000_000.0 * input_per_1m;

    if cached_tokens > 0 {
        let mut rate = cached_per_1m;
        if rate == 0.0 {
            rate = input_per_1m;
        }
        cost += (cached_tokens as f64) / 1_000_000.0 * rate;
    }

    cost += (completion_tokens as f64) / 1_000_000.0 * output_per_1m;

    if reasoning_tokens > 0 {
        let mut rate = reasoning_per_1m;
        if rate == 0.0 {
            rate = output_per_1m;
        }
        cost += (reasoning_tokens as f64) / 1_000_000.0 * rate;
    }

    if cache_creation_tokens > 0 {
        let mut rate = cache_creation_per_1m;
        if rate == 0.0 {
            rate = input_per_1m;
        }
        let mut hourly = cache_creation_tokens;
        if hourly > cache_creation_tokens {
            hourly = cache_creation_tokens;
        }
        if hourly > 0 {
            cost += (hourly as f64) / 1_000_000.0 * rate * 8.0 / 5.0;
        }
        cost += ((cache_creation_tokens - hourly) as f64) / 1_000_000.0 * rate;
    }

    Ok(cost)
}

/// EstimateCost resolves the rates for a model and prices a request against them.
pub fn estimate_cost(
    provider: String,
    model: String,
    tokens: Value,
) -> Result<f64, String> {
    let pricing = get_pricing_for_model(provider.clone(), model.clone())?;
    calculate_cost(tokens, pricing)
}

/// GetPricing returns the rates for a model (exposed for external use / testing).
pub fn get_pricing(provider: String, model: String) -> Result<Value, String> {
    get_pricing_for_model(provider, model)
}

/// FormatPerTokenPrice formats a per-million-token rate as a human-readable string.
pub fn format_per_token_price(rate_per1_m: f64) -> Result<String, String> {
    Ok(format!("{:.4}", rate_per1_m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_free_model() {
        assert!(is_free_model("cline-free/foo".to_string()).unwrap());
        assert!(is_free_model("big-pickle".to_string()).unwrap());
        assert!(!is_free_model("claude-3-5-sonnet".to_string()).unwrap());
    }

    #[test]
    fn test_get_pricing_for_model() {
        let result = get_pricing_for_model("anthropic".to_string(), "claude-3-5-sonnet-20241022".to_string()).unwrap();
        assert_eq!(result.get("input_per_1m").and_then(|v| v.as_f64()), Some(3.0));
        assert_eq!(result.get("output_per_1m").and_then(|v| v.as_f64()), Some(15.0));
    }

    #[test]
    fn test_get_pricing_for_model_free() {
        let result = get_pricing_for_model("cline".to_string(), "cline-free/foo".to_string()).unwrap();
        assert_eq!(result.get("input_per_1m").and_then(|v| v.as_f64()), Some(0.0));
    }

    #[test]
    fn test_calculate_cost() {
        let tokens = json!({
            "promptTokens": 1_000_000,
            "completionTokens": 500_000,
            "cachedTokens": 0,
            "cacheCreationTokens": 0,
            "reasoningTokens": 0,
        });
        let pricing = json!({
            "input_per_1m": 3.0,
            "output_per_1m": 15.0,
            "cached_per_1m": 0.0,
            "reasoning_per_1m": 0.0,
            "cache_creation_per_1m": 0.0,
        });
        let cost = calculate_cost(tokens, pricing).unwrap();
        assert!((cost - 10.5).abs() < 0.001); // 1M input * $3/M + 500K output * $15/M = $10.50
    }

    #[test]
    fn test_format_per_token_price() {
        assert_eq!(format_per_token_price(3.0).unwrap(), "3.0000");
        assert_eq!(format_per_token_price(0.0).unwrap(), "0.0000");
    }

    #[test]
    fn test_estimate_cost() {
        let result = estimate_cost(
            "anthropic".to_string(),
            "claude-3-5-sonnet-20241022".to_string(),
            json!({
                "promptTokens": 1_000_000,
                "completionTokens": 0,
                "cachedTokens": 0,
                "cache_creation_tokens": 0,
                "reasoningTokens": 0,
            }),
        ).unwrap();
        assert!((result - 3.0).abs() < 0.001);
    }
}
