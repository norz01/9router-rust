//! The Rust port of `internal/observ/`: `Metrics`, recording helpers,
//! `label`/`key_ref`, and `handler`/`handler_for`.

use std::sync::OnceLock;
use std::time::Duration;

use hmac::{Hmac, Mac};
use sha2::Sha256;

// ---------------------------------------------------------------------------
// constants
// ---------------------------------------------------------------------------

pub const TOKEN_KIND_PROMPT: &str = "prompt";
pub const TOKEN_KIND_COMPLETION: &str = "completion";

pub const FALLBACK_REASON_UPSTREAM_ERROR: &str = "upstream_error";
pub const FALLBACK_REASON_NO_CONNECTION: &str = "no_connection";
pub const FALLBACK_REASON_UNHEALTHY: &str = "unhealthy";

const MAX_LABEL_LEN: usize = 64;
const UNKNOWN_LABEL: &str = "unknown";

const LATENCY_BUCKETS: &[f64] = &[0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0];
const TTFT_BUCKETS: &[f64] = &[0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 15.0, 30.0];
const QUEUE_BUCKETS: &[f64] = &[
    0.001, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0,
];
const GUARDRAIL_EVAL_BUCKETS: &[f64] = &[
    0.0001, 0.00025, 0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.1, 1.0,
];

// ---------------------------------------------------------------------------
// label + key_ref (ported from labels.go)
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
    if v.len() < 24
        || v.contains('-')
        || v.contains('_')
        || v.contains('/')
        || v.contains('.')
        || v.contains(':')
        || v.contains(' ')
    {
        return false;
    }
    let (mut digits, mut lower_count, mut upper_count) = (0, 0, 0);
    for r in v.chars() {
        match r {
            '0'..='9' => digits += 1,
            'a'..='z' => lower_count += 1,
            'A'..='Z' => upper_count += 1,
            _ => {}
        }
    }
    if digits + lower_count + upper_count != v.len() {
        return false;
    }
    upper_count > 0 && digits > 0
}

/// KeyRef derives a short, stable, non-reversible id from a key identifier.
pub fn key_ref(key_id: &str) -> String {
    let key_id = key_id.trim();
    if key_id.is_empty() {
        return UNKNOWN_LABEL.to_string();
    }
    let mac = stable_mac();
    let hex = hmac_hex(&mac, key_id.as_bytes());
    hex[..8.min(hex.len())].to_string()
}

fn stable_mac() -> Hmac<Sha256> {
    static KEY: OnceLock<[u8; 32]> = OnceLock::new();
    let key = KEY.get_or_init(|| {
        // fixed per-process HMAC key; KeyRef only needs stability, boundedness
        // and distinctness within a process (mirrors keyedhash's StableHex).
        *b"9router-observ-hmac-key-00000000"
    });
    Hmac::<Sha256>::new_from_slice(key).expect("HMAC key length")
}

fn hmac_hex(mac: &Hmac<Sha256>, input: &[u8]) -> String {
    let mut m = mac.clone();
    m.update(input);
    let bytes = m.finalize().into_bytes();
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

/// Metrics owns one registry and the collectors registered in it.
pub struct Metrics {
    reg: prometheus::Registry,
    pub requests_total: prometheus::CounterVec,
    pub request_duration: prometheus::HistogramVec,
    pub time_to_first_token: prometheus::HistogramVec,
    pub tokens_total: prometheus::CounterVec,
    pub cost_micros: prometheus::CounterVec,
    pub fallbacks: prometheus::CounterVec,
    pub upstream_errors: prometheus::CounterVec,
    pub rate_limit_rejects: prometheus::CounterVec,
    pub rate_limit_queue: prometheus::HistogramVec,
    pub guardrail_decisions: prometheus::CounterVec,
    pub guardrail_eval: prometheus::HistogramVec,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    /// New builds a Metrics with a private registry.
    pub fn new() -> Self {
        let reg = prometheus::Registry::new();
        let requests_total = prometheus::CounterVec::new(
            prometheus::Opts::new(
                "router_requests_total",
                "Completed gateway requests by provider, model, endpoint and outcome.",
            ),
            &["provider", "model", "endpoint", "status"],
        )
        .unwrap();
        reg.register(Box::new(requests_total.clone())).unwrap();
        let request_duration = prometheus::HistogramVec::new(
            prometheus::HistogramOpts::new(
                "router_request_duration_seconds",
                "End-to-end gateway request duration by provider and model.",
            )
            .buckets(LATENCY_BUCKETS.to_vec()),
            &["provider", "model"],
        )
        .unwrap();
        reg.register(Box::new(request_duration.clone())).unwrap();
        let time_to_first_token = prometheus::HistogramVec::new(
            prometheus::HistogramOpts::new("router_time_to_first_token_seconds",
                "Time from request start to the first streamed chunk; only observed for streaming turns.")
                .buckets(TTFT_BUCKETS.to_vec()),
            &["provider", "model"]).unwrap();
        reg.register(Box::new(time_to_first_token.clone())).unwrap();
        let tokens_total = prometheus::CounterVec::new(
            prometheus::Opts::new(
                "router_tokens_total",
                "Tokens billed through the gateway, split by kind.",
            ),
            &["provider", "model", "kind"],
        )
        .unwrap();
        reg.register(Box::new(tokens_total.clone())).unwrap();
        let cost_micros = prometheus::CounterVec::new(
            prometheus::Opts::new(
                "router_cost_micros_total",
                "Estimated spend in micro-units of the billing currency, by provider and model.",
            ),
            &["provider", "model"],
        )
        .unwrap();
        reg.register(Box::new(cost_micros.clone())).unwrap();
        let fallbacks = prometheus::CounterVec::new(
            prometheus::Opts::new(
                "router_fallbacks_total",
                "Requests that moved to another upstream connection or provider.",
            ),
            &["provider", "model", "reason"],
        )
        .unwrap();
        reg.register(Box::new(fallbacks.clone())).unwrap();
        let upstream_errors = prometheus::CounterVec::new(
            prometheus::Opts::new(
                "router_upstream_errors_total",
                "Upstream responses the gateway treated as errors.",
            ),
            &["provider", "model", "status"],
        )
        .unwrap();
        reg.register(Box::new(upstream_errors.clone())).unwrap();
        let rate_limit_rejects = prometheus::CounterVec::new(prometheus::Opts::new("router_rate_limit_rejects_total",
            "Requests rejected by a rate limiter before reaching an upstream, by limiter scope."),
            &["scope", "key"]).unwrap();
        reg.register(Box::new(rate_limit_rejects.clone())).unwrap();
        let rate_limit_queue = prometheus::HistogramVec::new(
            prometheus::HistogramOpts::new(
                "router_rate_limit_queue_seconds",
                "Time a request spent waiting for a free per-key concurrency slot.",
            )
            .buckets(QUEUE_BUCKETS.to_vec()),
            &["scope"],
        )
        .unwrap();
        reg.register(Box::new(rate_limit_queue.clone())).unwrap();
        let guardrail_decisions = prometheus::CounterVec::new(
            prometheus::Opts::new(
                "router_guardrail_decisions_total",
                "Guardrail decisions by detector, action and direction.",
            ),
            &["detector", "action", "direction"],
        )
        .unwrap();
        reg.register(Box::new(guardrail_decisions.clone())).unwrap();
        let guardrail_eval = prometheus::HistogramVec::new(
            prometheus::HistogramOpts::new(
                "router_guardrail_eval_seconds",
                "Time spent scanning content against the guardrail detectors.",
            )
            .buckets(GUARDRAIL_EVAL_BUCKETS.to_vec()),
            &["direction"],
        )
        .unwrap();
        reg.register(Box::new(guardrail_eval.clone())).unwrap();

        Self {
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

    pub fn registry(&self) -> &prometheus::Registry {
        &self.reg
    }

    pub fn record_request(&self, provider: &str, model: &str, endpoint: &str, status: i32) {
        let provider = label(provider);
        let model = label(model);
        let endpoint = label(endpoint);
        let status = status_label(status);
        self.requests_total
            .with_label_values(&[&provider, &model, &endpoint, &status])
            .inc();
    }

    pub fn record_duration(&self, provider: &str, model: &str, d: Duration) {
        let provider = label(provider);
        let model = label(model);
        self.request_duration
            .with_label_values(&[&provider, &model])
            .observe(d.as_secs_f64());
    }

    pub fn record_ttft(&self, provider: &str, model: &str, millis: i64) {
        if millis <= 0 {
            return;
        }
        let provider = label(provider);
        let model = label(model);
        self.time_to_first_token
            .with_label_values(&[&provider, &model])
            .observe(millis as f64 / 1000.0);
    }

    pub fn add_tokens(&self, provider: &str, model: &str, kind: &str, n: i32) {
        if n <= 0 {
            return;
        }
        let provider = label(provider);
        let model = label(model);
        let kind = label(kind);
        self.tokens_total
            .with_label_values(&[&provider, &model, &kind])
            .inc_by(n as f64);
    }

    pub fn add_cost_micros(&self, provider: &str, model: &str, micros: f64) {
        if micros <= 0.0 {
            return;
        }
        let provider = label(provider);
        let model = label(model);
        self.cost_micros
            .with_label_values(&[&provider, &model])
            .inc_by(micros);
    }

    pub fn inc_fallback(&self, provider: &str, model: &str, reason: &str) {
        let provider = label(provider);
        let model = label(model);
        let reason = label(reason);
        self.fallbacks
            .with_label_values(&[&provider, &model, &reason])
            .inc();
    }

    pub fn inc_upstream_error(&self, provider: &str, model: &str, status: i32) {
        let provider = label(provider);
        let model = label(model);
        let status = status_label(status);
        self.upstream_errors
            .with_label_values(&[&provider, &model, &status])
            .inc();
    }

    pub fn inc_rate_limit_reject(&self, scope: &str, key_id: &str) {
        let scope = label(scope);
        let key = key_ref(key_id);
        self.rate_limit_rejects
            .with_label_values(&[&scope, &key])
            .inc();
    }

    pub fn observe_rate_limit_queue_wait(&self, seconds: f64) {
        self.observe_rate_limit_queue_wait_for("api_key", seconds);
    }

    pub fn observe_rate_limit_queue_wait_for(&self, scope: &str, seconds: f64) {
        let scope = label(scope);
        self.rate_limit_queue
            .with_label_values(&[&scope])
            .observe(seconds);
    }

    pub fn record_guardrail_decision(
        &self,
        detector: &str,
        action: &str,
        direction: &str,
        elapsed: Duration,
    ) {
        let detector = label(detector);
        let action = label(action);
        let direction = label(direction);
        self.guardrail_decisions
            .with_label_values(&[&detector, &action, &direction])
            .inc();
        let direction_label = label(&direction);
        self.guardrail_eval
            .with_label_values(&[&direction_label])
            .observe(elapsed.as_secs_f64());
    }

    /// RecordUsage is the single call the request-completion path makes.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors Go's RecordUsage signature"
    )]
    pub fn record_usage(
        &self,
        provider: &str,
        model: &str,
        endpoint: &str,
        status: i32,
        latency: Duration,
        prompt_tokens: i32,
        completion_tokens: i32,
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

/// StatusLabel renders an HTTP status code as a label value.
pub fn status_label(status: i32) -> String {
    if status <= 0 {
        return UNKNOWN_LABEL.to_string();
    }
    label(&status.to_string())
}

// ---------------------------------------------------------------------------
// default instance + package functions
// ---------------------------------------------------------------------------

static DEFAULT_METRICS: OnceLock<Metrics> = OnceLock::new();

pub fn default_metrics() -> &'static Metrics {
    DEFAULT_METRICS.get_or_init(Metrics::new)
}

pub fn default() -> &'static Metrics {
    default_metrics()
}

pub fn record_request(provider: &str, model: &str, endpoint: &str, status: i32) {
    default().record_request(provider, model, endpoint, status)
}
pub fn record_duration(provider: &str, model: &str, d: Duration) {
    default().record_duration(provider, model, d)
}
pub fn record_ttft(provider: &str, model: &str, millis: i64) {
    default().record_ttft(provider, model, millis)
}
pub fn add_tokens(provider: &str, model: &str, kind: &str, n: i32) {
    default().add_tokens(provider, model, kind, n)
}
pub fn inc_cost_micros(provider: &str, model: &str, micros: f64) {
    default().add_cost_micros(provider, model, micros)
}
pub fn inc_fallback(provider: &str, model: &str, reason: &str) {
    default().inc_fallback(provider, model, reason)
}
pub fn inc_upstream_error(provider: &str, model: &str, status: i32) {
    default().inc_upstream_error(provider, model, status)
}
pub fn inc_rate_limit_reject(scope: &str, key_id: &str) {
    default().inc_rate_limit_reject(scope, key_id)
}
pub fn observe_rate_limit_queue_wait(seconds: f64) {
    default().observe_rate_limit_queue_wait(seconds)
}
pub fn observe_rate_limit_queue_wait_for(scope: &str, seconds: f64) {
    default().observe_rate_limit_queue_wait_for(scope, seconds)
}
pub fn record_guardrail_decision(detector: &str, action: &str, direction: &str, elapsed: Duration) {
    default().record_guardrail_decision(detector, action, direction, elapsed)
}
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors Go's RecordUsage signature"
)]
pub fn record_usage(
    provider: &str,
    model: &str,
    endpoint: &str,
    status: i32,
    latency: Duration,
    prompt_tokens: i32,
    completion_tokens: i32,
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
    )
}

// ---------------------------------------------------------------------------
// handler
// ---------------------------------------------------------------------------

/// handler returns the Prometheus text exposition of the default registry.
pub fn handler() -> String {
    handler_for(default())
}

/// handler_for returns the Prometheus text exposition of `m`'s registry.
pub fn handler_for(m: &Metrics) -> String {
    let families = m.reg.gather();
    prometheus::TextEncoder::new()
        .encode_to_string(&families)
        .expect("encode")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use prometheus::proto;

    use super::*;

    fn gather(m: &Metrics) -> Vec<proto::MetricFamily> {
        m.registry().gather()
    }

    fn family_value(m: &Metrics, name: &str) -> f64 {
        let mut total = 0.0;
        for f in gather(m) {
            if f.get_name() != name {
                continue;
            }
            for metric in f.get_metric() {
                total += metric.get_counter().get_value();
                total += metric.get_histogram().get_sample_count() as f64;
            }
        }
        total
    }

    fn family_labels(m: &Metrics, name: &str) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for f in gather(m) {
            if f.get_name() != name {
                continue;
            }
            for metric in f.get_metric() {
                for l in metric.get_label() {
                    out.insert(l.get_name().to_string(), l.get_value().to_string());
                }
            }
        }
        out
    }

    #[test]
    fn record_request_labels() {
        let cases = [
            (
                "full set",
                "claude",
                "claude-opus-4",
                "/v1/messages",
                200,
                HashMap::from([
                    ("provider".to_string(), "claude".to_string()),
                    ("model".to_string(), "claude-opus-4".to_string()),
                    ("endpoint".to_string(), "/v1/messages".to_string()),
                    ("status".to_string(), "200".to_string()),
                ]),
            ),
            (
                "empty values become unknown",
                "",
                "",
                "",
                0,
                HashMap::from([
                    ("provider".to_string(), "unknown".to_string()),
                    ("model".to_string(), "unknown".to_string()),
                    ("endpoint".to_string(), "unknown".to_string()),
                    ("status".to_string(), "unknown".to_string()),
                ]),
            ),
        ];

        for (name, provider, model, endpoint, status, want) in cases {
            let m = Metrics::new();
            m.record_request(provider, model, endpoint, status);

            assert_eq!(
                family_value(&m, "router_requests_total"),
                1.0,
                "{name}: requests_total"
            );
            let labels = family_labels(&m, "router_requests_total");
            for (k, want_v) in want {
                assert_eq!(
                    labels.get(&k).map(|s| s.as_str()),
                    Some(want_v.as_str()),
                    "{name}: label {k}"
                );
            }
        }
    }

    #[test]
    fn record_usage() {
        let cases = [
            (
                "non streaming turn records no ttft",
                "claude",
                "opus",
                120,
                40,
                1500.0,
                0,
                160.0,
                1500.0,
                0.0,
            ),
            (
                "streaming turn records ttft",
                "claude",
                "opus",
                120,
                40,
                1500.0,
                850,
                160.0,
                1500.0,
                1.0,
            ),
            (
                "zero tokens are dropped",
                "openai",
                "gpt-5",
                0,
                0,
                0.0,
                0,
                0.0,
                0.0,
                0.0,
            ),
        ];

        for (
            name,
            provider,
            model,
            prompt,
            completion,
            cost,
            ttft,
            want_tokens,
            want_cost,
            want_ttft,
        ) in cases
        {
            let m = Metrics::new();
            m.record_usage(
                provider,
                model,
                "/v1/messages",
                200,
                Duration::from_secs(2),
                prompt,
                completion,
                cost,
                ttft,
            );

            assert_eq!(
                family_value(&m, "router_tokens_total"),
                want_tokens,
                "{name}: tokens"
            );
            assert_eq!(
                family_value(&m, "router_cost_micros_total"),
                want_cost,
                "{name}: cost"
            );
            assert_eq!(
                family_value(&m, "router_time_to_first_token_seconds"),
                want_ttft,
                "{name}: ttft"
            );
            assert_eq!(
                family_value(&m, "router_request_duration_seconds"),
                1.0,
                "{name}: duration"
            );
        }
    }

    #[test]
    fn token_kinds_are_separate_series() {
        let m = Metrics::new();
        m.add_tokens("claude", "opus", TOKEN_KIND_PROMPT, 10);
        m.add_tokens("claude", "opus", TOKEN_KIND_COMPLETION, 5);

        assert_eq!(
            m.tokens_total
                .with_label_values(&["claude", "opus", TOKEN_KIND_PROMPT])
                .get(),
            10.0,
            "prompt"
        );
        assert_eq!(
            m.tokens_total
                .with_label_values(&["claude", "opus", TOKEN_KIND_COMPLETION])
                .get(),
            5.0,
            "completion"
        );
    }

    #[test]
    fn registry_isolation() {
        let a = Metrics::new();
        let b = Metrics::new();
        a.record_request("claude", "opus", "/v1/messages", 200);

        assert_eq!(
            family_value(&b, "router_requests_total"),
            0.0,
            "second registry must be empty"
        );
        assert_eq!(
            family_value(&a, "router_requests_total"),
            1.0,
            "first registry must have one"
        );
    }

    #[test]
    fn no_plaintext_key_in_any_label() {
        let plaintext_key = "sk-ant-api03-REALLOOKINGSECRET0000000000000000";
        let m = Metrics::new();
        m.record_request("claude", "opus", "/v1/messages", 200);
        m.record_request(plaintext_key, plaintext_key, plaintext_key, 200);
        m.add_tokens(plaintext_key, "opus", TOKEN_KIND_PROMPT, 1);
        m.add_cost_micros(plaintext_key, "opus", 1.0);
        m.record_ttft(plaintext_key, "opus", 10);
        m.inc_fallback(plaintext_key, "opus", plaintext_key);
        m.inc_upstream_error(plaintext_key, "opus", 500);
        m.inc_rate_limit_reject("api_key", plaintext_key);

        let body = handler_for(&m);
        assert!(
            !body.contains(plaintext_key),
            "plaintext API key appeared in exposition output"
        );

        let labels = family_labels(&m, "router_rate_limit_rejects_total");
        assert_ne!(
            labels.get("key").map(|s| s.as_str()),
            Some(plaintext_key),
            "rate limit reject stored the raw key as a label"
        );
        assert_eq!(
            labels.get("key").map(|s| s.as_str()),
            Some(key_ref(plaintext_key).as_str()),
            "rate limit key label must be KeyRef"
        );
    }

    #[test]
    fn key_ref_is_stable_and_bounded() {
        assert_eq!(key_ref("key-1"), key_ref("key-1"), "KeyRef is not stable");
        assert!(key_ref("key-1").len() <= 16, "KeyRef length must be <= 16");
        assert_ne!(
            key_ref("key-1"),
            key_ref("key-2"),
            "distinct keys produced the same KeyRef"
        );
        assert_eq!(key_ref(""), "unknown", "KeyRef(\"\") must be unknown");
    }

    #[test]
    fn label_bounds() {
        let long = "m".repeat(500);
        assert_eq!(label(&long).len(), MAX_LABEL_LEN, "Label length");
        assert_eq!(label("   "), "unknown", "Label(blank) must be unknown");
    }

    #[test]
    fn default_is_stable_and_shared() {
        let a = default();
        let b = default();
        assert!(
            std::ptr::eq(a as *const Metrics, b as *const Metrics),
            "Default() returned two different instances"
        );

        default().record_request("claude", "unique-model-marker", "/v1/messages", 200);
        let body = handler();
        assert!(
            body.contains("unique-model-marker"),
            "Handler() did not serve the default instance's registry"
        );
    }

    #[test]
    fn rate_limit_queue_wait_is_observed() {
        let m = Metrics::new();
        m.observe_rate_limit_queue_wait(0.02);
        m.observe_rate_limit_queue_wait(0.5);
        m.observe_rate_limit_queue_wait(3.0);

        assert_eq!(
            family_value(&m, "router_rate_limit_queue_seconds"),
            3.0,
            "queue histogram sample count"
        );
        let labels = family_labels(&m, "router_rate_limit_queue_seconds");
        assert_eq!(
            labels.get("scope").map(|s| s.as_str()),
            Some("api_key"),
            "queue histogram scope"
        );
    }

    #[test]
    fn rate_limit_queue_wait_isolated_per_registry() {
        let a = Metrics::new();
        let b = Metrics::new();
        a.observe_rate_limit_queue_wait(1.0);

        assert_eq!(
            family_value(&b, "router_rate_limit_queue_seconds"),
            0.0,
            "second registry must be empty"
        );
        assert_eq!(
            family_value(&a, "router_rate_limit_queue_seconds"),
            1.0,
            "first registry must have one"
        );
    }

    #[test]
    fn queue_histogram_has_no_key_label() {
        let m = Metrics::new();
        m.observe_rate_limit_queue_wait(0.25);

        let text = handler_for(&m);
        assert!(
            text.contains("router_rate_limit_queue_seconds"),
            "queue histogram must be present in exposition output"
        );
        assert!(
            !text.contains("router_rate_limit_queue_seconds{key="),
            "queue histogram must not carry a key label"
        );
    }
}
