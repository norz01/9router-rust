//! The Rust port of `internal/usagetracker/quota_parsers.go`.
//! Provider quota payload parsers for Codex, GLM, Zed, and Groq.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// QuotaWindow represents a single usage limit/window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub remaining_percentage: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_unlimited: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Default for QuotaWindow {
    fn default() -> Self {
        Self {
            remaining_percentage: 0.0,
            used_tokens: None,
            limit_tokens: None,
            used_count: None,
            limit_count: None,
            is_unlimited: None,
            reset_at: None,
            message: None,
        }
    }
}

/// ProviderQuotaInfo represents aggregated quota information for an account.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderQuotaInfo {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub limit_reached: bool,
    pub quotas: HashMap<String, QuotaWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<Map<String, Value>>,
}

/// ParseCodexUsageQuotas extracts standard, review, and Spark rate limit windows from Codex usage payload.
pub fn parse_codex_usage_quotas(data: &[u8]) -> Result<ProviderQuotaInfo, String> {
    let raw: Map<String, Value> =
        serde_json::from_slice(data).map_err(|e| format!("unmarshal codex usage: {e}"))?;

    let mut quotas: HashMap<String, QuotaWindow> = HashMap::new();

    // Helper to extract windows from a rate limit object
    let append_windows =
        |prefix: &str, limit_obj: Option<&Value>, quotas: &mut HashMap<String, QuotaWindow>| {
            let limit_map = match limit_obj.and_then(|v| v.as_object()) {
                Some(m) => m,
                None => return,
            };

            // Primary window / session
            let session_key = if prefix.is_empty() {
                "session".to_string()
            } else {
                format!("{prefix}_session")
            };
            if let Some(primary) = limit_map.get("primary_window").and_then(|v| v.as_object()) {
                quotas.insert(session_key, extract_window(primary));
            } else if let Some(sess) = limit_map.get("session").and_then(|v| v.as_object()) {
                quotas.insert(session_key, extract_window(sess));
            }

            // Secondary window / weekly
            let weekly_key = if prefix.is_empty() {
                "weekly".to_string()
            } else {
                format!("{prefix}_weekly")
            };
            if let Some(secondary) = limit_map
                .get("secondary_window")
                .and_then(|v| v.as_object())
            {
                quotas.insert(weekly_key, extract_window(secondary));
            } else if let Some(weekly) = limit_map.get("weekly").and_then(|v| v.as_object()) {
                quotas.insert(weekly_key, extract_window(weekly));
            }
        };

    // 1. Normal rate limits
    let normal_limit = raw.get("rate_limit").or_else(|| raw.get("rate_limits"));
    append_windows("", normal_limit, &mut quotas);

    // Check rate_limits_by_limit_id for codex
    if quotas.is_empty() {
        if let Some(by_limit) = raw
            .get("rate_limits_by_limit_id")
            .and_then(|v| v.as_object())
        {
            if let Some(codex) = by_limit.get("codex") {
                append_windows("", Some(codex), &mut quotas);
            }
        }
    }

    // 2. Review rate limits
    let review_limit = raw.get("review_rate_limit");
    append_windows("review", review_limit, &mut quotas);

    // Check rate_limits_by_limit_id for review
    if let Some(by_limit) = raw
        .get("rate_limits_by_limit_id")
        .and_then(|v| v.as_object())
    {
        if let Some(review) = by_limit.get("review") {
            append_windows("review", Some(review), &mut quotas);
        }
    }

    // 3. Spark rate limits
    let mut spark_limit: Option<&Value> = None;
    if let Some(s) = raw.get("spark_rate_limit") {
        spark_limit = Some(s);
    } else if let Some(s) = raw.get("gpt_5_3_codex_spark_rate_limit") {
        spark_limit = Some(s);
    } else if let Some(by_limit) = raw
        .get("rate_limits_by_limit_id")
        .and_then(|v| v.as_object())
    {
        spark_limit = by_limit
            .get("gpt-5.3-codex-spark")
            .or_else(|| by_limit.get("gpt_5_3_codex_spark"))
            .or_else(|| by_limit.get("spark"));
    } else if let Some(addl) = raw.get("additional_rate_limits").and_then(|v| v.as_array()) {
        for item in addl {
            if let Some(im) = item.as_object() {
                let name = im.get("limit_name").and_then(|v| v.as_str()).unwrap_or("");
                if name.to_lowercase().contains("spark") {
                    spark_limit = Some(item);
                    break;
                }
            }
        }
    }
    append_windows("spark", spark_limit, &mut quotas);

    let plan = raw
        .get("plan_type")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();

    Ok(ProviderQuotaInfo {
        provider: "codex".to_string(),
        plan: Some(plan),
        limit_reached: false,
        quotas,
        raw: Some(raw),
    })
}

/// extractWindow maps a JSON rate-limit window object to a QuotaWindow.
fn extract_window(m: &Map<String, Value>) -> QuotaWindow {
    let mut qw = QuotaWindow::default();

    let remaining = m
        .get("remaining_fraction")
        .and_then(|v| v.as_f64())
        .map(|rem| rem * 100.0)
        .or_else(|| m.get("remaining_percentage").and_then(|v| v.as_f64()))
        .or_else(|| {
            let used = m.get("used_tokens").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let limit = m
                .get("limit_tokens")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            if limit > 0.0 {
                qw.used_tokens = Some(used as i64);
                qw.limit_tokens = Some(limit as i64);
                Some((1.0 - (used / limit)) * 100.0)
            } else {
                None
            }
        });

    if let Some(rem) = remaining {
        qw.remaining_percentage = clamp_percentage(rem);
    }

    if let Some(reset_str) = m.get("reset_time").and_then(|v| v.as_str()) {
        if !reset_str.is_empty() {
            qw.reset_at = Some(reset_str.to_string());
        }
    } else if let Some(reset_sec) = m.get("reset_after_seconds").and_then(|v| v.as_f64()) {
        if reset_sec > 0.0 {
            let reset_at =
                std::time::SystemTime::now() + std::time::Duration::from_secs(reset_sec as u64);
            qw.reset_at = Some(format_rfc3339(reset_at));
        }
    }

    qw
}

/// ParseGLMUsageQuotas parses multi-interval and credit-based GLM quota payloads.
pub fn parse_glm_usage_quotas(data: &[u8]) -> Result<ProviderQuotaInfo, String> {
    let raw: Map<String, Value> =
        serde_json::from_slice(data).map_err(|e| format!("unmarshal glm usage: {e}"))?;

    let mut quotas: HashMap<String, QuotaWindow> = HashMap::new();

    if let Some(limits) = raw.get("limits").and_then(|v| v.as_array()) {
        for item in limits {
            let m = match item.as_object() {
                Some(o) => o,
                None => continue,
            };
            let limit_type = m.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let unit = m.get("unit").and_then(|v| v.as_str()).unwrap_or("");

            let mut key = "session".to_string();
            if unit.contains("7d") || unit.contains("week") {
                key = "weekly".to_string();
            } else if limit_type == "CREDIT_LIMIT" {
                key = "credits".to_string();
            }

            let mut qw = extract_window(m);
            if limit_type == "CREDIT_LIMIT" {
                if let Some(total) = m.get("total_credits").and_then(|v| v.as_f64()) {
                    qw.limit_count = Some(total as i64);
                }
                if let Some(used) = m.get("used_credits").and_then(|v| v.as_f64()) {
                    qw.used_count = Some(used as i64);
                }
            }
            quotas.insert(key, qw);
        }
    }

    let plan = raw
        .get("plan")
        .and_then(|v| v.as_str())
        .unwrap_or("Free")
        .to_string();

    Ok(ProviderQuotaInfo {
        provider: "glm".to_string(),
        plan: Some(plan),
        limit_reached: false,
        quotas,
        raw: Some(raw),
    })
}

/// ParseZedUsageQuotas parses Zed account usage.
pub fn parse_zed_usage_quotas(data: &[u8]) -> Result<ProviderQuotaInfo, String> {
    let raw: Map<String, Value> =
        serde_json::from_slice(data).map_err(|e| format!("unmarshal zed usage: {e}"))?;

    let mut quotas: HashMap<String, QuotaWindow> = HashMap::new();

    let plan = raw
        .get("plan")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Free")
        .to_string();

    // Edit predictions quota
    if let Some(edit_pred) = raw.get("edit_predictions").and_then(|v| v.as_object()) {
        let mut qw = QuotaWindow::default();
        let used = edit_pred
            .get("used")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        qw.used_count = Some(used as i64);
        if let Some(limit) = edit_pred.get("limit").and_then(|v| v.as_f64()) {
            if limit > 0.0 {
                qw.limit_count = Some(limit as i64);
                qw.remaining_percentage = (1.0 - (used / limit)) * 100.0;
            } else {
                qw.is_unlimited = Some(true);
                qw.remaining_percentage = 100.0;
            }
        } else {
            qw.is_unlimited = Some(true);
            qw.remaining_percentage = 100.0;
        }
        if let Some(reset_str) = edit_pred.get("reset_at").and_then(|v| v.as_str()) {
            if !reset_str.is_empty() {
                qw.reset_at = Some(reset_str.to_string());
            }
        }
        quotas.insert("edit_predictions".to_string(), qw);
    }

    // Hosted model requests quota
    if let Some(hosted) = raw.get("hosted_model_requests").and_then(|v| v.as_object()) {
        let mut qw = QuotaWindow::default();
        let used = hosted.get("used").and_then(|v| v.as_f64()).unwrap_or(0.0);
        qw.used_count = Some(used as i64);
        if let Some(limit) = hosted.get("limit").and_then(|v| v.as_f64()) {
            if limit > 0.0 {
                qw.limit_count = Some(limit as i64);
                qw.remaining_percentage = (1.0 - (used / limit)) * 100.0;
            } else {
                qw.is_unlimited = Some(true);
                qw.remaining_percentage = 100.0;
            }
        } else {
            qw.is_unlimited = Some(true);
            qw.remaining_percentage = 100.0;
        }
        if let Some(reset_str) = hosted.get("reset_at").and_then(|v| v.as_str()) {
            if !reset_str.is_empty() {
                qw.reset_at = Some(reset_str.to_string());
            }
        }
        quotas.insert("hosted_models".to_string(), qw);
    }

    Ok(ProviderQuotaInfo {
        provider: "zed".to_string(),
        plan: Some(plan),
        limit_reached: false,
        quotas,
        raw: Some(raw),
    })
}

/// ParseGroqQuotasFromHeaders builds quota windows from Groq x-ratelimit headers.
pub fn parse_groq_quotas_from_headers(
    headers: &HashMap<String, String>,
) -> Result<ProviderQuotaInfo, String> {
    let mut quotas: HashMap<String, QuotaWindow> = HashMap::new();

    let parse_quota = |limit_key: &str,
                       remaining_key: &str,
                       reset_key: &str,
                       headers: &HashMap<String, String>|
     -> Option<QuotaWindow> {
        let limit_raw = headers.get(limit_key)?;
        let remaining_raw = headers.get(remaining_key)?;
        let limit: i64 = limit_raw.parse().ok()?;
        let remaining: i64 = remaining_raw.parse().ok()?;
        let used = (limit - remaining).max(0);
        let mut qw = QuotaWindow {
            used_count: Some(used),
            limit_count: Some(limit),
            ..Default::default()
        };
        if let Some(reset_raw) = headers.get(reset_key) {
            if let Ok(d) = parse_groq_duration(reset_raw) {
                let reset_at = std::time::SystemTime::now() + d;
                qw.reset_at = Some(format_rfc3339(reset_at));
            }
        }
        if limit > 0 {
            qw.remaining_percentage = (remaining as f64 / limit as f64) * 100.0;
        }
        qw.remaining_percentage = clamp_percentage(qw.remaining_percentage);
        Some(qw)
    };

    if let Some(qw) = parse_quota(
        "x-ratelimit-limit-requests",
        "x-ratelimit-remaining-requests",
        "x-ratelimit-reset-requests",
        headers,
    ) {
        quotas.insert("requests".to_string(), qw);
    }
    if let Some(qw) = parse_quota(
        "x-ratelimit-limit-tokens",
        "x-ratelimit-remaining-tokens",
        "x-ratelimit-reset-tokens",
        headers,
    ) {
        quotas.insert("tokens".to_string(), qw);
    }

    if quotas.is_empty() {
        let mut raw = Map::new();
        raw.insert(
            "message".to_string(),
            Value::String("Groq rate-limit headers not present".to_string()),
        );
        return Ok(ProviderQuotaInfo {
            provider: "groq".to_string(),
            plan: Some("Groq".to_string()),
            limit_reached: false,
            quotas,
            raw: Some(raw),
        });
    }

    Ok(ProviderQuotaInfo {
        provider: "groq".to_string(),
        plan: Some("Groq".to_string()),
        limit_reached: false,
        quotas,
        raw: None,
    })
}

/// clamp_percentage bounds a float64 percentage value to [0, 100].
pub fn clamp_percentage(p: f64) -> f64 {
    if p < 0.0 {
        0.0
    } else if p > 100.0 {
        100.0
    } else {
        p
    }
}

/// Parse a Groq duration header like "2m59.56s" or "7.66s" into a std::time::Duration.
fn parse_groq_duration(s: &str) -> Result<std::time::Duration, String> {
    // Simple parser for Go duration format: number followed by unit (h, m, s, ms)
    let mut total_secs = 0.0f64;
    let mut s = s;
    while !s.is_empty() {
        // Find the first non-digit, non-dot character (the unit)
        let unit_start = s.find(|c: char| !c.is_ascii_digit() && c != '.');
        let unit_start = match unit_start {
            Some(i) => i,
            None => return Err(format!("invalid duration: {s}")),
        };
        let num_str = &s[..unit_start];
        let num: f64 = num_str
            .parse()
            .map_err(|_| format!("invalid duration number: {num_str}"))?;
        // The unit is 1 or 2 characters starting at unit_start
        let unit_chars: &str = if s[unit_start..].starts_with("ms") {
            &s[unit_start..unit_start + 2]
        } else {
            &s[unit_start..unit_start + 1]
        };
        let multiplier = match unit_chars {
            "h" => 3600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 0.001,
            _ => return Err(format!("unknown duration unit: {unit_chars}")),
        };
        total_secs += num * multiplier;
        s = &s[unit_start + unit_chars.len()..];
    }
    Ok(std::time::Duration::from_secs_f64(total_secs))
}

fn format_rfc3339(t: std::time::SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = secs / 86400;
    let secs_of_day = secs % 86400;
    let mut year = 1970u64;
    let mut remaining_days = days;
    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if remaining_days < days_in_year {
            break;
        }
        remaining_days -= days_in_year;
        year += 1;
    }
    let month_days = [
        31,
        if is_leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 1u64;
    for &md in &month_days {
        if remaining_days < md {
            break;
        }
        remaining_days -= md;
        month += 1;
    }
    let day = remaining_days + 1;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, minute, second
    )
}

fn is_leap_year(year: u64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_codex_usage_quotas_spark() {
        let payload = r#"{
            "plan_type": "Pro",
            "rate_limit": {
                "primary_window": {"remaining_fraction": 0.9, "reset_time": "2026-08-31T20:00:00Z"},
                "secondary_window": {"remaining_fraction": 0.95, "reset_time": "2026-09-07T00:00:00Z"}
            },
            "rate_limits_by_limit_id": {
                "gpt-5.3-codex-spark": {
                    "primary_window": {"remaining_fraction": 0.4, "reset_time": "2026-08-31T20:00:00Z"},
                    "secondary_window": {"remaining_fraction": 0.6, "reset_time": "2026-09-07T00:00:00Z"}
                }
            }
        }"#;

        let info = parse_codex_usage_quotas(payload.as_bytes()).unwrap();
        assert_eq!(info.plan.as_deref(), Some("Pro"));

        if let Some(sess) = info.quotas.get("session") {
            assert!((sess.remaining_percentage - 90.0).abs() < 0.01);
        } else {
            panic!("expected session quota");
        }

        if let Some(spark) = info.quotas.get("spark_session") {
            assert!((spark.remaining_percentage - 40.0).abs() < 0.01);
        } else {
            panic!("expected spark_session quota");
        }

        if let Some(spark_w) = info.quotas.get("spark_weekly") {
            assert!((spark_w.remaining_percentage - 60.0).abs() < 0.01);
        } else {
            panic!("expected spark_weekly quota");
        }
    }

    #[test]
    fn test_parse_glm_usage_quotas_credits() {
        let payload = r#"{
            "plan": "Developer",
            "limits": [
                {
                    "type": "TOKENS_LIMIT",
                    "unit": "5h",
                    "remaining_fraction": 0.8
                },
                {
                    "type": "CREDIT_LIMIT",
                    "unit": "month",
                    "total_credits": 1000,
                    "used_credits": 250,
                    "remaining_fraction": 0.75
                }
            ]
        }"#;

        let info = parse_glm_usage_quotas(payload.as_bytes()).unwrap();
        if let Some(sess) = info.quotas.get("session") {
            assert!((sess.remaining_percentage - 80.0).abs() < 0.01);
        } else {
            panic!("expected session quota");
        }

        if let Some(creds) = info.quotas.get("credits") {
            assert_eq!(creds.limit_count, Some(1000));
            assert_eq!(creds.used_count, Some(250));
        } else {
            panic!("expected credits quota");
        }
    }

    #[test]
    fn test_parse_zed_usage_quotas() {
        let payload = r#"{
            "plan": "Zed Pro",
            "edit_predictions": {
                "used": 150,
                "limit": 500,
                "reset_at": "2026-09-01T00:00:00Z"
            },
            "hosted_model_requests": {
                "used": 42,
                "limit": null,
                "reset_at": "2026-09-01T00:00:00Z"
            }
        }"#;

        let info = parse_zed_usage_quotas(payload.as_bytes()).unwrap();
        assert_eq!(info.plan.as_deref(), Some("Zed Pro"));

        if let Some(edit) = info.quotas.get("edit_predictions") {
            assert_eq!(edit.used_count, Some(150));
            assert_eq!(edit.limit_count, Some(500));
        } else {
            panic!("expected edit_predictions quota");
        }

        if let Some(hosted) = info.quotas.get("hosted_models") {
            assert!(hosted.is_unlimited == Some(true));
            assert_eq!(hosted.used_count, Some(42));
        } else {
            panic!("expected hosted_models quota");
        }
    }

    #[test]
    fn test_parse_groq_quotas_from_headers() {
        let mut headers = HashMap::new();
        headers.insert("x-ratelimit-limit-requests".to_string(), "100".to_string());
        headers.insert(
            "x-ratelimit-remaining-requests".to_string(),
            "90".to_string(),
        );
        headers.insert(
            "x-ratelimit-reset-requests".to_string(),
            "2m59.56s".to_string(),
        );
        headers.insert("x-ratelimit-limit-tokens".to_string(), "10000".to_string());
        headers.insert(
            "x-ratelimit-remaining-tokens".to_string(),
            "8000".to_string(),
        );
        headers.insert("x-ratelimit-reset-tokens".to_string(), "7.66s".to_string());

        let info = parse_groq_quotas_from_headers(&headers).unwrap();
        assert_eq!(info.quotas.len(), 2);

        if let Some(req) = info.quotas.get("requests") {
            assert_eq!(req.used_count, Some(10));
            assert_eq!(req.limit_count, Some(100));
            assert!((req.remaining_percentage - 90.0).abs() < 0.01);
        } else {
            panic!("expected requests quota");
        }

        if let Some(tok) = info.quotas.get("tokens") {
            assert_eq!(tok.used_count, Some(2000));
            assert_eq!(tok.limit_count, Some(10000));
            assert!(tok.reset_at.is_some());
        } else {
            panic!("expected tokens quota");
        }

        // Empty headers
        let empty: HashMap<String, String> = HashMap::new();
        let info2 = parse_groq_quotas_from_headers(&empty).unwrap();
        assert_eq!(info2.quotas.len(), 0);
    }

    #[test]
    fn test_clamp_percentage() {
        assert_eq!(clamp_percentage(-5.0), 0.0);
        assert_eq!(clamp_percentage(120.0), 100.0);
        assert_eq!(clamp_percentage(42.5), 42.5);
    }

    #[test]
    fn test_extract_window_alternate_formats() {
        // Case 1: remaining_percentage
        let mut m = Map::new();
        m.insert("remaining_percentage".to_string(), Value::from(75.0));
        let w1 = extract_window(&m);
        assert!((w1.remaining_percentage - 75.0).abs() < 0.01);

        // Case 2: used_tokens and limit_tokens
        let mut m = Map::new();
        m.insert("used_tokens".to_string(), Value::from(200.0));
        m.insert("limit_tokens".to_string(), Value::from(1000.0));
        let w2 = extract_window(&m);
        assert!((w2.remaining_percentage - 80.0).abs() < 0.01);
        assert_eq!(w2.used_tokens, Some(200));
        assert_eq!(w2.limit_tokens, Some(1000));
    }

    #[test]
    fn test_parse_codex_usage_quotas_invalid() {
        let result = parse_codex_usage_quotas(b"{invalid");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_codex_usage_quotas_review() {
        let payload = r#"{
            "plan_type": "Team",
            "rate_limits_by_limit_id": {
                "review": {
                    "primary_window": {"remaining_fraction": 0.5, "reset_time": "2026-08-31T20:00:00Z"},
                    "secondary_window": {"remaining_fraction": 0.8, "reset_time": "2026-09-07T00:00:00Z"}
                }
            }
        }"#;

        let info = parse_codex_usage_quotas(payload.as_bytes()).unwrap();
        if let Some(rev) = info.quotas.get("review_session") {
            assert!((rev.remaining_percentage - 50.0).abs() < 0.01);
        } else {
            panic!("expected review_session quota");
        }
        if let Some(rev_w) = info.quotas.get("review_weekly") {
            assert!((rev_w.remaining_percentage - 80.0).abs() < 0.01);
        } else {
            panic!("expected review_weekly quota");
        }
    }
}
