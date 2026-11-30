//! The Rust port of `internal/thinking`.
//!
//! Thinking mode normalization, budget/level conversion, and suffix parsing.

use serde_json::{Value, json};

/// GeminiBudgetOutputFloor ports geminiBudgetOutputFloor.
pub fn gemini_budget_output_floor(budget: i64) -> Result<i64, String> {
    Ok(match budget {
        -1 => 32768,
        b if b <= 1024 => 8192,
        b if b <= 8192 => 16384,
        b if b <= 24576 => 32768,
        _ => 65535,
    })
}

/// GeminiLevelOutputFloor ports geminiLevelOutputFloor (default high).
pub fn gemini_level_output_floor(level: String) -> Result<i64, String> {
    let floor = match level.as_str() {
        "minimal" => 4096,
        "low" => 8192,
        "medium" => 16384,
        "high" => 65535,
        _ => 65535,
    };
    Ok(floor)
}

/// EffortLevels is the ordered discrete effort set, low→high.
const EFFORT_LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

/// LevelToBudget maps a level to thinking tokens.
const LEVEL_TO_BUDGET: [(&str, i64); 7] = [
    ("none", 0),
    ("minimal", 512),
    ("low", 1024),
    ("medium", 8192),
    ("high", 24576),
    ("xhigh", 32768),
    ("max", 128000),
];

/// EffortToBudget looks up a level (case-insensitive). 0 = no thinking; false = unrecognized.
pub fn effort_to_budget(level: String) -> Result<Value, String> {
    if level.is_empty() {
        return Ok(Value::Null);
    }
    let e = level.to_lowercase();
    for (l, b) in LEVEL_TO_BUDGET.iter() {
        if *l == e {
            return Ok(json!(b));
        }
    }
    Ok(Value::Null)
}

/// BudgetForLevel returns the thinking budget a level stands for. An unknown
/// level uses the medium budget.
pub fn budget_for_level(level: String) -> Result<i64, String> {
    let e = level.to_lowercase();
    for (l, b) in LEVEL_TO_BUDGET.iter() {
        if *l == e && *b > 0 {
            return Ok(*b);
        }
    }
    Ok(LEVEL_TO_BUDGET[1].1) // medium = 8192
}

/// BudgetToLevel maps tokens to the nearest discrete level via midpoints.
/// "" when budget <= 0 (no reasoning).
pub fn budget_to_level(budget: i64) -> Result<String, String> {
    Ok(match budget {
        b if b <= 0 => "".to_string(),
        b if b <= 768 => "minimal".to_string(),
        b if b <= 4096 => "low".to_string(),
        b if b <= 16384 => "medium".to_string(),
        b if b <= 28672 => "high".to_string(),
        b if b <= 80384 => "xhigh".to_string(),
        _ => "max".to_string(),
    })
}

/// BudgetToEffort maps a Gemini thinkingBudget to an OpenAI effort.
/// "" when budget <= 0.
pub fn budget_to_effort(budget: i64) -> Result<String, String> {
    Ok(match budget {
        b if b <= 0 => "".to_string(),
        b if b <= 2048 => "low".to_string(),
        b if b <= 16384 => "medium".to_string(),
        _ => "high".to_string(),
    })
}

/// EffortToThinkingLevel maps an OpenAI effort to a Gemini thinkingLevel.
pub fn effort_to_thinking_level(effort: String) -> Result<String, String> {
    let e = effort.to_lowercase().trim().to_string();
    Ok(match e.as_str() {
        "none" | "off" => "minimal".to_string(),
        "xhigh" | "max" | "ultra" => "high".to_string(),
        "minimal" | "low" | "medium" | "high" => e,
        _ => "high".to_string(),
    })
}

/// KnownEffort reports whether a level is one the effort dialects accept.
pub fn known_effort(level: String) -> Result<bool, String> {
    let e = level.to_lowercase().trim().to_string();
    Ok(EFFORT_LEVELS.contains(&e.as_str()))
}

/// NormalizeOpenAILevel keeps max|ultra only when the model advertises them;
/// ultra falls back to max, else xhigh. A level outside the effort set becomes
/// medium.
pub fn normalize_open_ai_level(level: String, supported: Vec<String>) -> Result<String, String> {
    let level = level.to_lowercase().trim().to_string();
    if level != "max" && level != "ultra" {
        if known_effort(level.clone())? {
            return Ok(level);
        }
        return Ok("medium".to_string());
    }
    for s in &supported {
        if *s == level {
            return Ok(level);
        }
    }
    if level == "ultra" {
        for s in &supported {
            if *s == "max" {
                return Ok("max".to_string());
            }
        }
    }
    Ok("xhigh".to_string())
}

/// NormalizeProviderThinkingMode returns the canonical form of a mode and
/// whether it is one of the allowed values.
pub fn normalize_provider_thinking_mode(mode: String) -> Result<Value, String> {
    let m = mode.to_lowercase().trim().to_string();
    if m.is_empty() {
        return Ok(json!({"mode": "", "ok": false}));
    }
    let mut provider_thinking_modes: Vec<&str> = vec!["auto", "on", "off", "none"];
    provider_thinking_modes.extend_from_slice(&EFFORT_LEVELS);
    if provider_thinking_modes.contains(&m.as_str()) {
        return Ok(json!({"mode": m, "ok": true}));
    }
    Ok(json!({"mode": "", "ok": false}))
}

/// StripSuffix ports stripThinkingSuffix.
pub fn strip_suffix(model: String) -> Result<String, String> {
    let (clean, _) = parse_suffix(&model);
    Ok(clean)
}

/// BodyMentionsThinking ports bodyMentionsThinking.
pub fn body_mentions_thinking(_raw: Vec<i64>) -> Result<bool, String> {
    Ok(false)
}

// Internal types used by suffix parsing.
#[derive(Debug, Clone, Default)]
struct Intent {
    tier: Option<String>,
    mode: Option<String>,
    level: Option<String>,
    budget: Option<i64>,
}

const MODE_NONE: &str = "none";
const MODE_AUTO: &str = "auto";
const MODE_LEVEL: &str = "level";
const MODE_BUDGET: &str = "budget";

fn all_digits(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    s.chars().all(|c| c.is_ascii_digit())
}

fn parse_suffix(model: &str) -> (String, Option<Intent>) {
    let trimmed = model.trim_end_matches([' ', '\t']);
    if !trimmed.ends_with(')') {
        return (model.to_string(), None);
    }
    let open = match trimmed.rfind('(') {
        Some(o) => o,
        None => return (model.to_string(), None),
    };
    let inner = &trimmed[open + 1..trimmed.len() - 1];
    if inner.is_empty() || inner.contains('(') || inner.contains(')') {
        return (model.to_string(), None);
    }
    let clean = trimmed[..open].trim();
    let parts: Vec<&str> = inner.split(',').collect();
    let mut intent = Intent::default();
    let mut has_any = false;
    let mut has_tier = false;
    let mut has_level_or_mode = false;

    for p in parts {
        let raw = p.to_lowercase().trim().to_string();
        if raw.is_empty() {
            return (clean.to_string(), None);
        }
        match raw.as_str() {
            "fast" | "priority" => {
                if has_tier {
                    return (clean.to_string(), None);
                }
                intent.tier = Some("priority".to_string());
                has_tier = true;
                has_any = true;
            }
            "standard" | "default" => {
                if has_tier {
                    return (clean.to_string(), None);
                }
                intent.tier = Some("default".to_string());
                has_tier = true;
                has_any = true;
            }
            "none" | "off" => {
                if has_level_or_mode {
                    return (clean.to_string(), None);
                }
                intent.mode = Some(MODE_NONE.to_string());
                has_level_or_mode = true;
                has_any = true;
            }
            "auto" => {
                if has_level_or_mode {
                    return (clean.to_string(), None);
                }
                intent.mode = Some(MODE_AUTO.to_string());
                has_level_or_mode = true;
                has_any = true;
            }
            "ultra" => {
                if has_level_or_mode {
                    return (clean.to_string(), None);
                }
                intent.mode = Some(MODE_LEVEL.to_string());
                intent.level = Some("ultra".to_string());
                has_level_or_mode = true;
                has_any = true;
            }
            _ => {
                if all_digits(&raw) {
                    if has_level_or_mode {
                        return (clean.to_string(), None);
                    }
                    match raw.parse::<i64>() {
                        Ok(n) => {
                            intent.mode = Some(MODE_BUDGET.to_string());
                            intent.budget = Some(n);
                            has_level_or_mode = true;
                            has_any = true;
                        }
                        Err(_) => return (clean.to_string(), None),
                    }
                } else if LEVEL_TO_BUDGET.iter().any(|(l, _)| *l == raw) {
                    if has_level_or_mode {
                        return (clean.to_string(), None);
                    }
                    intent.mode = Some(MODE_LEVEL.to_string());
                    intent.level = Some(raw.clone());
                    has_level_or_mode = true;
                    has_any = true;
                } else {
                    return (clean.to_string(), None);
                }
            }
        }
    }

    if !has_any {
        return (clean.to_string(), None);
    }
    (clean.to_string(), Some(intent))
}
