//! The Rust port of `internal/tracing`.
//!
//! Tracing: spans, latency percentiles, JSON output.

use serde_json::{json, Value};

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Span is one completed upstream request.
#[derive(Debug, Clone)]
pub struct Span {
    pub provider: String,
    pub model: String,
    pub status: String,
    pub duration_ms: i64,
    pub ttft_ms: i64,
    pub at: i64,
}

static SPANS: Mutex<Vec<Span>> = Mutex::new(Vec::new());
static LIMIT: usize = 2000;
static START_T: OnceLock<i64> = OnceLock::new();


/// Record appends a span, trimming the ring to limit.
pub fn record(s: Value) -> Result<(), String> {
    let provider = s.get("provider").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let model = s.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let status = s.get("status").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let duration_ms = s.get("durationMs").and_then(|v| v.as_i64()).unwrap_or(0);
    let ttft_ms = s.get("ttftMs").and_then(|v| v.as_i64()).unwrap_or(0);
    let at = s.get("at").and_then(|v| v.as_i64()).unwrap_or(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64);

    let span = Span {
        provider,
        model,
        status,
        duration_ms,
        ttft_ms,
        at,
    };

    let mut spans = SPANS.lock().map_err(|e| e.to_string())?;
    spans.push(span);
    if spans.len() > LIMIT {
        let offset = spans.len() - LIMIT;
        spans.drain(..offset);
    }
    Ok(())
}

/// Recent returns the last n spans (n <= 0 returns all kept).
pub fn recent(n: i64) -> Result<Vec<Value>, String> {
    let spans = SPANS.lock().map_err(|e| e.to_string())?;
    let result: Vec<Value> = if n <= 0 || (n as usize) >= spans.len() {
        spans
            .iter()
            .map(|s| {
                json!({
                    "provider": s.provider,
                    "model": s.model,
                    "status": s.status,
                    "durationMs": s.duration_ms,
                    "ttftMs": s.ttft_ms,
                    "at": s.at,
                })
            })
            .collect()
    } else {
        let start = spans.len() - n as usize;
        spans[start..]
            .iter()
            .map(|s| {
                json!({
                    "provider": s.provider,
                    "model": s.model,
                    "status": s.status,
                    "durationMs": s.duration_ms,
                    "ttftMs": s.ttft_ms,
                    "at": s.at,
                })
            })
            .collect()
    };
    Ok(result)
}

/// LatencyStats is the per-provider+model latency summary.
#[derive(Debug, Clone)]
struct LatencyStats {
    key: String,
    count: i64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    errors: i64,
    last_at: i64,
    uptime_secs: i64,
}

/// LatencyByKey aggregates spans into per provider+model latency stats.
pub fn latency_by_key() -> Result<Vec<Value>, String> {
    let spans = SPANS.lock().map_err(|e| e.to_string())?;
    let spans_vec: Vec<Span> = spans.iter().cloned().collect();
    let mut buckets: HashMap<String, Vec<i64>> = HashMap::new();
    let mut errs: HashMap<String, i64> = HashMap::new();
    let mut last: HashMap<String, i64> = HashMap::new();

    for s in &spans_vec {
        let key = format!("{}/{}", s.provider, s.model);
        buckets.entry(key.clone()).or_default().push(s.duration_ms);
        if s.status != "200" {
            *errs.entry(key.clone()).or_insert(0) += 1;
        }
        if s.at > *last.get(&key).unwrap_or(&0) {
            last.insert(key.clone(), s.at);
        }
    }

    let mut out: Vec<LatencyStats> = Vec::new();
    for (key, durs) in &buckets {
        let mut sorted: Vec<i64> = durs.clone();
        sorted.sort();
        let p50 = percentile(&sorted, 50.0);
        let p95 = percentile(&sorted, 95.0);
        let p99 = percentile(&sorted, 99.0);
        out.push(LatencyStats {
            key: key.clone(),
            count: durs.len() as i64,
            p50_ms: p50,
            p95_ms: p95,
            p99_ms: p99,
            errors: *errs.get(key).unwrap_or(&0),
            last_at: *last.get(key).unwrap_or(&0),
            uptime_secs: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64
                    - *START_T.get_or_init(|| SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64),
        });
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(out
        .iter()
        .map(|s| {
            json!({
                "key": s.key,
                "count": s.count,
                "p50Ms": s.p50_ms,
                "p95Ms": s.p95_ms,
                "p99Ms": s.p99_ms,
                "errors": s.errors,
                "lastAt": s.last_at,
                "uptimeSecs": s.uptime_secs,
            })
        })
        .collect())
}

/// percentile returns the p-th percentile of durations (0..100).
fn percentile(durs: &[i64], p: f64) -> f64 {
    if durs.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<i64> = durs.to_vec();
    sorted.sort();
    let idx = (p / 100.0 * sorted.len() as f64).ceil() as usize - 1;
    let idx = if idx >= sorted.len() { sorted.len() - 1 } else { idx };
    sorted[idx] as f64
}

/// JSON renders the recent-traces payload.
pub fn json(n: i64) -> Result<Value, String> {
    let spans = SPANS.lock().map_err(|e| e.to_string())?;
    let recent_spans: Vec<Value> = if n <= 0 || (n as usize) >= spans.len() {
        spans
            .iter()
            .map(|s| {
                json!({
                    "provider": s.provider,
                    "model": s.model,
                    "status": s.status,
                    "durationMs": s.duration_ms,
                    "ttftMs": s.ttft_ms,
                    "at": s.at,
                })
            })
            .collect()
    } else {
        let start = spans.len() - n as usize;
        spans[start..]
            .iter()
            .map(|s| {
                json!({
                    "provider": s.provider,
                    "model": s.model,
                    "status": s.status,
                    "durationMs": s.duration_ms,
                    "ttftMs": s.ttft_ms,
                    "at": s.at,
                })
            })
            .collect()
    };
    let latency = latency_by_key()?;
    Ok(json!({
        "spans": recent_spans,
        "latency": latency,
    }))
}
