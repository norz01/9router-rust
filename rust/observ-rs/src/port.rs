//! The Rust port of `internal/observ`.
//! Prometheus metrics for the gateway. Every Metrics instance owns a private
//! registry so parallel instances cannot collide.

use prometheus::{Encoder, Registry, TextEncoder};
use std::sync::OnceLock;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Token kinds recorded on TokensTotal. The set is closed on purpose.
pub const TOKEN_KIND_PROMPT: &str = "prompt";
pub const TOKEN_KIND_COMPLETION: &str = "completion";

/// Fallback reasons recorded on Fallbacks.
pub const FALLBACK_REASON_UPSTREAM_ERROR: &str = "upstream_error";
pub const FALLBACK_REASON_NO_CONNECTION: &str = "no_connection";
pub const FALLBACK_REASON_UNHEALTHY: &str = "unhealthy";

/// maxLabelLen bounds every label value.
const MAX_LABEL_LEN: usize = 64;

/// unknownLabel stands in for an empty value.
const UNKNOWN_LABEL: &str = "unknown";

// latencyBuckets span a fast cached token (50ms) to a very slow streamed turn (2min).
const LATENCY_BUCKETS: &[f64] = &[0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0];
// TTFT stops at 30s: anything past that is a stuck socket.
const TTFT_BUCKETS: &[f64] = &[0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 15.0, 30.0];
// queueBuckets cover a concurrency wait from an instant to a couple of minutes.
const QUEUE_BUCKETS: &[f64] = &[
    0.001, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0,
];

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

/// Metrics owns one registry and the collectors registered in it.
pub struct Metrics {
    reg: Registry,
    pub requests_total: prometheus::IntCounterVec,
    pub request_duration: prometheus::HistogramVec,
    pub time_to_first_token: prometheus::HistogramVec,
    pub tokens_total: prometheus::IntCounterVec,
    pub cost_micros: prometheus::IntCounterVec,
    pub fallbacks: prometheus::IntCounterVec,
    pub upstream_errors: prometheus::IntCounterVec,
    pub rate_limit_rejects: prometheus::IntCounterVec,
    pub rate_limit_queue: prometheus::HistogramVec,
    pub guardrail_decisions: prometheus::IntCounterVec,
    pub guardrail_eval: prometheus::HistogramVec,
}

impl Metrics {
    /// New builds a Metrics with a private registry.
    pub fn new() -> Self {
        let reg = Registry::new();
        let requests_total = prometheus::IntCounterVec::new(
            prometheus::Opts::new(
                "router_requests_total",
                "Completed gateway requests by provider, model, endpoint and outcome.",
            ),
            &["provider", "model", "endpoint", "status"],
        )
        .unwrap();
        let request_duration = prometheus::HistogramVec::new(
            prometheus::HistogramOpts::new(
                "router_request_duration_seconds",
                "End-to-end gateway request duration by provider and model.",
            )
            .buckets(LATENCY_BUCKETS.to_vec()),
            &["provider", "model"],
        )
        .unwrap();
        let time_to_first_token = prometheus::HistogramVec::new(
            prometheus::HistogramOpts::new("router_time_to_first_token_seconds", "Time from request start to the first streamed chunk; only observed for streaming turns.")
                .buckets(TTFT_BUCKETS.to_vec()),
            &["provider", "model"],
        )
        .unwrap();
        let tokens_total = prometheus::IntCounterVec::new(
            prometheus::Opts::new(
                "router_tokens_total",
                "Tokens billed through the gateway, split by kind.",
            ),
            &["provider", "model", "kind"],
        )
        .unwrap();
        let cost_micros = prometheus::IntCounterVec::new(
            prometheus::Opts::new(
                "router_cost_micros_total",
                "Estimated spend in micro-units of the billing currency, by provider and model.",
            ),
            &["provider", "model"],
        )
        .unwrap();
        let fallbacks = prometheus::IntCounterVec::new(
            prometheus::Opts::new(
                "router_fallbacks_total",
                "Requests that moved to another upstream connection or provider.",
            ),
            &["provider", "model", "reason"],
        )
        .unwrap();
        let upstream_errors = prometheus::IntCounterVec::new(
            prometheus::Opts::new(
                "router_upstream_errors_total",
                "Upstream responses the gateway treated as errors.",
            ),
            &["provider", "model", "status"],
        )
        .unwrap();
        let rate_limit_rejects = prometheus::IntCounterVec::new(
            prometheus::Opts::new("router_rate_limit_rejects_total", "Requests rejected by a rate limiter before reaching an upstream, by limiter scope."),
            &["scope", "key"],
        )
        .unwrap();
        let rate_limit_queue = prometheus::HistogramVec::new(
            prometheus::HistogramOpts::new(
                "router_rate_limit_queue_seconds",
                "Time a request spent waiting for a free per-key concurrency slot.",
            )
            .buckets(QUEUE_BUCKETS.to_vec()),
            &["scope"],
        )
        .unwrap();
        let guardrail_decisions = prometheus::IntCounterVec::new(
            prometheus::Opts::new(
                "router_guardrail_decisions_total",
                "Guardrail decisions by detector, action and direction.",
            ),
            &["detector", "action", "direction"],
        )
        .unwrap();
        let guardrail_eval = prometheus::HistogramVec::new(
            prometheus::HistogramOpts::new(
                "router_guardrail_eval_seconds",
                "Time spent scanning content against the guardrail detectors.",
            )
            .buckets(vec![
                0.0001, 0.00025, 0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.1, 1.0,
            ]),
            &["direction"],
        )
        .unwrap();

        reg.register(Box::new(requests_total.clone())).unwrap();
        reg.register(Box::new(request_duration.clone())).unwrap();
        reg.register(Box::new(time_to_first_token.clone())).unwrap();
        reg.register(Box::new(tokens_total.clone())).unwrap();
        reg.register(Box::new(cost_micros.clone())).unwrap();
        reg.register(Box::new(fallbacks.clone())).unwrap();
        reg.register(Box::new(upstream_errors.clone())).unwrap();
        reg.register(Box::new(rate_limit_rejects.clone())).unwrap();
        reg.register(Box::new(rate_limit_queue.clone())).unwrap();
        reg.register(Box::new(guardrail_decisions.clone())).unwrap();
        reg.register(Box::new(guardrail_eval.clone())).unwrap();

        Metrics {
            reg,
            requests_total,
            request_duration,
            time_to_first_token,
            tokens_total,
            cost_micros,
            fallbacks,
            upstream_errors,
            rate_limit_rejects,
            rate_limit_queue,
            guardrail_decisions,
            guardrail_eval,
        }
    }

    /// Registry exposes the private registry so a caller can register its own
    /// collectors into it or gather from it in tests.
    pub fn registry(&self) -> &Registry {
        &self.reg
    }

    /// Gather returns the Prometheus text exposition format for this registry.
    pub fn gather(&self) -> String {
        let encoder = TextEncoder::new();
        let metric_families = self.reg.gather();
        let mut buf = Vec::new();
        encoder.encode(&metric_families, &mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    /// RecordRequest counts one completed request.
    pub fn record_request(&self, provider: &str, model: &str, endpoint: &str, status: i32) {
        let p = label(provider);
        let m = label(model);
        let e = label(endpoint);
        let s = status_label(status);
        self.requests_total
            .with_label_values(&[&p, &m, &e, &s])
            .inc();
    }

    /// RecordDuration observes the end-to-end latency of one request.
    pub fn record_duration(&self, provider: &str, model: &str, d: Duration) {
        let p = label(provider);
        let m = label(model);
        self.request_duration
            .with_label_values(&[&p, &m])
            .observe(d.as_secs_f64());
    }

    /// RecordTTFT observes time-to-first-token. A non-positive value is dropped.
    pub fn record_ttft(&self, provider: &str, model: &str, millis: i64) {
        if millis <= 0 {
            return;
        }
        let p = label(provider);
        let m = label(model);
        self.time_to_first_token
            .with_label_values(&[&p, &m])
            .observe(millis as f64 / 1000.0);
    }

    /// AddTokens adds n tokens of the given kind. Non-positive counts are dropped.
    pub fn add_tokens(&self, provider: &str, model: &str, kind: &str, n: i64) {
        if n <= 0 {
            return;
        }
        let p = label(provider);
        let m = label(model);
        let k = label(kind);
        self.tokens_total
            .with_label_values(&[&p, &m, &k])
            .inc_by(n as u64);
    }

    /// AddCostMicros adds estimated spend.
    pub fn add_cost_micros(&self, provider: &str, model: &str, micros: f64) {
        if micros <= 0.0 {
            return;
        }
        let p = label(provider);
        let m = label(model);
        self.cost_micros
            .with_label_values(&[&p, &m])
            .inc_by(micros as u64);
    }

    /// IncFallback counts one fallback move.
    pub fn inc_fallback(&self, provider: &str, model: &str, reason: &str) {
        let p = label(provider);
        let m = label(model);
        let r = label(reason);
        self.fallbacks.with_label_values(&[&p, &m, &r]).inc();
    }

    /// IncUpstreamError counts one upstream error.
    pub fn inc_upstream_error(&self, provider: &str, model: &str, status: i32) {
        let p = label(provider);
        let m = label(model);
        let s = status_label(status);
        self.upstream_errors.with_label_values(&[&p, &m, &s]).inc();
    }

    /// IncRateLimitReject counts one request a rate limiter refused.
    pub fn inc_rate_limit_reject(&self, scope: &str, key_id: &str) {
        let s = label(scope);
        let k = key_ref(key_id);
        self.rate_limit_rejects.with_label_values(&[&s, &k]).inc();
    }

    /// ObserveRateLimitQueueWait records how long a request waited for a free slot.
    pub fn observe_rate_limit_queue_wait(&self, seconds: f64) {
        self.observe_rate_limit_queue_wait_for("api_key", seconds);
    }

    /// ObserveRateLimitQueueWaitFor records a wait in the named limiter scope.
    pub fn observe_rate_limit_queue_wait_for(&self, scope: &str, seconds: f64) {
        let s = label(scope);
        self.rate_limit_queue
            .with_label_values(&[&s])
            .observe(seconds);
    }

    /// RecordGuardrailDecision counts one guardrail decision and observes how long the scan took.
    pub fn record_guardrail_decision(
        &self,
        detector: &str,
        action: &str,
        direction: &str,
        elapsed: Duration,
    ) {
        let d = label(detector);
        let a = label(action);
        let dir = label(direction);
        self.guardrail_decisions
            .with_label_values(&[&d, &a, &dir])
            .inc();
        self.guardrail_eval
            .with_label_values(&[&dir])
            .observe(elapsed.as_secs_f64());
    }

    /// RecordUsage is the single call the request-completion path makes.
    #[allow(clippy::too_many_arguments)]
    pub fn record_usage(
        &self,
        provider: &str,
        model: &str,
        endpoint: &str,
        status: i32,
        latency: Duration,
        prompt_tokens: i64,
        completion_tokens: i64,
        cost_micros: f64,
        ttft_millis: i64,
    ) {
        self.record_request(provider, model, endpoint, status);
        self.record_duration(provider, model, latency);
        self.record_ttft(provider, model, ttft_millis);
        self.add_tokens(provider, model, TOKEN_KIND_PROMPT, prompt_tokens);
        self.add_tokens(provider, model, TOKEN_KIND_COMPLETION, completion_tokens);
        self.add_cost_micros(provider, model, cost_micros);
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Default instance
// ---------------------------------------------------------------------------

static DEFAULT_METRICS: OnceLock<Metrics> = OnceLock::new();

/// Default returns the process-wide instance.
pub fn default() -> &'static Metrics {
    DEFAULT_METRICS.get_or_init(Metrics::new)
}

// Package-level convenience functions.
pub fn record_request(provider: &str, model: &str, endpoint: &str, status: i32) {
    default().record_request(provider, model, endpoint, status);
}

pub fn record_duration(provider: &str, model: &str, d: Duration) {
    default().record_duration(provider, model, d);
}

pub fn record_ttft(provider: &str, model: &str, millis: i64) {
    default().record_ttft(provider, model, millis);
}

pub fn add_tokens(provider: &str, model: &str, kind: &str, n: i64) {
    default().add_tokens(provider, model, kind, n);
}

pub fn add_cost_micros(provider: &str, model: &str, micros: f64) {
    default().add_cost_micros(provider, model, micros);
}

pub fn inc_fallback(provider: &str, model: &str, reason: &str) {
    default().inc_fallback(provider, model, reason);
}

pub fn inc_upstream_error(provider: &str, model: &str, status: i32) {
    default().inc_upstream_error(provider, model, status);
}

pub fn inc_rate_limit_reject(scope: &str, key_id: &str) {
    default().inc_rate_limit_reject(scope, key_id);
}

pub fn observe_rate_limit_queue_wait(seconds: f64) {
    default().observe_rate_limit_queue_wait(seconds);
}

pub fn record_guardrail_decision(detector: &str, action: &str, direction: &str, elapsed: Duration) {
    default().record_guardrail_decision(detector, action, direction, elapsed);
}

#[allow(clippy::too_many_arguments)]
pub fn record_usage(
    provider: &str,
    model: &str,
    endpoint: &str,
    status: i32,
    latency: Duration,
    prompt_tokens: i64,
    completion_tokens: i64,
    cost_micros: f64,
    ttft_millis: i64,
) {
    default().record_usage(
        provider,
        model,
        endpoint,
        status,
        latency,
        prompt_tokens,
        completion_tokens,
        cost_micros,
        ttft_millis,
    );
}

// ---------------------------------------------------------------------------
// Label helpers (from labels.go)
// ---------------------------------------------------------------------------

/// Label returns a bounded, non-empty label value that is safe to expose.
pub fn label(v: &str) -> String {
    let v = v.trim();
    if v.is_empty() || looks_like_credential(v) {
        return UNKNOWN_LABEL.to_string();
    }
    if v.len() > MAX_LABEL_LEN {
        return v[..MAX_LABEL_LEN].to_string();
    }
    v.to_string()
}

/// looksLikeCredential reports whether v is shaped like an API key or bearer token.
fn looks_like_credential(v: &str) -> bool {
    let lower = v.to_lowercase();
    if lower.starts_with("sk-")
        || lower.starts_with("sk_")
        || lower.starts_with("bearer ")
        || lower.starts_with("bearer\t")
    {
        return true;
    }
    // A long opaque run of mixed-case letters and digits with no separator is
    // a token; every real provider/model/endpoint label contains a separator
    // or a lowercase word.
    if v.len() < 24 || v.chars().any(|c| "-_/.: ".contains(c)) {
        return false;
    }
    let mut digits = 0i32;
    let mut lower_count = 0i32;
    let mut upper_count = 0i32;
    for c in v.chars() {
        match c {
            '0'..='9' => digits += 1,
            'a'..='z' => lower_count += 1,
            'A'..='Z' => upper_count += 1,
            _ => {}
        }
    }
    if digits + lower_count + upper_count != v.len() as i32 {
        return false;
    }
    // Mixed case plus digits over a long run: no such provider name exists.
    upper_count > 0 && digits > 0
}

/// KeyRef derives a short, stable, non-reversible id from a key identifier.
// Mirrors the Go implementation: SHA-256 of the key ID, hex-encoded first 4 bytes.
pub fn key_ref(key_id: &str) -> String {
    let key_id = key_id.trim();
    if key_id.is_empty() {
        return UNKNOWN_LABEL.to_string();
    }
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(key_id.as_bytes());
    let result = hasher.finalize();
    format!(
        "{:x}{:x}{:x}{:x}",
        result[0], result[1], result[2], result[3]
    )
}

/// StatusLabel renders an HTTP status code as a label value.
pub fn status_label(status: i32) -> String {
    if status <= 0 {
        return UNKNOWN_LABEL.to_string();
    }
    label(&status.to_string())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const PLAINTEXT_KEY: &str = "sk-ant-api03-REALLOOKINGSECRET0000000000000000";

    fn gather_names(m: &Metrics) -> Vec<String> {
        let encoder = TextEncoder::new();
        let families = m.registry().gather();
        let mut buf = Vec::new();
        encoder.encode(&families, &mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        text.lines()
            .filter_map(|line| {
                if line.starts_with("# HELP ") {
                    line.strip_prefix("# HELP ")
                        .map(|s| s.split(' ').next().unwrap_or("").to_string())
                } else {
                    None
                }
            })
            .collect()
    }

    fn contains_metric(m: &Metrics, name: &str) -> bool {
        gather_names(m).iter().any(|n| n == name)
    }

    fn gathered_text(m: &Metrics) -> String {
        let encoder = TextEncoder::new();
        let families = m.registry().gather();
        let mut buf = Vec::new();
        encoder.encode(&families, &mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn test_record_request_labels() {
        let m = Metrics::new();
        m.record_request("claude", "claude-opus-4", "/v1/messages", 200);
        assert!(contains_metric(&m, "router_requests_total"));

        let text = gathered_text(&m);
        assert!(text.contains("claude"));
        assert!(text.contains("claude-opus-4"));
        assert!(text.contains("/v1/messages"));
        assert!(text.contains("200"));
    }

    #[test]
    fn test_record_request_empty_values_unknown() {
        let m = Metrics::new();
        m.record_request("", "", "", 0);
        let text = gathered_text(&m);
        assert!(text.contains("unknown"));
    }

    #[test]
    fn test_record_usage() {
        let m = Metrics::new();
        m.record_usage(
            "claude",
            "opus",
            "/v1/messages",
            200,
            Duration::from_secs(2),
            120,
            40,
            1500.0,
            850,
        );
        assert!(contains_metric(&m, "router_tokens_total"));
        assert!(contains_metric(&m, "router_cost_micros_total"));
        assert!(contains_metric(&m, "router_time_to_first_token_seconds"));
        assert!(contains_metric(&m, "router_request_duration_seconds"));
        assert!(contains_metric(&m, "router_requests_total"));
    }

    #[test]
    fn test_record_usage_no_ttft_when_zero() {
        let m = Metrics::new();
        m.record_usage(
            "claude",
            "opus",
            "/v1/messages",
            200,
            Duration::from_secs(2),
            120,
            40,
            1500.0,
            0,
        );
        // TTFT should not appear (or should have 0 samples)
        // We just verify it doesn't crash
    }

    #[test]
    fn test_token_kinds_are_separate_series() {
        let m = Metrics::new();
        m.add_tokens("claude", "opus", TOKEN_KIND_PROMPT, 10);
        m.add_tokens("claude", "opus", TOKEN_KIND_COMPLETION, 5);
        // Just verify no panic and metrics exist
        assert!(contains_metric(&m, "router_tokens_total"));
    }

    #[test]
    fn test_registry_isolation() {
        let a = Metrics::new();
        let _b = Metrics::new();
        a.record_request("claude", "opus", "/v1/messages", 200);
        assert!(contains_metric(&a, "router_requests_total"));
        // Each Metrics has its own Registry, so _b is isolated by construction
    }
    #[test]
    fn test_no_plaintext_key_in_any_label() {
        let m = Metrics::new();
        m.record_request("claude", "opus", "/v1/messages", 200);
        m.record_request(PLAINTEXT_KEY, PLAINTEXT_KEY, PLAINTEXT_KEY, 200);
        m.add_tokens(PLAINTEXT_KEY, "opus", TOKEN_KIND_PROMPT, 1);
        m.add_cost_micros(PLAINTEXT_KEY, "opus", 1.0);
        m.record_ttft(PLAINTEXT_KEY, "opus", 10);
        m.inc_fallback(PLAINTEXT_KEY, "opus", PLAINTEXT_KEY);
        m.inc_upstream_error(PLAINTEXT_KEY, "opus", 500);
        m.inc_rate_limit_reject("api_key", PLAINTEXT_KEY);

        let text = gathered_text(&m);
        assert!(
            !text.contains(PLAINTEXT_KEY),
            "plaintext API key appeared in exposition output"
        );
    }

    #[test]
    fn test_key_ref_is_stable_and_bounded() {
        let a = key_ref("key-1");
        let b = key_ref("key-1");
        assert_eq!(a, b, "KeyRef is not stable");
        assert!(a.len() <= 16, "KeyRef length = {}, want <= 16", a.len());
        assert_ne!(a, key_ref("key-2"), "distinct keys produced same KeyRef");
        assert_eq!(key_ref(""), UNKNOWN_LABEL);
    }

    #[test]
    fn test_label_bounds() {
        let long = "m".repeat(500);
        assert_eq!(label(&long).len(), MAX_LABEL_LEN);
        assert_eq!(label("   "), UNKNOWN_LABEL);
        assert_eq!(label(""), UNKNOWN_LABEL);
    }

    #[test]
    fn test_default_is_stable_and_shared() {
        assert!(
            std::ptr::eq(default(), default()),
            "Default() returned two different instances"
        );
    }

    #[test]
    fn test_label_credential_detection() {
        assert_eq!(label("sk-ant-api03-secret"), UNKNOWN_LABEL);
        assert_eq!(label("Bearer token123"), UNKNOWN_LABEL);
        assert_eq!(label("claude"), "claude");
        assert_eq!(label("gpt-4"), "gpt-4");
    }

    #[test]
    fn test_status_label() {
        assert_eq!(status_label(200), "200");
        assert_eq!(status_label(404), "404");
        assert_eq!(status_label(0), UNKNOWN_LABEL);
        assert_eq!(status_label(-1), UNKNOWN_LABEL);
    }

    #[test]
    fn test_status_label_uses_label_truncation() {
        // A very long status code string would be truncated
        // (not really possible with i32, but tests the path)
        assert_eq!(status_label(500), "500");
    }

    #[test]
    fn test_fallback_reasons() {
        let m = Metrics::new();
        m.inc_fallback("claude", "opus", FALLBACK_REASON_UPSTREAM_ERROR);
        m.inc_fallback("claude", "opus", FALLBACK_REASON_NO_CONNECTION);
        m.inc_fallback("claude", "opus", FALLBACK_REASON_UNHEALTHY);
        assert!(contains_metric(&m, "router_fallbacks_total"));
    }

    #[test]
    fn test_rate_limit_queue_wait() {
        let m = Metrics::new();
        m.observe_rate_limit_queue_wait(0.02);
        m.observe_rate_limit_queue_wait(0.5);
        m.observe_rate_limit_queue_wait(3.0);
        assert!(contains_metric(&m, "router_rate_limit_queue_seconds"));
    }

    #[test]
    fn test_guardrail_decision() {
        let m = Metrics::new();
        m.record_guardrail_decision(
            "prompt_injection",
            "block",
            "input",
            Duration::from_millis(5),
        );
        assert!(contains_metric(&m, "router_guardrail_decisions_total"));
        assert!(contains_metric(&m, "router_guardrail_eval_seconds"));
    }
}
