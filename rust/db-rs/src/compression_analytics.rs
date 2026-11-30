//! The Rust port of `internal/db/compression_analytics.go`.
//! Compression analytics aggregation on Repo.

use crate::Repo;
use pricing_rs::get_pricing_for_model;

// CompressionAnalyticsRecord represents a single run to record in compressionAnalytics table.
#[derive(Debug, Clone)]
pub struct CompressionAnalyticsRecord {
    pub timestamp: String,
    pub provider: String,
    pub model: String,
    pub mode: String,
    pub original_tokens: i32,
    pub compressed_tokens: i32,
    pub tokens_saved: i32,
    pub duration_ms: i32,
    pub request_id: String,
    pub actual_prompt_tokens: i32,
    pub actual_completion_tokens: i32,
    pub actual_total_tokens: i32,
    pub actual_cache_read_tokens: i32,
    pub actual_cache_write_tokens: i32,
    pub estimated_usd_saved: f64,
    pub skip_reason: String,
}

const DEFAULT_AVG_INPUT_PRICE_PER_MILLION: f64 = 3.0;

impl Repo {
    /// InsertCompressionAnalytics inserts a telemetry record of a compression run.
    pub fn insert_compression_analytics(
        &self,
        rec: &CompressionAnalyticsRecord,
    ) -> crate::Result<()> {
        let timestamp = if rec.timestamp.is_empty() {
            crate::repos::now_utc()
        } else {
            rec.timestamp.clone()
        };
        let mode = if rec.mode.is_empty() {
            "rtk".to_string()
        } else {
            rec.mode.clone()
        };

        let mut estimated_usd_saved = rec.estimated_usd_saved;
        if estimated_usd_saved <= 0.0 && rec.tokens_saved > 0 {
            let mp = get_pricing_for_model(rec.provider.clone(), rec.model.clone());
            let rate = mp
                .ok()
                .and_then(|v| v.get("input_per_1m").and_then(|v| v.as_f64()))
                .unwrap_or(0.0);
            let rate = if rate <= 0.0 {
                DEFAULT_AVG_INPUT_PRICE_PER_MILLION
            } else {
                rate
            };
            estimated_usd_saved =
                ((rec.tokens_saved as f64 / 1_000_000.0) * rate * 100.0).round() / 100.0;
        }

        self.db().execute_params(
            "INSERT INTO compressionAnalytics \
             (timestamp, provider, model, mode, originalTokens, compressedTokens, tokensSaved, \
              durationMs, requestId, actualPromptTokens, actualCompletionTokens, \
              actualTotalTokens, actualCacheReadTokens, actualCacheWriteTokens, estimatedUsdSaved, skipReason) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                crate::JsonValue::String(timestamp),
                crate::JsonValue::String(rec.provider.clone()),
                crate::JsonValue::String(rec.model.clone()),
                crate::JsonValue::String(mode),
                crate::JsonValue::from(rec.original_tokens),
                crate::JsonValue::from(rec.compressed_tokens),
                crate::JsonValue::from(rec.tokens_saved),
                crate::JsonValue::from(rec.duration_ms),
                crate::JsonValue::String(rec.request_id.clone()),
                crate::JsonValue::from(rec.actual_prompt_tokens),
                crate::JsonValue::from(rec.actual_completion_tokens),
                crate::JsonValue::from(rec.actual_total_tokens),
                crate::JsonValue::from(rec.actual_cache_read_tokens),
                crate::JsonValue::from(rec.actual_cache_write_tokens),
                crate::JsonValue::from(estimated_usd_saved),
                crate::JsonValue::String(rec.skip_reason.clone()),
            ],
        )?;
        Ok(())
    }
}
