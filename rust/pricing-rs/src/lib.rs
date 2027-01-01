//! Model pricing resolution and cost calculation.
//! Port of `internal/pricing/`: `cost.go`, `format.go`, `tables.go`,
//! `user_pricing.go`.
//!
//! Pure logic + data tables — no I/O, no cgo, standard library only.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// LongContextPricing is the per-million-token rate for a model prompt longer
/// than Threshold tokens.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LongContextPricing {
    pub threshold: i32,
    pub input_per_1m: f64,
    pub output_per_1m: f64,
    pub cached_per_1m: f64,
    pub reasoning_per_1m: f64,
    pub cache_creation_per_1m: f64,
}

/// ModelPricing holds the per-million-token rates for a model, in $/1M.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ModelPricing {
    pub input_per_1m: f64,
    pub output_per_1m: f64,
    pub cached_per_1m: f64,
    pub reasoning_per_1m: f64,
    pub cache_creation_per_1m: f64,
    /// LongContext is the tier above LongContextPricing.Threshold. None means
    /// the model has no long-context tier.
    pub long_context: Option<LongContextPricing>,
}

/// TokenCounts is what the cost formula reads. PromptTokens is cache-INCLUSIVE:
/// cached and cache-creation are subsets of it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TokenCounts {
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub cached_tokens: i32,
    pub cache_creation_tokens: i32,
    pub cache_creation_1h_tokens: i32,
    pub reasoning_tokens: i32,
}

/// CostBreakdown splits a request's cost into prompt and completion sides.
#[derive(Clone, Debug, PartialEq)]
pub struct CostBreakdown {
    pub prompt_cost: f64,
    pub completion_cost: f64,
}

/// UserPricingOverrides maps lowercased provider -> lowercased model -> pricing.
pub type UserPricingOverrides = HashMap<String, HashMap<String, ModelPricing>>;

static USER_PRICING_MU: RwLock<Option<UserPricingOverrides>> = RwLock::new(None);

// ---------------------------------------------------------------------------
// Free model namespaces
// ---------------------------------------------------------------------------

const FREE_MODEL_NAMESPACES: &[&str] = &["cline-free/"];

pub static KNOWN_FREE_MODELS: &[&str] = &["big-pickle"];

static ZERO_PRICING: LazyLock<ModelPricing> = LazyLock::new(ModelPricing::default);

/// Catalog lookup function type.
type CatalogLookup = Box<dyn Fn(&str, &str) -> (ModelPricing, bool) + Send + Sync>;

/// CatalogPricingLookup is installed by internal/providers to expose the
/// models.dev-synced list prices without an import cycle.
pub static mut CATALOG_PRICING_LOOKUP: Option<CatalogLookup> = None;

/// IsFreeModel reports whether a model id sits in a namespace or is a known model billed at zero.
pub fn is_free_model(model: &str) -> bool {
    let lower = model.to_lowercase();
    for ns in FREE_MODEL_NAMESPACES {
        if lower.starts_with(*ns) {
            return true;
        }
    }
    for id in KNOWN_FREE_MODELS {
        if lower == *id {
            return true;
        }
    }
    false
}

#[allow(clippy::collapsible_if)]
pub fn get_pricing_for_model(provider: &str, model: &str) -> (ModelPricing, bool) {
    if model.is_empty() {
        return (ModelPricing::default(), false);
    }
    if let (p, true) = resolve_pricing_exact(provider, model) {
        return (p, true);
    }
    let stripped = strip_pricing_suffix(provider, model);
    if stripped != model && !stripped.is_empty() {
        if let (p, true) = resolve_pricing_exact(provider, &stripped) {
            return (p, true);
        }
    }
    (ModelPricing::default(), false)
}

fn resolve_pricing_exact(provider: &str, model: &str) -> (ModelPricing, bool) {
    // 1. User pricing overlay
    if let (p, true) = lookup_user_pricing(provider, model) {
        return (p, true);
    }
    // 2. Provider pricing table
    let lower_provider = provider.to_lowercase();
    for (pv, models) in PROVIDER_PRICING.iter() {
        if pv.eq_ignore_ascii_case(&lower_provider) {
            for (m, p) in models.iter() {
                if *m == model {
                    return (p.clone(), true);
                }
            }
        }
    }
    // 3. Catalog lookup
    let lookup_ptr = &raw const CATALOG_PRICING_LOOKUP;
    #[allow(clippy::collapsible_if)]
    if let Some(lookup) = unsafe { lookup_ptr.as_ref() } {
        if let Some(boxed) = lookup.as_ref() {
            if let (p, true) = (*boxed)(provider, model) {
                return (p, true);
            }
        }
    }
    // 4. Free model
    if is_free_model(model) {
        return ((*ZERO_PRICING).clone(), true);
    }
    // 5. Canonical table: strip vendor prefix, try base and full id
    let base = model.rsplit('/').next().unwrap_or(model);
    for (m, p) in MODEL_PRICING.iter() {
        if *m == base {
            return (p.clone(), true);
        }
    }
    for (m, p) in MODEL_PRICING.iter() {
        if *m == model {
            return (p.clone(), true);
        }
    }
    // 6. Pattern table
    for row in PATTERN_PRICING.iter() {
        if match_pricing_pattern(row.0, base) || match_pricing_pattern(row.0, model) {
            return (row.1.clone(), true);
        }
    }
    (ModelPricing::default(), false)
}

/// stripPricingSuffix removes a catalog-only suffix from a model id.
pub fn strip_pricing_suffix(provider: &str, model: &str) -> String {
    let trimmed = model.trim();
    let base = strip_ext(trimmed);
    if !provider.eq_ignore_ascii_case("codex") && !provider.eq_ignore_ascii_case("cx") {
        return base.to_string();
    }
    if base.contains('/') || base == "codex-auto-review" {
        return base.to_string();
    }
    let base = base.trim_end_matches("-review");
    strip_ext(base).to_string()
}

fn strip_ext(id: &str) -> &str {
    if id.len() >= 4 && id[id.len() - 4..].eq_ignore_ascii_case("[1m]") {
        return &id[..id.len() - 4];
    }
    id
}

/// match_pricing_pattern_split is the reference split-based implementation
/// used for differential testing.
fn match_pricing_pattern_split(pattern: &str, model: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return parts[0].eq_ignore_ascii_case(model);
    }
    let mut rest = model;
    if !rest.to_lowercase().starts_with(&parts[0].to_lowercase()) {
        return false;
    }
    rest = &rest[parts[0].len()..];
    for part in parts.iter().take(parts.len().saturating_sub(1)).skip(1) {
        let part = part.to_lowercase();
        let rest_lower = rest.to_lowercase();
        let idx = rest_lower.find(&part);
        match idx {
            Some(idx) => rest = &rest[idx + part.len()..],
            None => return false,
        }
    }
    let last = parts.last().unwrap().to_lowercase();
    rest.to_lowercase().ends_with(&last)
}

/// matchPricingPattern mirrors upstream matchPattern: `*` stands for any run of
/// characters including `/`, the whole string must match, case-insensitive.
pub fn match_pricing_pattern(pattern: &str, model: &str) -> bool {
    match_pricing_pattern_split(pattern, model)
}

// ---------------------------------------------------------------------------
// Cost calculation
// ---------------------------------------------------------------------------

fn long_context_pricing(tokens: &TokenCounts, p: &ModelPricing) -> ModelPricing {
    let lc = match &p.long_context {
        Some(lc) => lc,
        None => return p.clone(),
    };
    if lc.threshold <= 0 || tokens.prompt_tokens <= lc.threshold {
        return p.clone();
    }
    let mut merged = p.clone();
    merged.input_per_1m = lc.input_per_1m;
    merged.output_per_1m = lc.output_per_1m;
    if lc.cached_per_1m != 0.0 {
        merged.cached_per_1m = lc.cached_per_1m;
    } else if p.cached_per_1m > 0.0 {
        merged.cached_per_1m = p.cached_per_1m;
    }
    if lc.reasoning_per_1m != 0.0 {
        merged.reasoning_per_1m = lc.reasoning_per_1m;
    } else if p.reasoning_per_1m > 0.0 {
        merged.reasoning_per_1m = p.reasoning_per_1m;
    }
    if lc.cache_creation_per_1m != 0.0 {
        merged.cache_creation_per_1m = lc.cache_creation_per_1m;
    } else if p.cache_creation_per_1m > 0.0 {
        merged.cache_creation_per_1m = p.cache_creation_per_1m;
    }
    merged
}

/// CalculateCostBreakdown is CalculateCost's arithmetic, split into the two
/// sides the client-facing cost_details reports.
pub fn calculate_cost_breakdown(tokens: &TokenCounts, p: &ModelPricing) -> (CostBreakdown, f64) {
    let p = long_context_pricing(tokens, p);
    let mut non_cached_input =
        tokens.prompt_tokens - tokens.cached_tokens - tokens.cache_creation_tokens;
    if non_cached_input < 0 {
        non_cached_input = 0;
    }

    let input_term = non_cached_input as f64 / 1_000_000.0 * p.input_per_1m;
    let mut cached_term = 0.0;
    if tokens.cached_tokens > 0 {
        let mut rate = p.cached_per_1m;
        if rate == 0.0 {
            rate = p.input_per_1m;
        }
        cached_term = tokens.cached_tokens as f64 / 1_000_000.0 * rate;
    }
    let output_term = tokens.completion_tokens as f64 / 1_000_000.0 * p.output_per_1m;
    let mut reasoning_term = 0.0;
    if tokens.reasoning_tokens > 0 {
        let mut rate = p.reasoning_per_1m;
        if rate == 0.0 {
            rate = p.output_per_1m;
        }
        reasoning_term = tokens.reasoning_tokens as f64 / 1_000_000.0 * rate;
    }
    let mut write5m_term = 0.0;
    let mut write_rest_term = 0.0;
    if tokens.cache_creation_tokens > 0 {
        let mut rate = p.cache_creation_per_1m;
        if rate == 0.0 {
            rate = p.input_per_1m;
        }
        let mut hourly = tokens.cache_creation_1h_tokens;
        if hourly > tokens.cache_creation_tokens {
            hourly = tokens.cache_creation_tokens;
        }
        if hourly > 0 {
            // 2x input over 1.25x input is exactly 1.6x the 5-minute rate.
            write5m_term = hourly as f64 / 1_000_000.0 * rate * 8.0 / 5.0;
        }
        write_rest_term = (tokens.cache_creation_tokens - hourly) as f64 / 1_000_000.0 * rate;
    }

    let mut total = input_term;
    total += cached_term;
    total += output_term;
    total += reasoning_term;
    total += write5m_term;
    total += write_rest_term;
    (
        CostBreakdown {
            prompt_cost: input_term + cached_term + write5m_term + write_rest_term,
            completion_cost: output_term + reasoning_term,
        },
        total,
    )
}

/// CalculateCost is the Go port of upstream calculateCostFromTokens.
pub fn calculate_cost(tokens: &TokenCounts, p: &ModelPricing) -> f64 {
    let (_, total) = calculate_cost_breakdown(tokens, p);
    total
}

/// EstimateCostBreakdown resolves the rates for a model and prices a request.
pub fn estimate_cost_breakdown(
    provider: &str,
    model: &str,
    tokens: &TokenCounts,
) -> (CostBreakdown, f64, bool) {
    let (p, ok) = get_pricing_for_model(provider, model);
    if !ok {
        return (
            CostBreakdown {
                prompt_cost: 0.0,
                completion_cost: 0.0,
            },
            0.0,
            false,
        );
    }
    let (bd, total) = calculate_cost_breakdown(tokens, &p);
    (bd, total, true)
}

/// EstimateCost resolves the rates for a model and prices a request against them.
pub fn estimate_cost(provider: &str, model: &str, tokens: &TokenCounts) -> f64 {
    let (p, ok) = get_pricing_for_model(provider, model);
    if !ok {
        return 0.0;
    }
    calculate_cost(tokens, &p)
}

/// GetPricing returns the rates for a model (exposed for external use / testing).
pub fn get_pricing(provider: &str, model: &str) -> (ModelPricing, bool) {
    get_pricing_for_model(provider, model)
}

// ---------------------------------------------------------------------------
// User pricing overlay
// ---------------------------------------------------------------------------

/// SetUserPricingOverrides replaces the overlay wholesale.
pub fn set_user_pricing_overrides(o: UserPricingOverrides) {
    let mut norm = UserPricingOverrides::with_capacity(o.len());
    for (provider, models) in o {
        let p = provider.trim().to_lowercase();
        if p.is_empty() || models.is_empty() {
            continue;
        }
        let mut row = HashMap::with_capacity(models.len());
        for (model, rates) in models {
            let m = model.trim().to_lowercase();
            if m.is_empty() || rates == ModelPricing::default() {
                continue;
            }
            row.insert(m, rates);
        }
        if !row.is_empty() {
            norm.insert(p, row);
        }
    }
    *USER_PRICING_MU.write().unwrap() = Some(norm);
}

/// LookupUserPricing resolves an operator price for provider/model.
pub fn lookup_user_pricing(provider: &str, model: &str) -> (ModelPricing, bool) {
    let guard = USER_PRICING_MU.read().unwrap();
    let overlay = guard.as_ref();
    let Some(overlay) = overlay else {
        return (ModelPricing::default(), false);
    };
    if overlay.is_empty() || provider.is_empty() || model.is_empty() {
        return (ModelPricing::default(), false);
    }
    let lower_provider = provider.to_lowercase();
    let row = overlay
        .get(lower_provider.as_str())
        .or_else(|| overlay.get(lower_provider.trim_end_matches("-cn")));
    let Some(row) = row else {
        return (ModelPricing::default(), false);
    };
    let lower = model.to_lowercase();
    let keys = [
        lower.clone(),
        lower.replace('.', "-"),
        tail_after_slash(&lower),
    ];
    for key in keys.iter() {
        if key.is_empty() {
            continue;
        }
        if let Some(p) = row.get(key.as_str()) {
            return (p.clone(), true);
        }
    }
    (ModelPricing::default(), false)
}

fn tail_after_slash(s: &str) -> String {
    if let Some(idx) = s.rfind('/') {
        return s[idx + 1..].to_string();
    }
    s.to_string()
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

/// FormatPerTokenPrice formats a per-1M rate as a per-token string.
pub fn format_per_token_price(rate_per_1m: f64) -> String {
    if rate_per_1m == 0.0 {
        return "0".to_string();
    }
    let per_token = rate_per_1m / 1_000_000.0;
    let mut str = format!("{per_token:.12}");
    str = str.trim_end_matches('0').to_string();
    str = str.trim_end_matches('.').to_string();
    if str.is_empty() {
        return "0".to_string();
    }
    str
}

pub struct OpenRouterPricing {
    pub prompt: String,
    pub completion: String,
    pub input_cache_read: Option<String>,
    pub input_cache_write: Option<String>,
    pub input: f64,
    pub output: f64,
    pub cached: Option<f64>,
    pub cache_creation: Option<f64>,
    pub reasoning: Option<f64>,
}

pub fn build_open_router_pricing(provider: &str, model: &str) -> Option<OpenRouterPricing> {
    let clean_model = model.to_lowercase();
    if is_free_model(model) || clean_model.ends_with("-free") || clean_model.ends_with(":free") {
        return Some(OpenRouterPricing {
            prompt: "0".to_string(),
            completion: "0".to_string(),
            input_cache_read: None,
            input_cache_write: None,
            input: 0.0,
            output: 0.0,
            cached: None,
            cache_creation: None,
            reasoning: None,
        });
    }
    let (p, ok) = get_pricing_for_model(provider, model);
    if !ok {
        return None;
    }
    let mut res = OpenRouterPricing {
        prompt: format_per_token_price(p.input_per_1m),
        completion: format_per_token_price(p.output_per_1m),
        input_cache_read: None,
        input_cache_write: None,
        input: p.input_per_1m,
        output: p.output_per_1m,
        cached: None,
        cache_creation: None,
        reasoning: None,
    };
    if p.cached_per_1m > 0.0 {
        res.input_cache_read = Some(format_per_token_price(p.cached_per_1m));
        res.cached = Some(p.cached_per_1m);
    }
    if p.cache_creation_per_1m > 0.0 {
        res.input_cache_write = Some(format_per_token_price(p.cache_creation_per_1m));
        res.cache_creation = Some(p.cache_creation_per_1m);
    }
    if p.reasoning_per_1m > 0.0 {
        res.reasoning = Some(p.reasoning_per_1m);
    }
    Some(res)
}

// ---------------------------------------------------------------------------
// Pricing data tables (subset of upstream tables.go)
// ---------------------------------------------------------------------------

static MODEL_PRICING: &[(&str, ModelPricing)] = &[
    (
        "MiniMax-M2.1",
        ModelPricing {
            input_per_1m: 0.5,
            output_per_1m: 2.0,
            cached_per_1m: 0.25,
            reasoning_per_1m: 3.0,
            cache_creation_per_1m: 0.5,
            long_context: None,
        },
    ),
    (
        "claude-3-5-sonnet-20241022",
        ModelPricing {
            input_per_1m: 3.0,
            output_per_1m: 15.0,
            cached_per_1m: 1.5,
            reasoning_per_1m: 15.0,
            cache_creation_per_1m: 3.0,
            long_context: None,
        },
    ),
    (
        "claude-haiku-4-5-20251001",
        ModelPricing {
            input_per_1m: 1.0,
            output_per_1m: 5.0,
            cached_per_1m: 0.1,
            reasoning_per_1m: 5.0,
            cache_creation_per_1m: 1.25,
            long_context: None,
        },
    ),
    (
        "claude-haiku-4.5",
        ModelPricing {
            input_per_1m: 0.5,
            output_per_1m: 2.5,
            cached_per_1m: 0.05,
            reasoning_per_1m: 3.75,
            cache_creation_per_1m: 0.5,
            long_context: None,
        },
    ),
    (
        "claude-haiku-5-5",
        ModelPricing {
            input_per_1m: 0.1,
            output_per_1m: 0.5,
            cached_per_1m: 0.01,
            reasoning_per_1m: 0.5,
            cache_creation_per_1m: 0.125,
            long_context: Some(LongContextPricing {
                threshold: 100_000,
                input_per_1m: 0.5,
                output_per_1m: 2.5,
                cached_per_1m: 0.05,
                reasoning_per_1m: 2.5,
                cache_creation_per_1m: 0.625,
            }),
        },
    ),
    (
        "claude-opus-4-20250514",
        ModelPricing {
            input_per_1m: 15.0,
            output_per_1m: 25.0,
            cached_per_1m: 7.5,
            reasoning_per_1m: 112.5,
            cache_creation_per_1m: 15.0,
            long_context: None,
        },
    ),
    (
        "claude-opus-4-5-20251101",
        ModelPricing {
            input_per_1m: 5.0,
            output_per_1m: 25.0,
            cached_per_1m: 0.5,
            reasoning_per_1m: 25.0,
            cache_creation_per_1m: 6.25,
            long_context: None,
        },
    ),
    (
        "claude-opus-5-5",
        ModelPricing {
            input_per_1m: 4.0,
            output_per_1m: 20.0,
            cached_per_1m: 0.2,
            reasoning_per_1m: 20.0,
            cache_creation_per_1m: 5.0,
            long_context: None,
        },
    ),
    (
        "claude-sonnet-4-5-20250929",
        ModelPricing {
            input_per_1m: 3.0,
            output_per_1m: 15.0,
            cached_per_1m: 0.3,
            reasoning_per_1m: 15.0,
            cache_creation_per_1m: 3.75,
            long_context: None,
        },
    ),
    (
        "deepseek-v4-pro",
        ModelPricing {
            input_per_1m: 0.66,
            output_per_1m: 1.98,
            cached_per_1m: 0.022,
            reasoning_per_1m: 1.98,
            cache_creation_per_1m: 0.66,
            long_context: None,
        },
    ),
    (
        "deepseek-v4.1-flash",
        ModelPricing {
            input_per_1m: 0.14,
            output_per_1m: 0.28,
            cached_per_1m: 0.0028,
            reasoning_per_1m: 0.28,
            cache_creation_per_1m: 0.14,
            long_context: None,
        },
    ),
    (
        "gemini-4-carbon",
        ModelPricing {
            input_per_1m: 2.0,
            output_per_1m: 10.0,
            cached_per_1m: 0.1,
            reasoning_per_1m: 10.0,
            cache_creation_per_1m: 0.1875,
            long_context: None,
        },
    ),
    (
        "gpt-4o",
        ModelPricing {
            input_per_1m: 2.5,
            output_per_1m: 10.0,
            cached_per_1m: 1.25,
            reasoning_per_1m: 15.0,
            cache_creation_per_1m: 2.5,
            long_context: None,
        },
    ),
    (
        "gpt-5.6-sol",
        ModelPricing {
            input_per_1m: 5.0,
            output_per_1m: 30.0,
            cached_per_1m: 0.5,
            reasoning_per_1m: 30.0,
            cache_creation_per_1m: 5.0,
            long_context: None,
        },
    ),
    (
        "gpt-6.2-sol",
        ModelPricing {
            input_per_1m: 2.0,
            output_per_1m: 10.0,
            cached_per_1m: 0.1,
            reasoning_per_1m: 10.0,
            cache_creation_per_1m: 2.5,
            long_context: Some(LongContextPricing {
                threshold: 272_000,
                input_per_1m: 4.0,
                output_per_1m: 15.0,
                cached_per_1m: 0.2,
                reasoning_per_1m: 15.0,
                cache_creation_per_1m: 5.0,
            }),
        },
    ),
    (
        "gpt-6-luna",
        ModelPricing {
            input_per_1m: 0.1,
            output_per_1m: 0.5,
            cached_per_1m: 0.01,
            reasoning_per_1m: 0.5,
            cache_creation_per_1m: 0.125,
            long_context: Some(LongContextPricing {
                threshold: 272_000,
                input_per_1m: 0.2,
                output_per_1m: 0.75,
                cached_per_1m: 0.02,
                reasoning_per_1m: 0.75,
                cache_creation_per_1m: 0.25,
            }),
        },
    ),
    (
        "mistral-large-latest",
        ModelPricing {
            input_per_1m: 2.0,
            output_per_1m: 6.0,
            cached_per_1m: 0.0,
            reasoning_per_1m: 0.0,
            cache_creation_per_1m: 0.0,
            long_context: None,
        },
    ),
    (
        "mistral-embed",
        ModelPricing {
            input_per_1m: 0.1,
            output_per_1m: 0.0,
            cached_per_1m: 0.0,
            reasoning_per_1m: 0.0,
            cache_creation_per_1m: 0.0,
            long_context: None,
        },
    ),
];

static PROVIDER_PRICING: &[(&str, &[(&str, ModelPricing)])] = &[
    (
        "commandcode",
        &[
            (
                "claude-sonnet-5",
                ModelPricing {
                    input_per_1m: 2.0,
                    output_per_1m: 10.0,
                    cached_per_1m: 0.2,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 2.5,
                    long_context: None,
                },
            ),
            (
                "claude-opus-5",
                ModelPricing {
                    input_per_1m: 5.0,
                    output_per_1m: 25.0,
                    cached_per_1m: 0.5,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 6.25,
                    long_context: None,
                },
            ),
            (
                "deepseek/deepseek-v4-pro",
                ModelPricing {
                    input_per_1m: 0.66,
                    output_per_1m: 1.98,
                    cached_per_1m: 0.022,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 0.0,
                    long_context: None,
                },
            ),
            (
                "deepseek/deepseek-v4-flash",
                ModelPricing {
                    input_per_1m: 0.15,
                    output_per_1m: 0.6,
                    cached_per_1m: 0.003,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 0.0,
                    long_context: None,
                },
            ),
            (
                "Qwen/Qwen3.8-Flash",
                ModelPricing {
                    input_per_1m: 0.16,
                    output_per_1m: 0.47,
                    cached_per_1m: 0.016,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 0.0,
                    long_context: None,
                },
            ),
            (
                "typesafe/jev",
                ModelPricing {
                    input_per_1m: 0.042,
                    output_per_1m: 0.0,
                    cached_per_1m: 0.0,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 0.0,
                    long_context: None,
                },
            ),
        ],
    ),
    (
        "cmc",
        &[
            (
                "claude-sonnet-5",
                ModelPricing {
                    input_per_1m: 2.0,
                    output_per_1m: 10.0,
                    cached_per_1m: 0.2,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 2.5,
                    long_context: None,
                },
            ),
            (
                "deepseek/deepseek-v4-pro",
                ModelPricing {
                    input_per_1m: 0.66,
                    output_per_1m: 1.98,
                    cached_per_1m: 0.022,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 0.0,
                    long_context: None,
                },
            ),
            (
                "Qwen/Qwen3.8-Flash",
                ModelPricing {
                    input_per_1m: 0.16,
                    output_per_1m: 0.47,
                    cached_per_1m: 0.016,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 0.0,
                    long_context: None,
                },
            ),
        ],
    ),
];

static PATTERN_PRICING: &[(&str, ModelPricing)] = &[
    (
        "*-codex",
        ModelPricing {
            input_per_1m: 1.75,
            output_per_1m: 14.0,
            cached_per_1m: 0.175,
            reasoning_per_1m: 14.0,
            cache_creation_per_1m: 1.75,
            long_context: None,
        },
    ),
    (
        "*-codex-xhigh",
        ModelPricing {
            input_per_1m: 1.75,
            output_per_1m: 14.0,
            cached_per_1m: 0.175,
            reasoning_per_1m: 14.0,
            cache_creation_per_1m: 1.75,
            long_context: None,
        },
    ),
    (
        "codex-*",
        ModelPricing {
            input_per_1m: 1.75,
            output_per_1m: 14.0,
            cached_per_1m: 0.175,
            reasoning_per_1m: 14.0,
            cache_creation_per_1m: 1.75,
            long_context: None,
        },
    ),
    (
        "gpt-4*",
        ModelPricing {
            input_per_1m: 2.5,
            output_per_1m: 10.0,
            cached_per_1m: 1.25,
            reasoning_per_1m: 15.0,
            cache_creation_per_1m: 2.5,
            long_context: None,
        },
    ),
];

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get_pricing_for_model_parity() {
        let tests = [
            (
                "canonical model",
                "anthropic",
                "claude-sonnet-4-5-20250929",
                ModelPricing {
                    input_per_1m: 3.0,
                    output_per_1m: 15.0,
                    cached_per_1m: 0.3,
                    reasoning_per_1m: 15.0,
                    cache_creation_per_1m: 3.75,
                    long_context: None,
                },
                true,
            ),
            (
                "openai model",
                "openai",
                "gpt-4o",
                ModelPricing {
                    input_per_1m: 2.5,
                    output_per_1m: 10.0,
                    cached_per_1m: 1.25,
                    reasoning_per_1m: 15.0,
                    cache_creation_per_1m: 2.5,
                    long_context: None,
                },
                true,
            ),
            (
                "mistral large",
                "mistral",
                "mistral-large-latest",
                ModelPricing {
                    input_per_1m: 2.0,
                    output_per_1m: 6.0,
                    cached_per_1m: 0.0,
                    reasoning_per_1m: 0.0,
                    cache_creation_per_1m: 0.0,
                    long_context: None,
                },
                true,
            ),
            (
                "vendor-prefixed id",
                "cline",
                "deepseek/deepseek-v4.1-flash",
                ModelPricing {
                    input_per_1m: 0.14,
                    output_per_1m: 0.28,
                    cached_per_1m: 0.0028,
                    reasoning_per_1m: 0.28,
                    cache_creation_per_1m: 0.14,
                    long_context: None,
                },
                true,
            ),
            (
                "a free namespace never inherits a paid rate",
                "cline",
                "cline-free/deepseek-v4.1-flash",
                ModelPricing::default(),
                true,
            ),
            (
                "an unpriced model",
                "x",
                "totally-unknown-model",
                ModelPricing::default(),
                false,
            ),
            (
                "an empty model",
                "openai",
                "",
                ModelPricing::default(),
                false,
            ),
        ];

        for (name, provider, model, want, found) in tests {
            let (got, got_found) = get_pricing_for_model(provider, model);
            assert_eq!(
                got_found, found,
                "{name}: found = {got_found}, want {found}"
            );
            if found {
                assert_eq!(got, want, "{name}: pricing = {got:?}, want {want:?}");
            }
        }
    }

    #[test]
    fn test_calculate_cost_parity() {
        let tokens = TokenCounts {
            prompt_tokens: 1_000_000,
            completion_tokens: 1_000_000,
            cached_tokens: 250_000,
            cache_creation_tokens: 50_000,
            reasoning_tokens: 100_000,
            ..Default::default()
        };

        let tests = [
            (
                "anthropic sonnet",
                "anthropic",
                "claude-sonnet-4-5-20250929",
                18.8625,
            ),
            ("openai gpt-4o", "openai", "gpt-4o", 13.6875),
            (
                "vendor-prefixed deepseek",
                "cline",
                "deepseek/deepseek-v4.1-flash",
                0.4137,
            ),
            (
                "free namespace",
                "cline",
                "cline-free/deepseek-v4.1-flash",
                0.0,
            ),
            ("unpriced model", "x", "totally-unknown-model", 0.0),
        ];

        for (name, provider, model, want) in tests {
            let got = estimate_cost(provider, model, &tokens);
            assert!(
                (got - want).abs() < 1e-9,
                "{name}: cost = {got}, want {want}"
            );
        }
    }

    #[test]
    fn test_calculate_cost_cache_is_subset_of_prompt() {
        // cached tokens are taken out of the input rate
        let p = ModelPricing {
            input_per_1m: 10.0,
            output_per_1m: 0.0,
            cached_per_1m: 1.0,
            ..Default::default()
        };
        let got = calculate_cost(
            &TokenCounts {
                prompt_tokens: 1_000_000,
                cached_tokens: 1_000_000,
                ..Default::default()
            },
            &p,
        );
        assert_eq!(got, 1.0, "the whole prompt was a cache read");

        // cached falls back to the input rate
        let p = ModelPricing {
            input_per_1m: 2.0,
            output_per_1m: 0.0,
            ..Default::default()
        };
        let got = calculate_cost(
            &TokenCounts {
                prompt_tokens: 0,
                cached_tokens: 1_000_000,
                ..Default::default()
            },
            &p,
        );
        assert_eq!(got, 2.0);

        // reasoning falls back to the output rate
        let p = ModelPricing {
            input_per_1m: 0.0,
            output_per_1m: 4.0,
            ..Default::default()
        };
        let got = calculate_cost(
            &TokenCounts {
                prompt_tokens: 0,
                reasoning_tokens: 500_000,
                ..Default::default()
            },
            &p,
        );
        assert_eq!(got, 2.0);

        // cache creation falls back to the input rate
        let p = ModelPricing {
            input_per_1m: 6.0,
            output_per_1m: 0.0,
            ..Default::default()
        };
        let got = calculate_cost(
            &TokenCounts {
                prompt_tokens: 0,
                cache_creation_tokens: 1_000_000,
                ..Default::default()
            },
            &p,
        );
        assert_eq!(got, 6.0);

        // a negative remainder floors at zero
        let p = ModelPricing {
            input_per_1m: 3.0,
            cached_per_1m: 0.0,
            ..Default::default()
        };
        let got = calculate_cost(
            &TokenCounts {
                prompt_tokens: 10,
                cached_tokens: 40,
                ..Default::default()
            },
            &p,
        );
        let want = 40.0 / 1_000_000.0 * 3.0;
        assert!(
            (got - want).abs() < 1e-12,
            "cost = {got}, want {want} (cache reads only)"
        );
    }

    #[test]
    fn test_estimate_cost_zero_tokens() {
        let cost = estimate_cost("openai", "gpt-4o", &TokenCounts::default());
        assert_eq!(cost, 0.0);
    }

    #[test]
    fn test_match_pricing_pattern() {
        let tests = [
            ("*-codex-xhigh", "gpt-5.3-codex-xhigh", true),
            ("*-codex", "gpt-5.3-codex", true),
            ("*-codex", "gpt-5.3-codex-spark", false),
            ("codex-*", "codex-mini", true),
            ("gpt-4*", "gpt-4o", true),
            ("gpt-4o", "GPT-4O", true), // case-insensitive
            ("*gpt-4", "vendor/scoped/gpt-4", true),
        ];
        for (pattern, model, want) in tests {
            let got = match_pricing_pattern(pattern, model);
            assert_eq!(
                got, want,
                "match_pricing_pattern({pattern:?}, {model:?}) = {got}, want {want}"
            );
        }
    }

    #[test]
    fn test_match_pricing_pattern_agrees_with_split_version() {
        let patterns = [
            "*",
            "**",
            "***",
            "",
            "a*",
            "*b",
            "a*b",
            "a**b",
            "*a*",
            "a*b*c",
            "a*b*",
            "*-codex",
            "*-codex-xhigh",
            "gpt-4*",
            "GPT-4*",
            "*gpt-4",
            "gpt-4o",
            "vendor/*/x*",
            "claude-*-sonnet-*",
            "*-*-*-*-*",
            "a*b*c*d",
        ];
        let models = [
            "",
            "a",
            "b",
            "ab",
            "ba",
            "aabbcc",
            "gpt-4o",
            "GPT-4O",
            "gpt-5.3-codex",
            "gpt-5.3-codex-spark",
            "GPT-5.3-Codex",
            "vendor/scoped/gpt-4",
            "claude-3-5-sonnet-20241022",
            "a1b2c3",
            "xbx",
            "codex-mini",
            "CODE-X",
        ];
        for pattern in patterns {
            for model in models {
                let want = match_pricing_pattern_split(pattern, model);
                let got = match_pricing_pattern(pattern, model);
                assert_eq!(
                    got, want,
                    "match_pricing_pattern({pattern:?}, {model:?}) = {got}, split version = {want}"
                );
            }
        }
    }

    fn match_pricing_pattern_split(pattern: &str, model: &str) -> bool {
        let parts: Vec<&str> = pattern.split('*').collect();
        if parts.len() == 1 {
            return parts[0].eq_ignore_ascii_case(model);
        }
        let mut rest = model;
        if !rest.to_lowercase().starts_with(&parts[0].to_lowercase()) {
            return false;
        }
        rest = &rest[parts[0].len()..];
        for part in parts.iter().take(parts.len().saturating_sub(1)).skip(1) {
            let part = part.to_lowercase();
            let rest_lower = rest.to_lowercase();
            let idx = rest_lower.find(&part);
            match idx {
                Some(idx) => rest = &rest[idx + part.len()..],
                None => return false,
            }
        }
        let last = parts.last().unwrap().to_lowercase();
        rest.to_lowercase().ends_with(&last)
    }

    #[test]
    fn test_strip_pricing_suffix() {
        let tests = [
            ("codex", "gpt-6-sol[1m]", "gpt-6-sol"),
            ("cx", "gpt-6-sol[1m]", "gpt-6-sol"),
            ("codex", "gpt-6-sol-review", "gpt-6-sol"),
            ("codex", "gpt-6-sol[1m]-review", "gpt-6-sol"),
            ("codex", "codex-auto-review", "codex-auto-review"),
            (
                "codex",
                "vendor/gpt-6-sol-review",
                "vendor/gpt-6-sol-review",
            ),
            ("openai", "gpt-6-sol-review", "gpt-6-sol-review"),
            (
                "cline",
                "cline-free/gpt-6-sol-review",
                "cline-free/gpt-6-sol-review",
            ),
            ("codex", "gpt-6-sol", "gpt-6-sol"),
        ];
        for (provider, model, want) in tests {
            let got = strip_pricing_suffix(provider, model);
            assert_eq!(
                got, want,
                "strip_pricing_suffix({provider:?}, {model:?}) = {got:?}, want {want:?}"
            );
        }
    }

    #[test]
    fn test_calculate_cost_long_context_tier() {
        // claude-haiku-5-5 crosses 100k
        let (p, found) = get_pricing_for_model("anthropic", "claude-haiku-5-5");
        assert!(found);
        let above = calculate_cost(
            &TokenCounts {
                prompt_tokens: 100_001,
                ..Default::default()
            },
            &p,
        );
        let want_above = 100_001.0 / 1_000_000.0 * 0.5;
        assert!(
            (above - want_above).abs() < 1e-9,
            "prompt 100001 cost = {above}, want {want_above} (tier rate)"
        );
        let at_bound = calculate_cost(
            &TokenCounts {
                prompt_tokens: 100_000,
                ..Default::default()
            },
            &p,
        );
        let want_at_bound = 100_000.0 / 1_000_000.0 * 0.1;
        assert!(
            (at_bound - want_at_bound).abs() < 1e-9,
            "prompt 100000 cost = {at_bound}, want {want_at_bound} (standard rate, threshold is exclusive)"
        );
    }

    #[test]
    fn test_calculate_cost_one_hour_cache_write_prices_higher() {
        let (p, ok) = get_pricing("anthropic", "claude-opus-5-5");
        assert!(ok, "opus pricing missing");
        const WRITE: i32 = 1_000_000;
        let all_five = calculate_cost(
            &TokenCounts {
                cache_creation_tokens: WRITE,
                ..Default::default()
            },
            &p,
        );
        let all_hour = calculate_cost(
            &TokenCounts {
                cache_creation_tokens: WRITE,
                cache_creation_1h_tokens: WRITE,
                ..Default::default()
            },
            &p,
        );
        let want = all_five * 8.0 / 5.0;
        assert!(
            (all_hour - want).abs() < 1e-9,
            "1h write = {all_hour}, want {want} (1.6x of {all_five})"
        );
        // A split larger than the total cannot bill more than the total.
        let over = calculate_cost(
            &TokenCounts {
                cache_creation_tokens: WRITE,
                cache_creation_1h_tokens: WRITE * 3,
                ..Default::default()
            },
            &p,
        );
        assert!(
            (over - all_hour).abs() < 1e-9,
            "clamped 1h = {over}, want {all_hour}"
        );
    }

    #[test]
    fn test_get_pricing_for_model_suffix_fallback() {
        // gpt-6.2-sol[1m] is not in the table; the base is.
        let (got, found) = get_pricing_for_model("codex", "gpt-6.2-sol[1m]");
        assert!(found, "gpt-6.2-sol[1m] not found");
        let want_base = resolve_pricing_exact("openai", "gpt-6.2-sol");
        assert!(want_base.1, "gpt-6.2-sol not priced in openai table");
        assert_eq!(got, want_base.0);

        // codex-auto-review keeps its review suffix
        let (got, found) = get_pricing_for_model("codex", "codex-auto-review");
        assert!(found);
        assert_eq!(
            got.input_per_1m, 1.75,
            "codex-auto-review input = {}, want 1.75",
            got.input_per_1m
        );
    }

    #[test]
    fn test_deepseek_v4_pro_off_peak_pricing() {
        let (p, ok) = get_pricing_for_model("nvidia", "deepseek-ai/deepseek-v4-pro");
        assert!(ok, "deepseek-v4-pro missing from pricing table");
        assert_eq!(p.input_per_1m, 0.66);
        assert_eq!(p.output_per_1m, 1.98);
        assert_eq!(p.cached_per_1m, 0.022);
        assert_eq!(p.reasoning_per_1m, 1.98);
        assert_eq!(p.cache_creation_per_1m, 0.66);
    }

    #[test]
    fn test_command_code_pricing_omp_parity() {
        let cases = [
            ("claude-sonnet-5", 2.0, 10.0, 0.2),
            ("deepseek/deepseek-v4-pro", 0.66, 1.98, 0.022),
            ("Qwen/Qwen3.8-Flash", 0.16, 0.47, 0.016),
            ("typesafe/jev", 0.042, 0.0, 0.0),
        ];
        for (model, in_rate, out_rate, cache_rate) in cases {
            let (p, ok) = get_pricing_for_model("commandcode", model);
            assert!(ok, "model {model} missing from commandcode pricing");
            assert_eq!(p.input_per_1m, in_rate, "{model} input rate");
            assert_eq!(p.output_per_1m, out_rate, "{model} output rate");
            assert_eq!(p.cached_per_1m, cache_rate, "{model} cache rate");
        }

        // Alias cmc resolves same rates
        let (p, ok) = get_pricing_for_model("cmc", "claude-sonnet-5");
        assert!(ok, "cmc alias failed to resolve pricing");
        assert_eq!(p.input_per_1m, 2.0, "cmc input rate");
    }

    #[test]
    fn test_calculate_cost_long_context_cache_inclusive() {
        let (p, ok) = get_pricing_for_model("anthropic", "claude-haiku-5-5");
        assert!(ok, "claude-haiku-5-5 not priced");
        const PROMPT: i32 = 110_000;
        const CACHED: i32 = 90_000;
        // 20k at tier input 0.5 + 90k at tier cached 0.05
        let want = 20_000.0 / 1_000_000.0 * 0.5 + 90_000.0 / 1_000_000.0 * 0.05;
        let got = calculate_cost(
            &TokenCounts {
                prompt_tokens: PROMPT,
                cached_tokens: CACHED,
                ..Default::default()
            },
            &p,
        );
        assert!((got - want).abs() < 1e-9, "cost = {got}, want {want}");

        // At or below the threshold the same split uses the standard rates.
        let want_standard = 10_000.0 / 1_000_000.0 * 0.1 + 90_000.0 / 1_000_000.0 * 0.01;
        let got_standard = calculate_cost(
            &TokenCounts {
                prompt_tokens: 100_000,
                cached_tokens: 90_000,
                ..Default::default()
            },
            &p,
        );
        assert!(
            (got_standard - want_standard).abs() < 1e-9,
            "standard cost = {got_standard}, want {want_standard}"
        );
    }

    #[test]
    fn test_calculate_cost_long_context_falls_back_to_base_rates() {
        let p = ModelPricing {
            input_per_1m: 5.0,
            output_per_1m: 10.0,
            cached_per_1m: 0.5,
            reasoning_per_1m: 10.0,
            cache_creation_per_1m: 1.25,
            long_context: Some(LongContextPricing {
                threshold: 1000,
                input_per_1m: 9.0,
                output_per_1m: 20.0,
                cached_per_1m: 0.0,
                reasoning_per_1m: 0.0,
                cache_creation_per_1m: 0.0,
            }),
        };
        // tier sets input/output only; cached falls back to 0.5, reasoning to 10, cache creation to 1.25
        let got = calculate_cost(
            &TokenCounts {
                prompt_tokens: 2000,
                completion_tokens: 1000,
                cached_tokens: 1000,
                cache_creation_tokens: 500,
                reasoning_tokens: 500,
                ..Default::default()
            },
            &p,
        );
        // prompt 2000 cache-inclusive: 500 non-cached@9 + 1000 cached@0.5,
        // output 1000@20, cache write 500@1.25, reasoning 500@10
        let want = 500.0 / 1_000_000.0 * 9.0
            + 1000.0 / 1_000_000.0 * 0.5
            + 1000.0 / 1_000_000.0 * 20.0
            + 500.0 / 1_000_000.0 * 1.25
            + 500.0 / 1_000_000.0 * 10.0;
        assert!(
            (got - want).abs() < 1e-9,
            "cost = {got}, want {want} (partial tier falls back to base rates)"
        );
    }

    #[test]
    fn test_calculate_cost_without_long_context() {
        let p = ModelPricing {
            input_per_1m: 3.0,
            output_per_1m: 15.0,
            cached_per_1m: 0.3,
            reasoning_per_1m: 15.0,
            cache_creation_per_1m: 3.75,
            long_context: None,
        };
        let tokens = TokenCounts {
            prompt_tokens: 1_000_000,
            completion_tokens: 1_000_000,
            cached_tokens: 250_000,
            cache_creation_tokens: 50_000,
            reasoning_tokens: 100_000,
            ..Default::default()
        };
        let got = calculate_cost(&tokens, &p);
        assert!((got - 18.8625).abs() < 1e-9, "cost = {got}, want 18.8625");
    }
}
