//! The Rust port of `internal/db/cache_analytics.go`.
//! Prompt cache analytics aggregation on Repo.

use crate::Repo;
use analyticsrange_rs::Window;
use pricing_rs::get_pricing_for_model;

/// PromptCacheProviderStats holds per-provider cache metrics.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PromptCacheProviderStats {
    pub requests: i64,
    pub total_requests: i64,
    pub cached_requests: i64,
    pub input_tokens: i64,
    pub cached_tokens: i64,
    pub cache_creation_tokens: i64,
}

/// PromptCacheModelStats holds per-model cache metrics.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PromptCacheModelStats {
    pub requests: i64,
    pub total_requests: i64,
    pub cached_requests: i64,
    pub input_tokens: i64,
    pub cached_tokens: i64,
    pub cache_creation_tokens: i64,
}

/// PromptCacheMetrics holds overall prompt cache statistics.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PromptCacheMetrics {
    pub total_requests: i64,
    pub requests_with_cache_control: i64,
    pub total_input_tokens: i64,
    pub total_cached_tokens: i64,
    pub total_cache_creation_tokens: i64,
    pub tokens_saved: i64,
    pub estimated_cost_saved: f64,
    pub by_provider: std::collections::HashMap<String, PromptCacheProviderStats>,
    pub by_model: std::collections::HashMap<String, PromptCacheModelStats>,
    pub last_updated: String,
    pub period: String,
    pub truncated_providers: i32,
    pub truncated_models: i32,
}

/// CacheTrendPoint holds a bucketed hourly cache trend point.
#[derive(Debug, Clone)]
pub struct CacheTrendPoint {
    pub timestamp: String,
    pub requests: i64,
    pub cached_requests: i64,
    pub input_tokens: i64,
    pub cached_tokens: i64,
    pub cache_creation_tokens: i64,
}

const DEFAULT_AVG_INPUT_PRICE_PER_MILLION: f64 = 3.0;
const DEFAULT_CACHE_SAVINGS_DISCOUNT: f64 = 0.9;
const MAX_BREAKDOWN_GROUPS: i32 = 50;

/// cacheScanRow is one usageHistory row reduced to the numbers the cache
/// analytics need, with the JSON token payloads already resolved in SQL.
#[derive(Debug, Clone)]
struct CacheScanRow {
    provider: String,
    model: String,
    input_tokens: i64,
    cached_tokens: i64,
    creation_tokens: i64,
}

/// cacheBucket accumulates one provider, model or provider/model group.
#[derive(Debug, Clone, Default)]
struct CacheBucket {
    requests: i64,
    cached_requests: i64,
    input_tokens: i64,
    cached_tokens: i64,
    creation_tokens: i64,
}

impl CacheBucket {
    fn add(&mut self, row: &CacheScanRow) {
        self.requests += 1;
        self.input_tokens += row.input_tokens;
        self.cached_tokens += row.cached_tokens;
        self.creation_tokens += row.creation_tokens;
        if row.cached_tokens > 0 || row.creation_tokens > 0 {
            self.cached_requests += 1;
        }
    }
}

impl Repo {
    /// GetPromptCacheMetrics aggregates prompt cache statistics from usageHistory.
    pub fn get_prompt_cache_metrics(&self, win: &Window) -> crate::Result<PromptCacheMetrics> {
        let mut metrics = PromptCacheMetrics {
            by_provider: std::collections::HashMap::new(),
            by_model: std::collections::HashMap::new(),
            last_updated: crate::repos::now_utc(),
            period: win.label(""),
            ..Default::default()
        };

        let mut by_provider: std::collections::HashMap<String, CacheBucket> =
            std::collections::HashMap::new();
        let mut by_model: std::collections::HashMap<String, CacheBucket> =
            std::collections::HashMap::new();
        let mut by_pair: std::collections::HashMap<(String, String), CacheBucket> =
            std::collections::HashMap::new();

        let (where_clause, args) = history_window_where(win);

        let sql_cached_tokens_expr = "CASE WHEN tokens IS NOT NULL AND json_valid(tokens) THEN CAST(COALESCE(json_extract(tokens, '$.cached_tokens'), json_extract(tokens, '$.cache_read_input_tokens'), 0) AS INTEGER) ELSE 0 END";
        let sql_cache_creation_tokens_expr = "CASE WHEN tokens IS NOT NULL AND json_valid(tokens) AND CAST(COALESCE(json_extract(tokens, '$.cache_creation_input_tokens'), json_extract(tokens, '$.cache_creation_tokens'), 0) AS INTEGER) > 0 THEN CAST(COALESCE(json_extract(tokens, '$.cache_creation_input_tokens'), json_extract(tokens, '$.cache_creation_tokens'), 0) AS INTEGER) WHEN tokens IS NOT NULL AND json_valid(tokens) AND promptTokens > CAST(COALESCE(json_extract(tokens, '$.cached_tokens'), json_extract(tokens, '$.cache_read_input_tokens'), 0) AS INTEGER) AND CAST(COALESCE(json_extract(tokens, '$.cached_tokens'), json_extract(tokens, '$.cache_read_input_tokens'), 0) AS INTEGER) > 0 THEN promptTokens - CAST(COALESCE(json_extract(tokens, '$.cached_tokens'), json_extract(tokens, '$.cache_read_input_tokens'), 0) AS INTEGER) ELSE 0 END";

        let query = format!(
            "SELECT COALESCE(provider, 'unknown'), COALESCE(model, 'unknown'), COALESCE(promptTokens, 0), {}, {} FROM usageHistory {}",
            sql_cached_tokens_expr, sql_cache_creation_tokens_expr, where_clause
        );

        let result = self.db().query_params(query.as_str(), &args)?;
        for row in result.rows() {
            let row = CacheScanRow {
                provider: match &row[0] {
                    crate::GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                model: match &row[1] {
                    crate::GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                input_tokens: match &row[2] {
                    crate::GraphValue::Integer(n) => *n,
                    crate::GraphValue::Real(f) => *f as i64,
                    _ => 0,
                },
                cached_tokens: match &row[3] {
                    crate::GraphValue::Integer(n) => *n,
                    crate::GraphValue::Real(f) => *f as i64,
                    _ => 0,
                },
                creation_tokens: match &row[4] {
                    crate::GraphValue::Integer(n) => *n,
                    crate::GraphValue::Real(f) => *f as i64,
                    _ => 0,
                },
            };

            metrics.total_requests += 1;
            metrics.total_input_tokens += row.input_tokens;
            metrics.total_cached_tokens += row.cached_tokens;
            metrics.total_cache_creation_tokens += row.creation_tokens;
            if row.cached_tokens > 0 || row.creation_tokens > 0 {
                metrics.requests_with_cache_control += 1;
            }

            accumulate(&mut by_provider, row.provider.clone(), &row);
            accumulate(&mut by_model, row.model.clone(), &row);
            accumulate_pair(
                &mut by_pair,
                (row.provider.clone(), row.model.clone()),
                &row,
            );
        }

        metrics.tokens_saved = metrics.total_cached_tokens;
        metrics.estimated_cost_saved =
            estimate_cache_savings(&by_pair, metrics.total_cached_tokens);

        let provider_names = ranked_bucket_names(&by_provider, MAX_BREAKDOWN_GROUPS as usize);
        let model_names = ranked_bucket_names(&by_model, MAX_BREAKDOWN_GROUPS as usize);

        metrics.truncated_providers = (by_provider.len() - provider_names.len()) as i32;
        metrics.truncated_models = (by_model.len() - model_names.len()) as i32;

        for name in &provider_names {
            if let Some(b) = by_provider.get(name) {
                metrics.by_provider.insert(name.clone(), provider_stats(b));
            }
        }
        for name in &model_names {
            if let Some(b) = by_model.get(name) {
                metrics.by_model.insert(name.clone(), model_stats(b));
            }
        }

        Ok(metrics)
    }

    /// GetPromptCacheTrend returns hourly cache metrics bucketed over the window.
    pub fn get_prompt_cache_trend(&self, win: &Window) -> crate::Result<Vec<CacheTrendPoint>> {
        if win.unbounded() {
            return Ok(Vec::new());
        }

        let (where_clause, args) = history_window_where(win);

        let sql_cached_tokens_expr = "CASE WHEN tokens IS NOT NULL AND json_valid(tokens) THEN CAST(COALESCE(json_extract(tokens, '$.cached_tokens'), json_extract(tokens, '$.cache_read_input_tokens'), 0) AS INTEGER) ELSE 0 END";
        let sql_cache_creation_tokens_expr = "CASE WHEN tokens IS NOT NULL AND json_valid(tokens) AND CAST(COALESCE(json_extract(tokens, '$.cache_creation_input_tokens'), json_extract(tokens, '$.cache_creation_tokens'), 0) AS INTEGER) > 0 THEN CAST(COALESCE(json_extract(tokens, '$.cache_creation_input_tokens'), json_extract(tokens, '$.cache_creation_tokens'), 0) AS INTEGER) WHEN tokens IS NOT NULL AND json_valid(tokens) AND promptTokens > CAST(COALESCE(json_extract(tokens, '$.cached_tokens'), json_extract(tokens, '$.cache_read_input_tokens'), 0) AS INTEGER) AND CAST(COALESCE(json_extract(tokens, '$.cached_tokens'), json_extract(tokens, '$.cache_read_input_tokens'), 0) AS INTEGER) > 0 THEN promptTokens - CAST(COALESCE(json_extract(tokens, '$.cached_tokens'), json_extract(tokens, '$.cache_read_input_tokens'), 0) AS INTEGER) ELSE 0 END";

        let trend_query = format!(
            "SELECT strftime('%Y-%m-%dT%H:00:00Z', timestamp) as bucket, COUNT(*) as requests, SUM(CASE WHEN ({}) > 0 OR ({}) > 0 THEN 1 ELSE 0 END) as cachedRequests, COALESCE(SUM(promptTokens), 0) as inputTokens, COALESCE(SUM({}), 0) as cachedTokens, COALESCE(SUM({}), 0) as cacheCreationTokens FROM usageHistory {} GROUP BY bucket ORDER BY bucket ASC",
            sql_cached_tokens_expr,
            sql_cache_creation_tokens_expr,
            sql_cached_tokens_expr,
            sql_cache_creation_tokens_expr,
            where_clause
        );

        let result = self.db().query_params(trend_query.as_str(), &args)?;
        let mut points = Vec::new();
        for row in result.rows() {
            let bucket = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let requests = match &row[1] {
                crate::GraphValue::Integer(n) => *n,
                crate::GraphValue::Real(f) => *f as i64,
                _ => 0,
            };
            let cached_requests = match &row[2] {
                crate::GraphValue::Integer(n) => *n,
                crate::GraphValue::Real(f) => *f as i64,
                _ => 0,
            };
            let input_tokens = match &row[3] {
                crate::GraphValue::Integer(n) => *n,
                crate::GraphValue::Real(f) => *f as i64,
                _ => 0,
            };
            let cached_tokens = match &row[4] {
                crate::GraphValue::Integer(n) => *n,
                crate::GraphValue::Real(f) => *f as i64,
                _ => 0,
            };
            let cache_creation_tokens = match &row[5] {
                crate::GraphValue::Integer(n) => *n,
                crate::GraphValue::Real(f) => *f as i64,
                _ => 0,
            };
            points.push(CacheTrendPoint {
                timestamp: bucket,
                requests,
                cached_requests,
                input_tokens,
                cached_tokens,
                cache_creation_tokens,
            });
        }
        Ok(points)
    }
}

/// historyWindowWhere renders a window's cutoff as a WHERE fragment bound to its
/// argument, or an empty string for the unbounded window.
fn history_window_where(win: &Window) -> (String, Vec<crate::JsonValue>) {
    if win.unbounded() {
        return (String::new(), Vec::new());
    }
    let cutoff = win
        .cutoff()
        .map(|dt| dt.format("%+").to_string())
        .unwrap_or_default();
    (
        "WHERE timestamp >= ?".to_string(),
        vec![crate::JsonValue::String(cutoff)],
    )
}

fn accumulate<K: std::cmp::Eq + std::hash::Hash>(
    buckets: &mut std::collections::HashMap<K, CacheBucket>,
    key: K,
    row: &CacheScanRow,
) {
    let b = buckets.entry(key).or_default();
    b.add(row);
}

fn accumulate_pair<K: std::cmp::Eq + std::hash::Hash>(
    buckets: &mut std::collections::HashMap<K, CacheBucket>,
    key: K,
    row: &CacheScanRow,
) {
    let b = buckets.entry(key).or_default();
    b.add(row);
}

fn ranked_bucket_names(
    buckets: &std::collections::HashMap<String, CacheBucket>,
    limit: usize,
) -> Vec<String> {
    let mut names: Vec<String> = buckets.keys().cloned().collect();
    names.sort_by(|a, b| {
        let ba = buckets.get(a).unwrap();
        let bb = buckets.get(b).unwrap();
        if ba.cached_tokens != bb.cached_tokens {
            bb.cached_tokens.cmp(&ba.cached_tokens)
        } else {
            a.cmp(b)
        }
    });
    if names.len() > limit {
        names.truncate(limit);
    }
    names
}

fn provider_stats(b: &CacheBucket) -> PromptCacheProviderStats {
    PromptCacheProviderStats {
        requests: b.requests,
        total_requests: b.requests,
        cached_requests: b.cached_requests,
        input_tokens: b.input_tokens,
        cached_tokens: b.cached_tokens,
        cache_creation_tokens: b.creation_tokens,
    }
}

fn model_stats(b: &CacheBucket) -> PromptCacheModelStats {
    PromptCacheModelStats {
        requests: b.requests,
        total_requests: b.requests,
        cached_requests: b.cached_requests,
        input_tokens: b.input_tokens,
        cached_tokens: b.cached_tokens,
        cache_creation_tokens: b.creation_tokens,
    }
}

fn estimate_cache_savings(
    by_pair: &std::collections::HashMap<(String, String), CacheBucket>,
    total_cached_tokens: i64,
) -> f64 {
    let mut total: f64 = 0.0;
    for (pair, b) in by_pair {
        if b.cached_tokens <= 0 {
            continue;
        }
        let provider = &pair.0;
        let model = &pair.1;
        let pricing = get_pricing_for_model(provider.clone(), model.clone());
        let mp = match pricing {
            Ok(v) => v,
            Err(_) => continue,
        };
        let input_per_1m = mp
            .get("input_per_1m")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let cached_per_1m = mp
            .get("cached_per_1m")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let mut diff = input_per_1m - cached_per_1m;
        if diff <= 0.0 {
            diff = input_per_1m * DEFAULT_CACHE_SAVINGS_DISCOUNT;
        }
        if diff <= 0.0 {
            diff = DEFAULT_AVG_INPUT_PRICE_PER_MILLION * DEFAULT_CACHE_SAVINGS_DISCOUNT;
        }
        total += (b.cached_tokens as f64 / 1_000_000.0) * diff;
    }
    if total > 0.0 {
        return (total * 100.0).round() / 100.0;
    }
    let saved_dollars = (total_cached_tokens as f64 / 1_000_000.0)
        * DEFAULT_AVG_INPUT_PRICE_PER_MILLION
        * DEFAULT_CACHE_SAVINGS_DISCOUNT;
    (saved_dollars * 100.0).round() / 100.0
}
