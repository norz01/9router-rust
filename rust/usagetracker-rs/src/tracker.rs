//! The Rust port of `internal/usagetracker/tracker.go`.
//! Tracks in-flight requests, maintains a recent-request ring buffer,
//! broadcasts SSE updates.

use db_rs::Repo;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

const RING_CAP: usize = 50;

/// ActiveRequest matches the Next.js dashboard activeRequests item shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveRequest {
    pub model: String,
    pub provider: String,
    pub account: String,
    pub count: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub requested_model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub combo_name: String,
}

/// RecentRequest matches the Next.js dashboard recentRequests item shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentRequest {
    pub timestamp: String,
    pub model: String,
    pub provider: String,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub cached_tokens: i32,
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub requested_model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub combo_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub loop_warning: String,
}

/// StreamPayload represents the payload sent over SSE on /api/usage/stream.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamPayload {
    pub active_requests: Vec<ActiveRequest>,
    pub recent_requests: Vec<RecentRequest>,
    pub error_provider: String,
    pub pending: PendingState,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub breakers: Vec<BreakerSnapshot>,
}

/// BreakerSnapshot is one circuit breaker's state as the dashboard shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakerSnapshot {
    pub name: String,
    pub state: String,
    pub failure_count: i32,
    pub success_count: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<i64>,
}

/// PendingState represents in-flight counts by model and account.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingState {
    pub by_model: HashMap<String, i32>,
    pub by_account: HashMap<String, HashMap<String, i32>>,
}

/// pendingNames are the names behind one in-flight request.
#[derive(Debug, Clone)]
struct PendingNames {
    requested: String,
    combo: String,
}

/// Tracker tracks in-flight requests, recent completions, and broadcasts SSE updates.
pub struct Tracker {
    mu: RwLock<TrackerInner>,
}

/// Inner state guarded by the mutex.
struct TrackerInner {
    by_model: HashMap<String, i32>,
    by_account: HashMap<String, HashMap<String, i32>>,
    requested_by_key: HashMap<String, PendingNames>,
    last_error_provider: String,
    last_error_ts: i64,
    recent_ring: Vec<RecentRequest>,
    ring_initialized: bool,
    subscribers: HashMap<usize, (std::sync::mpsc::SyncSender<Vec<u8>>, Arc<AtomicBool>)>,
    next_subscriber_id: usize,
    breaker_status: Option<Box<dyn Fn() -> Vec<BreakerSnapshot> + Send + Sync>>,
}

impl Default for TrackerInner {
    fn default() -> Self {
        Self {
            by_model: HashMap::new(),
            by_account: HashMap::new(),
            requested_by_key: HashMap::new(),
            last_error_provider: String::new(),
            last_error_ts: 0,
            recent_ring: Vec::with_capacity(RING_CAP),
            ring_initialized: false,
            subscribers: HashMap::new(),
            next_subscriber_id: 0,
            breaker_status: None,
        }
    }
}

/// GetTracker returns the singleton UsageTracker instance.
pub fn get_tracker() -> &'static Tracker {
    static INSTANCE: OnceLock<Tracker> = OnceLock::new();
    INSTANCE.get_or_init(Tracker::new)
}

/// NewTracker creates a new Tracker instance.
pub fn new_tracker() -> Tracker {
    Tracker {
        mu: RwLock::new(TrackerInner::default()),
    }
}

impl Tracker {
    fn new() -> Tracker {
        new_tracker()
    }

    /// TrackPending updates the in-flight count for a given model, provider, and connection.
    pub fn track_pending(
        &self,
        model: &str,
        provider: &str,
        connection_id: &str,
        started: bool,
        is_error: bool,
    ) {
        self.track_pending_requested("", "", model, provider, connection_id, started, is_error);
    }

    /// TrackPendingRequested additionally records the names the client asked for and
    /// the combo that served it.
    pub fn track_pending_requested(
        &self,
        requested: &str,
        combo: &str,
        model: &str,
        provider: &str,
        connection_id: &str,
        started: bool,
        is_error: bool,
    ) {
        let mut inner = self.mu.write().unwrap();

        let model_key = if provider.is_empty() {
            model.to_string()
        } else {
            format!("{} ({})", model, provider)
        };

        let delta: i32 = if started { 1 } else { -1 };

        // Update byModel
        let new_model_count = inner.by_model.get(&model_key).copied().unwrap_or(0) + delta;
        if new_model_count <= 0 {
            inner.by_model.remove(&model_key);
        } else {
            inner.by_model.insert(model_key.clone(), new_model_count);
        }

        // Pair the names with the counter
        if started && new_model_count > 0 && (!requested.is_empty() || !combo.is_empty()) {
            inner.requested_by_key.insert(
                model_key.clone(),
                PendingNames {
                    requested: requested.to_string(),
                    combo: combo.to_string(),
                },
            );
        }
        if new_model_count <= 0 {
            inner.requested_by_key.remove(&model_key);
        }

        // Update byAccount
        let conn_key = if connection_id.is_empty() {
            "__direct__".to_string()
        } else {
            connection_id.to_string()
        };
        if let Some(account_map) = inner.by_account.get_mut(&conn_key) {
            let new_acc_count = account_map.get(&model_key).copied().unwrap_or(0) + delta;
            if new_acc_count <= 0 {
                account_map.remove(&model_key);
                if account_map.is_empty() {
                    inner.by_account.remove(&conn_key);
                }
            } else {
                account_map.insert(model_key, new_acc_count);
            }
        } else if started {
            let mut account_map = HashMap::new();
            account_map.insert(model_key.clone(), 1);
            inner.by_account.insert(conn_key, account_map);
        }

        if !started && is_error && !provider.is_empty() {
            inner.last_error_provider = provider.to_string();
            inner.last_error_ts = now_millis();
        }

        let senders: Vec<(std::sync::mpsc::SyncSender<Vec<u8>>, Arc<AtomicBool>)> =
            inner.subscribers.values().cloned().collect();
        drop(inner);

        for (sender, cancelled) in senders {
            if cancelled.load(Ordering::Relaxed) {
                continue;
            }
            if let Ok(payload) = self.build_payload(None) {
                let _ = sender.try_send(payload);
            }
        }
    }

    /// SetBreakerStatus registers the hook that fills StreamPayload.Breakers.
    pub fn set_breaker_status(&self, fn_: Box<dyn Fn() -> Vec<BreakerSnapshot> + Send + Sync>) {
        let mut inner = self.mu.write().unwrap();
        inner.breaker_status = Some(fn_);
    }

    /// PushRecent adds a completed request to the ring buffer and notifies subscribers.
    pub fn push_recent(&self, req: RecentRequest, repo: Option<&Repo>) {
        self.ensure_ring_initialized(repo);

        let mut inner = self.mu.write().unwrap();

        // Prepend to ring
        if inner.recent_ring.len() >= RING_CAP {
            let mut new_ring = Vec::with_capacity(RING_CAP);
            new_ring.push(req);
            new_ring.extend_from_slice(&inner.recent_ring[..RING_CAP - 1]);
            inner.recent_ring = new_ring;
        } else {
            let mut new_ring = Vec::with_capacity(RING_CAP);
            new_ring.push(req);
            new_ring.extend(inner.recent_ring.drain(..));
            inner.recent_ring = new_ring;
        }

        let senders: Vec<(std::sync::mpsc::SyncSender<Vec<u8>>, Arc<AtomicBool>)> =
            inner.subscribers.values().cloned().collect();
        drop(inner);

        for (sender, cancelled) in senders {
            if cancelled.load(Ordering::Relaxed) {
                continue;
            }
            if let Ok(payload) = self.build_payload(None) {
                let _ = sender.try_send(payload);
            }
        }
    }

    /// GetRecent returns a copy of the in-memory recent requests ring buffer.
    pub fn get_recent(&self) -> Vec<RecentRequest> {
        let inner = self.mu.read().unwrap();
        inner.recent_ring.clone()
    }

    /// GetActiveState computes the current active state for SSE streaming.
    pub fn get_active_state(&self, repo: Option<&Repo>) -> StreamPayload {
        self.ensure_ring_initialized(repo);

        let inner = self.mu.read().unwrap();
        build_payload_locked(&inner, None)
    }

    /// ensureRingInitialized seeds the in-memory ring from DB history once under a write lock.
    fn ensure_ring_initialized(&self, repo: Option<&Repo>) {
        let repo = match repo {
            Some(r) => r,
            None => return,
        };

        {
            let inner = self.mu.read().unwrap();
            if inner.ring_initialized {
                return;
            }
        }

        let mut inner = self.mu.write().unwrap();
        if inner.ring_initialized {
            return;
        }
        inner.ring_initialized = true;

        match repo.get_recent_usage_history(RING_CAP as i32) {
            Ok(rows) => {
                let mut seeded = Vec::with_capacity(rows.len());
                for rh in rows {
                    seeded.push(recent_from_history_row(&rh));
                }
                inner.recent_ring.extend(seeded);
                if inner.recent_ring.len() > RING_CAP {
                    inner.recent_ring.truncate(RING_CAP);
                }
            }
            Err(err) => {
                eprintln!("usage ring seed failed: {err}");
            }
        }
    }

    /// Build the SSE payload as a JSON byte vector.
    fn build_payload(&self, _repo: Option<&Repo>) -> Result<Vec<u8>, serde_json::Error> {
        let inner = self.mu.read().unwrap();
        let payload = build_payload_locked(&inner, None);
        serde_json::to_vec(&payload)
    }

    /// Subscribe registers a channel to receive encoded SSE payload events.
    pub fn subscribe(&self) -> (std::sync::mpsc::Receiver<Vec<u8>>, Box<dyn FnOnce() + Send>) {
        let (tx, rx) = std::sync::mpsc::sync_channel(16);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_clone = cancelled.clone();
        let _id = {
            let mut inner = self.mu.write().unwrap();
            let id = inner.next_subscriber_id;
            inner.next_subscriber_id += 1;
            inner.subscribers.insert(id, (tx, cancelled));
            id
        };

        let unsubscribe = move || {
            cancelled_clone.store(true, Ordering::Relaxed);
        };

        (rx, Box::new(unsubscribe))
    }
}

/// Build the SSE payload from the current tracker state.
fn build_payload_locked(inner: &TrackerInner, _repo: Option<&Repo>) -> StreamPayload {
    let mut active: Vec<ActiveRequest> = Vec::new();
    let mut account_counted_models: HashMap<String, i32> = HashMap::new();

    for (conn_id, models) in &inner.by_account {
        let acc_name = if conn_id == "__direct__" || conn_id.is_empty() {
            "Public / Direct".to_string()
        } else if conn_id.len() > 8 {
            format!("Account {}...", &conn_id[..8])
        } else {
            format!("Account {conn_id}")
        };

        for (model_key, count) in models {
            if *count > 0 {
                let (m_name, p_name) = parse_model_key(model_key);
                *account_counted_models.entry(model_key.clone()).or_insert(0) += count;
                active.push(ActiveRequest {
                    model: m_name,
                    provider: p_name,
                    account: acc_name.clone(),
                    count: *count,
                    requested_model: inner
                        .requested_by_key
                        .get(model_key)
                        .map(|pn| pn.requested.clone())
                        .unwrap_or_default(),
                    combo_name: inner
                        .requested_by_key
                        .get(model_key)
                        .map(|pn| pn.combo.clone())
                        .unwrap_or_default(),
                });
            }
        }
    }

    // If any active requests were in byModel but not captured in byAccount, include them as Public / Direct
    for (model_key, total_count) in &inner.by_model {
        let already_counted = account_counted_models.get(model_key).copied().unwrap_or(0);
        let remaining = total_count - already_counted;
        if remaining > 0 {
            let (m_name, p_name) = parse_model_key(model_key);
            active.push(ActiveRequest {
                model: m_name,
                provider: p_name,
                account: "Public / Direct".to_string(),
                count: remaining,
                requested_model: inner
                    .requested_by_key
                    .get(model_key)
                    .map(|pn| pn.requested.clone())
                    .unwrap_or_default(),
                combo_name: inner
                    .requested_by_key
                    .get(model_key)
                    .map(|pn| pn.combo.clone())
                    .unwrap_or_default(),
            });
        }
    }

    let mut recent: Vec<RecentRequest> = Vec::new();
    let mut seen: HashMap<String, bool> = HashMap::new();
    for r in &inner.recent_ring {
        if r.prompt_tokens == 0 && r.completion_tokens == 0 {
            continue;
        }
        let min = if r.timestamp.len() >= 16 {
            r.timestamp[..16].to_string()
        } else {
            String::new()
        };
        let k = format!(
            "{}|{}|{}|{}|{}",
            r.model, r.provider, r.prompt_tokens, r.completion_tokens, min
        );
        if !seen.contains_key(&k) {
            seen.insert(k, true);
            recent.push(r.clone());
            if recent.len() >= 20 {
                break;
            }
        }
    }

    let err_prov = if now_millis() - inner.last_error_ts < 10000 {
        inner.last_error_provider.clone()
    } else {
        String::new()
    };

    let by_model_copy: HashMap<String, i32> = inner.by_model.clone();
    let by_account_copy: HashMap<String, HashMap<String, i32>> = inner
        .by_account
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let breakers = inner.breaker_status.as_ref().map_or(Vec::new(), |f| f());

    StreamPayload {
        active_requests: active,
        recent_requests: recent,
        error_provider: err_prov,
        pending: PendingState {
            by_model: by_model_copy,
            by_account: by_account_copy,
        },
        breakers,
    }
}

/// recent_from_history_row maps a persisted usageHistory row onto the stream shape.
fn recent_from_history_row(rh: &db_rs::UsageHistoryRow) -> RecentRequest {
    let (prompt_tok, compl_tok) =
        resolve_tokens_counts(rh.tokens.as_bytes(), rh.prompt_tokens, rh.completion_tokens);
    let cached = cached_tokens_from_json(rh.tokens.as_bytes());

    let status = if rh.status.is_empty() || rh.status == "success" || rh.status == "ok" {
        "ok".to_string()
    } else {
        rh.status.clone()
    };

    RecentRequest {
        timestamp: rh.timestamp.clone(),
        model: rh.model.clone(),
        provider: rh.provider.clone(),
        prompt_tokens: prompt_tok as i32,
        completion_tokens: compl_tok as i32,
        cached_tokens: cached,
        status,
        requested_model: String::new(),
        combo_name: String::new(),
        latency_ms: None,
        loop_warning: String::new(),
    }
}

fn parse_model_key(key: &str) -> (String, String) {
    // key format: "modelName (providerName)"
    if let Some(idx) = key.rfind(" (") {
        if key.ends_with(')') {
            return (
                key[..idx].to_string(),
                key[idx + 2..key.len() - 1].to_string(),
            );
        }
    }
    (key.to_string(), "unknown".to_string())
}

/// ResolveTokensCounts extracts prompt and completion token counts following the
/// upstream usage stats precedence.
fn resolve_tokens_counts(raw: &[u8], row_prompt: i32, row_completion: i32) -> (i64, i64) {
    let mut prompt = row_prompt as i64;
    let mut completion = row_completion as i64;
    if raw.is_empty() {
        return (prompt, completion);
    }

    let usage: serde_json::Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(_) => return (prompt, completion),
    };

    let obj = match usage.as_object() {
        Some(o) => o,
        None => return (prompt, completion),
    };

    if let Some(pt) = obj.get("prompt_tokens").and_then(|v| v.as_f64()) {
        if pt > 0.0 {
            prompt = pt as i64;
        }
    } else if let Some(it) = obj.get("input_tokens").and_then(|v| v.as_f64()) {
        if it > 0.0 {
            prompt = it as i64;
        }
    }

    if let Some(ct) = obj.get("completion_tokens").and_then(|v| v.as_f64()) {
        if ct > 0.0 {
            completion = ct as i64;
        }
    } else if let Some(ot) = obj.get("output_tokens").and_then(|v| v.as_f64()) {
        if ot > 0.0 {
            completion = ot as i64;
        }
    }

    (prompt, completion)
}

/// CachedTokensFromJSON reads cached prompt tokens from every persisted and
/// provider-facing compatibility shape.
fn cached_tokens_from_json(raw: &[u8]) -> i32 {
    if raw.is_empty() {
        return 0;
    }

    let usage: serde_json::Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(_) => return 0,
    };

    let obj = match usage.as_object() {
        Some(o) => o,
        None => return 0,
    };

    eprintln!("DEBUG obj: {:?}", obj);

    let prompt_cached = obj
        .get("prompt_tokens_details")
        .and_then(|v| v.as_object())
        .and_then(|o| o.get("cached_tokens"))
        .and_then(|v| v.as_f64());

    let input_cached = obj
        .get("input_tokens_details")
        .and_then(|v| v.as_object())
        .and_then(|o| o.get("cached_tokens"))
        .and_then(|v| v.as_f64());

    eprintln!(
        "DEBUG prompt_cached: {:?}, input_cached: {:?}",
        prompt_cached, input_cached
    );

    let candidates: Vec<Option<f64>> = vec![
        obj.get("cached_tokens").and_then(|v| v.as_f64()),
        obj.get("cache_read_input_tokens").and_then(|v| v.as_f64()),
        prompt_cached,
        input_cached,
        obj.get("prompt_eval_cached_count").and_then(|v| v.as_f64()),
    ];

    eprintln!("DEBUG candidates: {:?}", candidates);

    for candidate in candidates {
        if let Some(c) = candidate {
            if c >= 0.0 {
                return c as i32;
            }
        }
    }

    0
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_model_key() {
        let (m, p) = parse_model_key("gpt-4o (openai)");
        assert_eq!(m, "gpt-4o");
        assert_eq!(p, "openai");

        let (m, p) = parse_model_key("deepseek-chat");
        assert_eq!(m, "deepseek-chat");
        assert_eq!(p, "unknown");

        let (m, p) = parse_model_key("Grok CLI (Grok Build)");
        assert_eq!(m, "Grok CLI");
        assert_eq!(p, "Grok Build");
    }

    #[test]
    fn test_resolve_tokens_counts() {
        let (p, c) = resolve_tokens_counts(b"{}", 10, 5);
        assert_eq!(p, 10);
        assert_eq!(c, 5);

        let (p, c) =
            resolve_tokens_counts(br#"{"prompt_tokens":100,"completion_tokens":50}"#, 10, 5);
        assert_eq!(p, 100);
        assert_eq!(c, 50);

        let (p, c) = resolve_tokens_counts(br#"{"input_tokens":200,"output_tokens":75}"#, 10, 5);
        assert_eq!(p, 200);
        assert_eq!(c, 75);

        let (p, c) = resolve_tokens_counts(b"not json", 42, 7);
        assert_eq!(p, 42);
        assert_eq!(c, 7);
    }

    #[test]
    fn test_cached_tokens_from_json() {
        assert_eq!(cached_tokens_from_json(b""), 0);
        assert_eq!(cached_tokens_from_json(br#"{"cached_tokens":21}"#), 21);
        assert_eq!(
            cached_tokens_from_json(br#"{"cache_read_input_tokens":22}"#),
            22
        );
        assert_eq!(
            cached_tokens_from_json(br#"{"prompt_tokens_details":{"cached_tokens":23}}"#),
            23
        );
        let result = cached_tokens_from_json(br#"{"input_tokens_details":{"cached_tokens":24}}"#);
        assert_eq!(result, 24);
        assert_eq!(
            cached_tokens_from_json(br#"{"prompt_eval_cached_count":25}"#),
            25
        );
    }

    #[test]
    fn test_tracker_lifecycle() {
        let tracker = new_tracker();

        // Initially empty
        let state = tracker.get_active_state(None);
        assert_eq!(state.active_requests.len(), 0);

        // Request starts
        tracker.track_pending("claude-sonnet-4-6", "anthropic", "conn_123", true, false);
        let state = tracker.get_active_state(None);
        assert_eq!(state.active_requests.len(), 1);
        assert_eq!(state.active_requests[0].provider, "anthropic");

        // Request finishes
        tracker.track_pending("claude-sonnet-4-6", "anthropic", "conn_123", false, false);
        tracker.push_recent(
            RecentRequest {
                timestamp: now_rfc3339(),
                model: "claude-sonnet-4-6".to_string(),
                provider: "anthropic".to_string(),
                prompt_tokens: 100,
                completion_tokens: 50,
                cached_tokens: 0,
                status: "success".to_string(),
                requested_model: String::new(),
                combo_name: String::new(),
                latency_ms: None,
                loop_warning: String::new(),
            },
            None,
        );

        let state = tracker.get_active_state(None);
        assert_eq!(state.active_requests.len(), 0);
        assert_eq!(state.recent_requests.len(), 1);
    }

    #[test]
    fn test_tracker_subscription() {
        let tracker = new_tracker();
        let (rx, _unsub) = tracker.subscribe();

        tracker.track_pending("gpt-4o", "openai", "conn_abc", true, false);

        match rx.recv_timeout(std::time::Duration::from_millis(500)) {
            Ok(payload) => {
                assert!(!payload.is_empty());
            }
            Err(_) => {
                panic!("timed out waiting for subscription broadcast");
            }
        }
    }
}

#[cfg(test)]
fn now_rfc3339() -> String {
    let now = SystemTime::now();
    let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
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

#[cfg(test)]
fn is_leap_year(year: u64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}
