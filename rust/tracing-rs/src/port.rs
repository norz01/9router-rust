//! The Rust port of `internal/tracing/`: `Span`, `record`, `recent`,
//! `latency_by_key` and `json`.
//!
//! Mirrors the Go package `internal/tracing/`:
//!   - `record(s)` appends a span, defaulting `at` to now, and trims the ring
//!     to the last `limit` (2000) spans.
//!   - `recent(n)` returns the last n spans (n <= 0 returns all kept).
//!   - `latency_by_key()` aggregates p50/p95/p99, error count, last timestamp
//!     and uptime per `provider/model` key, sorted by key.
//!   - `json(n)` renders `{"spans": recent(n), "latency": latency_by_key()}`.
//!
//! `percentile` mirrors Go's `int(math.Ceil(p/100*float64(len))) - 1`; integer
//! ceiling division is bit-identical for the percentile values used (50/95/99)
//! at any realistic length and avoids float rounding.

use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

const LIMIT: usize = 2000;

static TRACING: LazyLock<Tracing> = LazyLock::new(Tracing::new);

struct Tracing {
    state: RwLock<TracingState>,
}

struct TracingState {
    spans: Vec<Span>,
    // start is captured at first access, mirroring Go's package-level
    // `startT = time.Now()` at package init.
    start: SystemTime,
}

impl Tracing {
    fn new() -> Self {
        Self {
            state: RwLock::new(TracingState {
                spans: Vec::new(),
                start: SystemTime::now(),
            }),
        }
    }
}

// Span is one completed upstream request.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Span {
    pub provider: String,
    pub model: String,
    pub status: String,
    pub duration_ms: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub ttft_ms: i64,
    pub at: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// Appends a completed span. A zero `at` defaults to now, matching Go's
/// `time.Now().UnixMilli()`. Keeps the ring trimmed to `limit`.
pub fn record(mut s: Span) {
    if s.at == 0 {
        s.at = i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock is not before the Unix epoch")
                .as_millis(),
        )
        .expect("unix milliseconds since the epoch fit in i64");
    }
    let mut state = TRACING
        .state
        .write()
        .expect("tracing lock is never poisoned");
    state.spans.push(s);
    if state.spans.len() > LIMIT {
        let drop = state.spans.len() - LIMIT;
        state.spans.drain(..drop);
    }
}

/// Returns the last n spans. `n <= 0` returns all kept spans.
pub fn recent(n: i64) -> Vec<Span> {
    let state = TRACING
        .state
        .read()
        .expect("tracing lock is never poisoned");
    let spans = &state.spans;
    let n = match usize::try_from(n) {
        Ok(n) if n > 0 => n,
        _ => return spans.clone(),
    };
    if n >= spans.len() {
        return spans.clone();
    }
    spans[spans.len() - n..].to_vec()
}

/// LatencyStats is the p50/p95/p99 latency summary for one provider+model key.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatencyStats {
    pub key: String,
    pub count: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub errors: i64,
    pub last_at: i64,
    pub uptime_secs: i64,
}

#[derive(Default)]
struct Bucket {
    durs: Vec<i64>,
    errors: i64,
    last: i64,
}

/// Aggregates spans into per provider+model latency stats, sorted by key.
pub fn latency_by_key() -> Vec<LatencyStats> {
    let state = TRACING
        .state
        .read()
        .expect("tracing lock is never poisoned");
    let mut buckets: BTreeMap<String, Bucket> = BTreeMap::new();
    for s in &state.spans {
        let key = format!("{}/{}", s.provider, s.model);
        let b = buckets.entry(key).or_default();
        b.durs.push(s.duration_ms);
        if s.status != "200" {
            b.errors += 1;
        }
        if s.at > b.last {
            b.last = s.at;
        }
    }
    let uptime_secs = state
        .start
        .elapsed()
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    buckets
        .into_iter()
        .map(|(key, b)| LatencyStats {
            key,
            count: b.durs.len(),
            p50_ms: percentile(&b.durs, 50),
            p95_ms: percentile(&b.durs, 95),
            p99_ms: percentile(&b.durs, 99),
            errors: b.errors,
            last_at: b.last,
            uptime_secs,
        })
        .collect()
}

/// `math.Ceil(p/100*float64(len)) - 1` from Go, in integer arithmetic: identical
/// for the percentile values used (50/95/99) at any realistic length.
fn percentile(durs: &[i64], p: usize) -> f64 {
    if durs.is_empty() {
        return 0.0;
    }
    let mut sorted = durs.to_vec();
    sorted.sort_unstable();
    let len = sorted.len();
    let mut idx = (len * p).div_ceil(100); // ceiling of p/100 * len
    idx = idx.saturating_sub(1);
    if idx >= len {
        idx = len - 1;
    }
    sorted[idx] as f64
}

/// `{"spans": recent(n), "latency": latency_by_key()}` as JSON bytes.
pub fn json(n: i64) -> Result<Vec<u8>, serde_json::Error> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Payload {
        spans: Vec<Span>,
        latency: Vec<LatencyStats>,
    }
    serde_json::to_vec(&Payload {
        spans: recent(n),
        latency: latency_by_key(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, MutexGuard};

    use super::*;

    // Rust runs tests in parallel by default; Go runs a package's tests
    // sequentially against the shared state. Serialize with a lock so each test
    // sees a freshly cleared ring, matching Go's sequential semantics.
    fn test_setup() -> MutexGuard<'static, ()> {
        static LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
        let _guard = LOCK.lock().expect("test lock is never poisoned");
        clear();
        _guard
    }

    fn clear() {
        let mut state = TRACING
            .state
            .write()
            .expect("tracing lock is never poisoned");
        state.spans.clear();
        state.start = SystemTime::now();
    }

    #[test]
    fn percentile_empty_returns_zero() {
        let _guard = test_setup();
        assert_eq!(percentile(&[], 95), 0.0);
    }

    #[test]
    fn percentile_matches_go_table() {
        let _guard = test_setup();
        let durs = [100, 200, 300, 400, 500];
        assert_eq!(percentile(&durs, 50), 300.0);
        assert_eq!(percentile(&durs, 95), 500.0);
        assert_eq!(percentile(&durs, 99), 500.0);
        // ceil of a fraction rounds up: p=50 on 4 items -> ceil(2.0)-1 = 1 -> 200.
        let durs = [100, 200, 300, 400];
        assert_eq!(percentile(&durs, 50), 200.0);
    }

    #[test]
    fn record_defaults_at_to_now() {
        let _guard = test_setup();
        record(Span {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            status: "200".into(),
            duration_ms: 100,
            ttft_ms: 0,
            at: 0,
        });
        let spans = recent(0);
        assert_eq!(spans.len(), 1);
        assert!(spans[0].at > 0);
    }

    #[test]
    fn record_and_latency_by_key() {
        let _guard = test_setup();
        record(Span {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            status: "200".into(),
            duration_ms: 100,
            ttft_ms: 0,
            at: 0,
        });
        record(Span {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            status: "200".into(),
            duration_ms: 200,
            ttft_ms: 0,
            at: 0,
        });
        record(Span {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            status: "429".into(),
            duration_ms: 50,
            ttft_ms: 0,
            at: 0,
        });
        record(Span {
            provider: "deepseek".into(),
            model: "v3".into(),
            status: "200".into(),
            duration_ms: 900,
            ttft_ms: 0,
            at: 0,
        });

        let stats = latency_by_key();
        assert_eq!(stats.len(), 2, "expected 2 keys, got {:?}", stats);

        let mut by_key = BTreeMap::new();
        for s in stats {
            by_key.insert(s.key.clone(), s);
        }
        let oai = by_key.get("openai/gpt-4o").expect("openai/gpt-4o key");
        assert_eq!(oai.count, 3);
        assert_eq!(oai.errors, 1);
        assert_eq!(oai.p50_ms, 100.0);
        assert!(oai.uptime_secs >= 0);

        let ds = by_key.get("deepseek/v3").expect("deepseek/v3 key");
        assert_eq!(ds.count, 1);
        assert_eq!(ds.errors, 0);
        assert_eq!(ds.p50_ms, 900.0);
    }

    #[test]
    fn recent_trims_to_last_n() {
        let _guard = test_setup();
        for i in 1..=5 {
            record(Span {
                provider: "p".into(),
                model: "m".into(),
                status: "200".into(),
                duration_ms: From::from(i * 100),
                ttft_ms: 0,
                at: 0,
            });
        }
        let two = recent(2);
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].duration_ms, 400);
        assert_eq!(two[1].duration_ms, 500);
        assert_eq!(recent(0).len(), 5);
        assert_eq!(recent(100).len(), 5);
        assert_eq!(recent(-5).len(), 5);
    }

    #[test]
    fn ring_keeps_last_limit_spans() {
        let _guard = test_setup();
        for i in 0..LIMIT + 100 {
            record(Span {
                provider: "p".into(),
                model: "m".into(),
                status: "200".into(),
                duration_ms: i64::try_from(i).unwrap_or(i64::MAX),
                ttft_ms: 0,
                at: 0,
            });
        }
        assert_eq!(recent(0).len(), LIMIT);
    }

    #[test]
    fn json_renders_spans_and_latency() {
        let _guard = test_setup();
        record(Span {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            status: "200".into(),
            duration_ms: 100,
            ttft_ms: 0,
            at: 0,
        });
        let payload = json(0).expect("json must serialize");
        let value: serde_json::Value = serde_json::from_slice(&payload).expect("valid JSON");
        assert!(value.get("spans").is_some());
        assert!(value.get("latency").is_some());
        assert_eq!(value["spans"].as_array().unwrap().len(), 1);
        assert_eq!(value["spans"][0]["provider"], "openai");
        assert_eq!(value["spans"][0]["durationMs"], 100);
        // ttftMs is zero, so it must be omitted (omitempty).
        assert!(value["spans"][0].get("ttftMs").is_none());
        assert_eq!(value["latency"].as_array().unwrap().len(), 1);
        assert_eq!(value["latency"][0]["key"], "openai/gpt-4o");
    }
}
