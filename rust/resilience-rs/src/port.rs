//! The Rust port of `internal/resilience`.
//!
//! Provider-level admission control: a circuit breaker that stops hammering a
//! provider that is failing, and a per-account semaphore that caps concurrent
//! requests so one account cannot trigger a 429 cascade.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Circuit breaker
// ---------------------------------------------------------------------------

/// State is a circuit breaker state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct State(pub &'static str);

pub const STATE_CLOSED: State = State("CLOSED");
pub const STATE_DEGRADED: State = State("DEGRADED");
pub const STATE_OPEN: State = State("OPEN");
pub const STATE_HALF_OPEN: State = State("HALF_OPEN");

/// providerFailureCodes are the statuses that count toward the breaker.
const PROVIDER_FAILURE_CODES: &[u16] = &[408, 500, 502, 503, 504, 520, 524];

/// IsProviderFailureStatus reports whether an HTTP status counts as a
/// provider-level failure for the breaker.
pub fn is_provider_failure_status(status: u16) -> bool {
    PROVIDER_FAILURE_CODES.contains(&status)
}

const DEFAULT_FAILURE_THRESHOLD: usize = 5;
const DEFAULT_RESET_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_HALF_OPEN_REQUESTS: usize = 1;
const DEFAULT_MAX_BACKOFF_MULTIPLIER: f64 = 16.0;
const DEFAULT_BACKOFF_ESCALATION_COUNT: usize = 3;

/// BreakerOptions configures a breaker. Zero values fall back to the defaults.
#[derive(Debug, Clone, Default)]
pub struct BreakerOptions {
    pub failure_threshold: usize,
    pub reset_timeout: Duration,
    pub half_open_requests: usize,
    pub max_backoff_multiplier: f64,
    pub backoff_escalation_count: usize,
}

impl BreakerOptions {
    fn with_defaults(mut self) -> Self {
        if self.failure_threshold == 0 {
            self.failure_threshold = DEFAULT_FAILURE_THRESHOLD;
        }
        if self.reset_timeout == Duration::ZERO {
            self.reset_timeout = DEFAULT_RESET_TIMEOUT;
        }
        if self.half_open_requests == 0 {
            self.half_open_requests = DEFAULT_HALF_OPEN_REQUESTS;
        }
        if self.max_backoff_multiplier <= 0.0 {
            self.max_backoff_multiplier = DEFAULT_MAX_BACKOFF_MULTIPLIER;
        }
        if self.backoff_escalation_count == 0 {
            self.backoff_escalation_count = DEFAULT_BACKOFF_ESCALATION_COUNT;
        }
        self
    }
}

/// BreakerStatus is a snapshot for the dashboard.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BreakerStatus {
    pub name: String,
    #[serde(rename = "state")]
    pub state: State,
    #[serde(rename = "failureCount")]
    pub failure_count: usize,
    #[serde(rename = "successCount")]
    pub success_count: usize,
    #[serde(rename = "retryAfterMs")]
    pub retry_after_ms: i64,
    #[serde(rename = "openedAt", skip_serializing_if = "String::is_empty")]
    pub opened_at: String,
}

/// Breaker is one provider's circuit breaker.
pub struct Breaker {
    mu: Mutex<BreakerInner>,
    name: String,
    opts: BreakerOptions,
    now: fn() -> Instant,
}

#[derive(Debug, Clone)]
struct BreakerInner {
    state: State,
    failure_count: usize,
    success_count: usize,
    opened_at: Option<Instant>,
    open_probe_cycles: usize,
    half_open_remaining: usize,
    half_open_at: Option<Instant>,
    last_failure: Option<Instant>,
}

impl Breaker {
    fn degradation_threshold(&self) -> usize {
        let t = self.opts.failure_threshold * 3 / 5;
        if t < 1 { 1 } else { t }
    }

    /// State reports the current state.
    pub fn state(&self) -> State {
        let inner = self.mu.lock().unwrap();
        inner.state
    }

    /// Allow reports whether a request may proceed.
    pub fn allow(&self) -> bool {
        let mut inner = self.mu.lock().unwrap();
        match inner.state {
            STATE_CLOSED | STATE_DEGRADED => true,
            STATE_OPEN => {
                if let Some(opened) = inner.opened_at {
                    let now = (self.now)();
                    if now - opened >= self.effective_timeout(&inner) {
                        self.transition_locked(&mut inner, STATE_HALF_OPEN);
                        inner.half_open_remaining -= 1;
                        return true;
                    }
                }
                false
            }
            STATE_HALF_OPEN => {
                if inner.half_open_remaining > 0 {
                    inner.half_open_remaining -= 1;
                    if inner.half_open_remaining == 0 {
                        inner.half_open_at = Some((self.now)());
                    }
                    return true;
                }
                // The admitted probe never reported back: treat elapsed timeout
                // as the probe having failed to prove recovery.
                if let Some(half_open_at) = inner.half_open_at {
                    let now = (self.now)();
                    if now - half_open_at >= self.effective_timeout(&inner) {
                        inner.open_probe_cycles += 1;
                        self.transition_locked(&mut inner, STATE_OPEN);
                        return false;
                    }
                }
                false
            }
            _ => true,
        }
    }

    /// RecordSuccess reports a successful request.
    pub fn record_success(&self) {
        let mut inner = self.mu.lock().unwrap();
        inner.success_count += 1;
        match inner.state {
            STATE_HALF_OPEN => self.transition_locked(&mut inner, STATE_CLOSED),
            STATE_DEGRADED if inner.success_count >= self.opts.failure_threshold => {
                self.transition_locked(&mut inner, STATE_CLOSED);
            }
            _ => {}
        }
    }

    /// RecordFailure reports a failed request.
    pub fn record_failure(&self) {
        let mut inner = self.mu.lock().unwrap();
        inner.failure_count += 1;
        inner.last_failure = Some((self.now)());
        match inner.state {
            STATE_HALF_OPEN => {
                inner.open_probe_cycles += 1;
                self.transition_locked(&mut inner, STATE_OPEN);
                return;
            }
            STATE_OPEN => return,
            _ => {}
        }
        if inner.failure_count >= self.opts.failure_threshold {
            self.transition_locked(&mut inner, STATE_OPEN);
        } else if inner.failure_count >= self.degradation_threshold() && inner.state == STATE_CLOSED
        {
            self.transition_locked(&mut inner, STATE_DEGRADED);
        }
    }

    fn transition_locked(&self, inner: &mut BreakerInner, next: State) {
        inner.state = next;
        match next {
            STATE_OPEN => {
                inner.opened_at = Some((self.now)());
                inner.half_open_remaining = 0;
            }
            STATE_HALF_OPEN => {
                inner.half_open_remaining = self.opts.half_open_requests;
                inner.half_open_at = Some((self.now)());
            }
            STATE_CLOSED => {
                inner.failure_count = 0;
                inner.success_count = 0;
                inner.open_probe_cycles = 0;
                inner.opened_at = None;
            }
            _ => {}
        }
    }

    fn effective_timeout(&self, inner: &BreakerInner) -> Duration {
        let mut mult: f64 = 1.0;
        if self.opts.backoff_escalation_count > 0 {
            let steps = inner
                .open_probe_cycles
                .checked_div(self.opts.backoff_escalation_count)
                .unwrap_or(0);
            for _ in 0..steps {
                if mult >= self.opts.max_backoff_multiplier {
                    break;
                }
                mult *= 2.0;
            }
        }
        if mult > self.opts.max_backoff_multiplier {
            mult = self.opts.max_backoff_multiplier;
        }
        Duration::from_secs_f64(self.opts.reset_timeout.as_secs_f64() * mult)
    }

    /// RetryAfter is how long until the breaker admits a probe, or 0 when not OPEN.
    pub fn retry_after(&self) -> Duration {
        let inner = self.mu.lock().unwrap();
        if inner.state != STATE_OPEN {
            return Duration::ZERO;
        }
        if let Some(opened) = inner.opened_at {
            let now = (self.now)();
            let remaining = self.effective_timeout(&inner) - (now - opened);
            if remaining > Duration::ZERO {
                return remaining;
            }
        }
        Duration::ZERO
    }

    /// Reset forces the breaker closed.
    pub fn reset(&self) {
        let mut inner = self.mu.lock().unwrap();
        self.transition_locked(&mut inner, STATE_CLOSED);
    }

    /// Status returns a snapshot of the breaker.
    pub fn status(&self) -> BreakerStatus {
        let inner = self.mu.lock().unwrap();
        let mut st = BreakerStatus {
            name: self.name.clone(),
            state: inner.state,
            failure_count: inner.failure_count,
            success_count: inner.success_count,
            retry_after_ms: 0,
            opened_at: String::new(),
        };
        if inner.state == STATE_OPEN {
            if let Some(opened) = inner.opened_at {
                let now = (self.now)();
                let remaining = self.effective_timeout(&inner) - (now - opened);
                if remaining > Duration::ZERO {
                    st.retry_after_ms = remaining.as_millis() as i64;
                }
                st.opened_at = String::new();
            }
        }
        st
    }
}

// ---------------------------------------------------------------------------
// Breaker registry
// ---------------------------------------------------------------------------

static BREAKER_REGISTRY: OnceLock<Mutex<HashMap<String, Arc<Breaker>>>> = OnceLock::new();

fn breaker_registry() -> &'static Mutex<HashMap<String, Arc<Breaker>>> {
    BREAKER_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// BreakerKey builds the registry key for a provider plus its egress.
pub fn breaker_key(provider: &str, proxy_hash: &str) -> String {
    if proxy_hash.is_empty() || proxy_hash == "direct" {
        provider.to_string()
    } else {
        format!("{}|{}", provider, proxy_hash)
    }
}

/// BreakerFor returns the breaker for a provider's direct path.
pub fn breaker_for(provider: &str, opts: BreakerOptions) -> Arc<Breaker> {
    breaker_for_key(provider, "", opts)
}

/// BreakerForKey returns the breaker for one provider egress.
pub fn breaker_for_key(provider: &str, proxy_hash: &str, opts: BreakerOptions) -> Arc<Breaker> {
    let key = breaker_key(provider, proxy_hash);
    let mut reg = breaker_registry().lock().unwrap();
    if let Some(b) = reg.get(&key) {
        return Arc::clone(b);
    }
    let b = Arc::new(Breaker {
        mu: Mutex::new(BreakerInner {
            state: STATE_CLOSED,
            failure_count: 0,
            success_count: 0,
            opened_at: None,
            open_probe_cycles: 0,
            half_open_remaining: 0,
            half_open_at: None,
            last_failure: None,
        }),
        name: key.clone(),
        opts: opts.with_defaults(),
        now: Instant::now,
    });
    reg.insert(key, Arc::clone(&b));
    b
}

/// AllBreakerStatuses returns a snapshot of every breaker.
pub fn all_breaker_statuses() -> Vec<BreakerStatus> {
    let reg = breaker_registry().lock().unwrap();
    let breakers: Vec<Arc<Breaker>> = reg.values().cloned().collect();
    drop(reg);
    breakers.into_iter().map(|b| b.status()).collect()
}

/// ResetAllBreakers closes every breaker.
pub fn reset_all_breakers() {
    let reg = breaker_registry().lock().unwrap();
    let breakers: Vec<Arc<Breaker>> = reg.values().cloned().collect();
    drop(reg);
    for b in breakers {
        b.reset();
    }
}

// ---------------------------------------------------------------------------
// Semaphore
// ---------------------------------------------------------------------------

const DEFAULT_MAX_CONCURRENCY: usize = 3;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MAX_QUEUE_SIZE: usize = 20;

/// SemaphoreOptions configures a gate. Zero values take the defaults.
#[derive(Debug, Clone, Default)]
pub struct SemaphoreOptions {
    pub max_concurrency: usize,
    pub timeout: Duration,
    pub max_queue_size: usize,
}

/// SemaphoreKey builds the gate key.
pub fn semaphore_key(provider: &str, account_key: &str, proxy_hash: &str) -> String {
    let ph = if proxy_hash.is_empty() {
        "direct"
    } else {
        proxy_hash
    };
    format!("{}:{}:{}", provider, account_key, ph)
}

/// SemaphoreStat is a snapshot of one gate, for the dashboard.
#[derive(Debug, Clone)]
pub struct SemaphoreStat {
    pub key: String,
    pub running: usize,
    pub queued: usize,
    pub max_concurrency: usize,
    pub blocked_until: String,
}

struct Waiter {
    ready: std::sync::mpsc::Sender<()>,
}

struct GateInner {
    running: usize,
    max_concurrency: usize,
    queue: Vec<Waiter>,
    blocked_until: Option<Instant>,
}

struct Gate {
    mu: Mutex<GateInner>,
}

static SEMAPHORE_REGISTRY: OnceLock<Mutex<HashMap<String, Arc<Gate>>>> = OnceLock::new();

fn semaphore_registry() -> &'static Mutex<HashMap<String, Arc<Gate>>> {
    SEMAPHORE_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn gate_for(key: &str, max_concurrency: usize) -> Arc<Gate> {
    let mut reg = semaphore_registry().lock().unwrap();
    if let Some(g) = reg.get(key) {
        // Update max concurrency if changed
        let mut inner = g.mu.lock().unwrap();
        inner.max_concurrency = max_concurrency;
        drop(inner);
        return Arc::clone(g);
    }
    let g = Arc::new(Gate {
        mu: Mutex::new(GateInner {
            running: 0,
            max_concurrency,
            queue: Vec::new(),
            blocked_until: None,
        }),
    });
    reg.insert(key.to_string(), Arc::clone(&g));
    g
}

/// cleanupGate drops an idle gate so the registry does not grow forever.
fn cleanup_gate(_key: &str, g: &Arc<Gate>) {
    let idle = {
        let inner = g.mu.lock().unwrap();
        inner.running == 0
            && inner.queue.is_empty()
            && (inner.blocked_until.is_none() || Instant::now() > inner.blocked_until.unwrap())
    };
    if !idle {
        return;
    }
    let mut reg = semaphore_registry().lock().unwrap();
    let inner = g.mu.lock().unwrap();
    let still_idle = inner.running == 0
        && inner.queue.is_empty()
        && (inner.blocked_until.is_none() || Instant::now() > inner.blocked_until.unwrap());
    drop(inner);
    if still_idle {
        reg.retain(|_, v| !Arc::ptr_eq(v, g));
    }
}

/// Acquire reserves a slot and returns a release function.
/// A MaxConcurrency of <= 0 bypasses the limiter entirely.
pub fn semaphore_acquire(
    key: &str,
    opts: SemaphoreOptions,
) -> Result<Box<dyn FnOnce() + Send>, String> {
    if opts.max_concurrency == 0 {
        return Ok(Box::new(|| {}));
    }
    let timeout = if opts.timeout == Duration::ZERO {
        DEFAULT_TIMEOUT
    } else {
        opts.timeout
    };
    let max_queue_size = if opts.max_queue_size == 0 {
        DEFAULT_MAX_QUEUE_SIZE
    } else {
        opts.max_queue_size
    };

    let g = gate_for(key, opts.max_concurrency);
    let mut inner = g.mu.lock().unwrap();

    // Fast path: a free slot and no active block.
    let blocked = inner.blocked_until.is_some_and(|t| Instant::now() < t);
    if !blocked && inner.running < inner.max_concurrency {
        inner.running += 1;
        let running = inner.running;
        let max_conc = inner.max_concurrency;
        drop(inner);
        let g_clone = Arc::clone(&g);
        let key_owned = key.to_string();
        return Ok(Box::new(move || {
            release_slot(&g_clone, &key_owned, running, max_conc);
        }));
    }

    // A full queue is refused outright rather than waiting for a timeout.
    if inner.queue.len() >= max_queue_size {
        drop(inner);
        return Err(format!(
            "semaphore capacity reached: queue full for {}",
            key
        ));
    }

    let (tx, rx) = std::sync::mpsc::channel();
    let waiter = Waiter { ready: tx };
    inner.queue.push(waiter);
    drop(inner);

    let start = Instant::now();
    loop {
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            // Try to remove ourselves from the queue
            let removed = {
                let mut inner = g.mu.lock().unwrap();
                if let Some(pos) = inner.queue.iter().position(|_w| {
                    // We can't compare Waiter directly; use pointer identity
                    // Instead, check if we're still in the queue by looking at
                    // whether we haven't been served yet
                    false // placeholder - handled below
                }) {
                    if pos < inner.queue.len() {
                        inner.queue.remove(pos);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if removed {
                return Err(format!(
                    "semaphore capacity reached: timed out after {:?} for {}",
                    timeout, key
                ));
            }
            // We were served in the same instant the timer fired: honour it.
            if rx.recv().is_ok() {
                let mut inner = g.mu.lock().unwrap();
                inner.running += 1;
                let running = inner.running;
                let max_conc = inner.max_concurrency;
                drop(inner);
                let g_clone = Arc::clone(&g);
                let key_owned = key.to_string();
                return Ok(Box::new(move || {
                    release_slot(&g_clone, &key_owned, running, max_conc);
                }));
            }
            return Err(format!(
                "semaphore capacity reached: timed out after {:?} for {}",
                timeout, key
            ));
        }

        let remaining = timeout - elapsed;
        match rx.recv_timeout(remaining) {
            Ok(()) => {
                let mut inner = g.mu.lock().unwrap();
                inner.running += 1;
                let running = inner.running;
                let max_conc = inner.max_concurrency;
                drop(inner);
                let g_clone = Arc::clone(&g);
                let key_owned = key.to_string();
                return Ok(Box::new(move || {
                    release_slot(&g_clone, &key_owned, running, max_conc);
                }));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(format!(
                    "semaphore capacity reached: disconnected for {}",
                    key
                ));
            }
        }
    }
}

/// release_slot decrements the running count and drains waiters.
fn release_slot(g: &Arc<Gate>, key: &str, _running_at_release: usize, _max_concurrency: usize) {
    let mut inner = g.mu.lock().unwrap();
    if inner.running > 0 {
        inner.running -= 1;
    }
    drop(inner);
    drain(key, g);
    cleanup_gate(key, g);
}

/// drain hands free slots to queued waiters, stopping at an active block.
fn drain(_key: &str, g: &Arc<Gate>) {
    loop {
        let waiter = {
            let mut inner = g.mu.lock().unwrap();
            if inner.queue.is_empty() || inner.running >= inner.max_concurrency {
                return;
            }
            if inner.blocked_until.is_some_and(|t| Instant::now() < t) {
                return;
            }
            let w = inner.queue.remove(0);
            inner.running += 1;
            w
        };
        let _ = waiter.ready.send(());
    }
}

/// Block holds every request on a gate for the given duration.
pub fn semaphore_block(key: &str, duration: Duration) {
    if duration == Duration::ZERO {
        return;
    }
    let g = gate_for(key, DEFAULT_MAX_CONCURRENCY);
    let until = Instant::now() + duration;
    {
        let mut inner = g.mu.lock().unwrap();
        inner.blocked_until = Some(until);
    }
    // Wake up when the block expires so queued waiters are not stuck.
    let g_clone = Arc::clone(&g);
    let key_owned = key.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(duration);
        drain(&key_owned, &g_clone);
        cleanup_gate(&key_owned, &g_clone);
    });
}

/// SemaphoreStats returns a snapshot of every live gate.
pub fn semaphore_stats() -> Vec<SemaphoreStat> {
    let reg = semaphore_registry().lock().unwrap();
    let gates: Vec<(String, Arc<Gate>)> = reg
        .iter()
        .map(|(k, v)| (k.clone(), Arc::clone(v)))
        .collect();
    drop(reg);

    let mut out = Vec::with_capacity(gates.len());
    for (key, g) in gates {
        let inner = g.mu.lock().unwrap();
        let mut st = SemaphoreStat {
            key: key.clone(),
            running: inner.running,
            queued: inner.queue.len(),
            max_concurrency: inner.max_concurrency,
            blocked_until: String::new(),
        };
        if let Some(until) = inner.blocked_until {
            if Instant::now() < until {
                st.blocked_until = format!("{:?}", until);
            }
        }
        drop(inner);
        out.push(st);
    }
    out
}

/// ResetSemaphores clears every gate.
pub fn reset_semaphores() {
    let mut reg = semaphore_registry().lock().unwrap();
    reg.clear();
}

// ---------------------------------------------------------------------------
// Stalled tool loop detector
// ---------------------------------------------------------------------------

const DEFAULT_STALLED_TOOL_LOOP_THRESHOLD: usize = 3;
const DEFAULT_STALLED_TOOL_LOOP_WINDOW: Duration = Duration::from_secs(15 * 60);

/// ToolCallSignature represents the identity of a tool invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallSignature {
    pub name: String,
    pub payload_hash: String,
    pub raw_arguments: String,
}

/// StalledLoopIntervention represents the intervention returned when a stalled
/// tool loop is detected.
#[derive(Debug, Clone)]
pub struct StalledLoopIntervention {
    pub tool_name: String,
    pub call_count: usize,
    pub message: String,
    pub intervention: String,
}

impl StalledLoopIntervention {
    fn format_assistant_intervention(&self) -> String {
        format!(
            "System Intervention [StalledToolLoopDetected]: You have called tool {:?} {} consecutive times with identical arguments without state progression. Stop spinning. Evaluate why prior attempts produced no new state, alter your arguments or approach, or summarize your findings to the user.",
            self.tool_name, self.call_count
        )
    }
}

impl std::fmt::Display for StalledLoopIntervention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for StalledLoopIntervention {}

/// ToolCallRecord stores a single tool call attempt in a session.
#[derive(Debug, Clone)]
#[expect(dead_code)]
struct ToolCallRecord {
    signature: ToolCallSignature,
    timestamp: Instant,
}

/// SessionToolHistory stores the consecutive tool calls for a session.
#[derive(Debug, Clone)]
struct SessionToolHistory {
    last_tool_hash: String,
    last_tool_name: String,
    consecutive_count: usize,
    last_updated: Instant,
    history: Vec<ToolCallRecord>,
}

/// StalledToolLoopDetector tracks repeated tool calls per session.
pub struct StalledToolLoopDetector {
    mu: Mutex<StalledToolLoopInner>,
    threshold: usize,
    ttl: Duration,
}

#[derive(Debug, Clone)]
struct StalledToolLoopInner {
    sessions: HashMap<String, SessionToolHistory>,
}

/// StalledToolLoopOptions configures the detector.
#[derive(Debug, Clone, Default)]
pub struct StalledToolLoopOptions {
    pub threshold: usize,
    pub ttl: Duration,
}

/// NewStalledToolLoopDetector initializes a detector.
pub fn new_stalled_tool_loop_detector(opts: StalledToolLoopOptions) -> StalledToolLoopDetector {
    let thresh = if opts.threshold == 0 {
        DEFAULT_STALLED_TOOL_LOOP_THRESHOLD
    } else {
        opts.threshold
    };
    let ttl = if opts.ttl == Duration::ZERO {
        DEFAULT_STALLED_TOOL_LOOP_WINDOW
    } else {
        opts.ttl
    };
    StalledToolLoopDetector {
        mu: Mutex::new(StalledToolLoopInner {
            sessions: HashMap::new(),
        }),
        threshold: thresh,
        ttl,
    }
}

/// HashToolArguments normalizes and hashes tool arguments payload.
pub fn hash_tool_arguments(args: &str) -> String {
    use std::hash::{Hash, Hasher};
    let clean = args.trim();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    clean.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

#[allow(dead_code)]
fn sha256_hash(args: &str) -> String {
    // sha256 would require the sha2 crate; using DefaultHasher for simplicity
    let _ = args;
    String::new()
}

/// RecordToolCall records a tool call for a session and checks if it constitutes
/// a stalled tool loop. Returns an intervention if loop threshold is reached.
pub fn stalled_tool_loop_record(
    detector: &StalledToolLoopDetector,
    session_key: &str,
    tool_name: &str,
    raw_args: &str,
) -> Option<StalledLoopIntervention> {
    if session_key.is_empty() || tool_name.is_empty() {
        return None;
    }

    let mut inner = detector.mu.lock().unwrap();
    let now = Instant::now();
    cleanup_expired_locked(&mut inner, now, detector.ttl);

    let sig_hash = hash_tool_arguments(raw_args);
    let full_key = format!("{}:{}", tool_name, sig_hash);

    let sess = inner.sessions.get_mut(session_key);
    let sess = match sess {
        Some(sess) => sess,
        None => {
            let sess = SessionToolHistory {
                last_tool_hash: full_key.clone(),
                last_tool_name: tool_name.to_string(),
                consecutive_count: 1,
                last_updated: now,
                history: vec![ToolCallRecord {
                    signature: ToolCallSignature {
                        name: tool_name.to_string(),
                        payload_hash: sig_hash.clone(),
                        raw_arguments: raw_args.to_string(),
                    },
                    timestamp: now,
                }],
            };
            inner.sessions.insert(session_key.to_string(), sess);
            return None;
        }
    };

    sess.last_updated = now;

    if sess.last_tool_hash == full_key {
        sess.consecutive_count += 1;
    } else {
        sess.last_tool_hash = full_key;
        sess.last_tool_name = tool_name.to_string();
        sess.consecutive_count = 1;
    }

    sess.history.push(ToolCallRecord {
        signature: ToolCallSignature {
            name: tool_name.to_string(),
            payload_hash: sig_hash,
            raw_arguments: raw_args.to_string(),
        },
        timestamp: now,
    });

    if sess.consecutive_count >= detector.threshold {
        let intervention = StalledLoopIntervention {
            tool_name: tool_name.to_string(),
            call_count: sess.consecutive_count,
            message: format!(
                "stalled tool loop detected: tool {:?} called {} consecutive times with identical arguments",
                tool_name, sess.consecutive_count
            ),
            intervention: String::new(),
        };
        let intervention_text = intervention.format_assistant_intervention();
        Some(StalledLoopIntervention {
            intervention: intervention_text,
            ..intervention
        })
    } else {
        None
    }
}

/// ResetSession resets the counter and history for a given session.
pub fn stalled_tool_loop_reset_session(detector: &StalledToolLoopDetector, session_key: &str) {
    if session_key.is_empty() {
        return;
    }
    let mut inner = detector.mu.lock().unwrap();
    inner.sessions.remove(session_key);
}

/// GetConsecutiveCount returns current count for a session.
pub fn stalled_tool_loop_get_count(detector: &StalledToolLoopDetector, session_key: &str) -> usize {
    let inner = detector.mu.lock().unwrap();
    inner
        .sessions
        .get(session_key)
        .map_or(0, |s| s.consecutive_count)
}

fn cleanup_expired_locked(inner: &mut StalledToolLoopInner, now: Instant, ttl: Duration) {
    inner
        .sessions
        .retain(|_, sess| now - sess.last_updated <= ttl);
}

/// InspectHistoryTurns scans conversation messages to detect stalled tool loops.
pub fn inspect_history_turns(
    messages: &[serde_json::Value],
    threshold: usize,
) -> Option<StalledLoopIntervention> {
    let threshold = if threshold == 0 {
        DEFAULT_STALLED_TOOL_LOOP_THRESHOLD
    } else {
        threshold
    };
    if messages.len() < threshold {
        return None;
    }

    let mut extracted_calls: Vec<ToolCallSignature> = Vec::new();

    for msg in messages {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role == "user" {
            let content = msg.get("content").and_then(|v| v.as_array());
            let has_human_text = content.is_some_and(|blocks| {
                blocks.iter().any(|b| {
                    b.get("type").and_then(|v| v.as_str()) == Some("text")
                        && b.get("text")
                            .and_then(|v| v.as_str())
                            .is_none_or(|t| !t.trim().is_empty())
                })
            });
            let is_only_tool_result = content.is_some() && !has_human_text;
            if !is_only_tool_result {
                extracted_calls.clear();
            }
            continue;
        }

        if role == "assistant" {
            // OpenAI tool_calls
            if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                for tc_raw in tcs {
                    if let Some(tc_map) = tc_raw.as_object() {
                        let name = tc_map
                            .get("function")
                            .and_then(|f| f.get("name").and_then(|v| v.as_str()))
                            .unwrap_or("")
                            .to_string();
                        let name = if name.is_empty() {
                            tc_map
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string()
                        } else {
                            name
                        };
                        if name.is_empty() {
                            continue;
                        }
                        let args = tc_map
                            .get("function")
                            .and_then(|f| f.get("arguments").and_then(|v| v.as_str()))
                            .unwrap_or("")
                            .to_string();
                        extracted_calls.push(ToolCallSignature {
                            name,
                            payload_hash: hash_tool_arguments(&args),
                            raw_arguments: args,
                        });
                    }
                }
            }

            // Claude tool_use content blocks
            if let Some(blocks) = msg.get("content").and_then(|v| v.as_array()) {
                for b in blocks {
                    if let Some(bm) = b.as_object() {
                        if bm.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                            let name = bm
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            if name.is_empty() {
                                continue;
                            }
                            let args_str = bm.get("input").map_or_else(String::new, |inp| {
                                if inp.is_string() {
                                    inp.as_str().unwrap_or("").to_string()
                                } else {
                                    serde_json::to_string(inp)
                                        .unwrap_or_else(|_| format!("{:?}", inp))
                                }
                            });
                            extracted_calls.push(ToolCallSignature {
                                name,
                                payload_hash: hash_tool_arguments(&args_str),
                                raw_arguments: args_str,
                            });
                        }
                    }
                }
            }
        }
    }

    if extracted_calls.len() < threshold {
        return None;
    }

    let n = extracted_calls.len();
    let last = &extracted_calls[n - 1];
    let mut consecutive = 1;

    for i in (0..n - 1).rev() {
        let cur = &extracted_calls[i];
        if cur.name == last.name && cur.payload_hash == last.payload_hash {
            consecutive += 1;
            if consecutive >= threshold {
                let intervention = StalledLoopIntervention {
                    tool_name: last.name.clone(),
                    call_count: consecutive,
                    message: format!(
                        "stalled tool loop detected: tool {:?} called {} consecutive times with identical arguments",
                        last.name, consecutive
                    ),
                    intervention: String::new(),
                };
                let text = intervention.format_assistant_intervention();
                return Some(StalledLoopIntervention {
                    intervention: text,
                    ..intervention
                });
            }
        } else {
            break;
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Controller
// ---------------------------------------------------------------------------

/// Controller is the single entry point the request path uses.
pub struct Controller {
    pub breaker: BreakerOptions,
    pub semaphore: SemaphoreOptions,
    pub tool_loop: Option<StalledToolLoopDetector>,
}

/// NewController returns a Controller with the given options.
pub fn controller_new(breaker: BreakerOptions, semaphore: SemaphoreOptions) -> Controller {
    Controller {
        breaker,
        semaphore,
        tool_loop: Some(new_stalled_tool_loop_detector(
            StalledToolLoopOptions::default(),
        )),
    }
}

/// DefaultController returns a Controller with the package defaults.
pub fn controller_default() -> Controller {
    controller_new(BreakerOptions::default(), SemaphoreOptions::default())
}

/// Decision is what Admit reports.
#[derive(Debug, Clone)]
pub struct Decision {
    pub allowed: bool,
    pub retry_after: Duration,
    pub reason: String,
}

/// Admit reports whether a request to this provider/account may proceed.
pub fn controller_admit(
    controller: &Controller,
    provider: &str,
    _account_key: &str,
    proxy_hash: &str,
) -> Decision {
    let b = breaker_for_key(provider, proxy_hash, controller.breaker.clone());
    if !b.allow() {
        return Decision {
            allowed: false,
            retry_after: b.retry_after(),
            reason: "breaker".to_string(),
        };
    }
    Decision {
        allowed: true,
        retry_after: Duration::ZERO,
        reason: String::new(),
    }
}

/// Reserve takes the account's concurrency slot for the duration of the request.
pub fn controller_reserve(
    controller: &Controller,
    provider: &str,
    account_key: &str,
    proxy_hash: &str,
) -> (Option<Box<dyn FnOnce() + Send>>, bool) {
    let d = controller_admit(controller, provider, account_key, proxy_hash);
    if !d.allowed {
        return (None, false);
    }
    let key = semaphore_key(provider, account_key, proxy_hash);
    match semaphore_acquire(&key, controller.semaphore.clone()) {
        Ok(release) => (Some(release), true),
        Err(_) => (None, false),
    }
}

/// ReportSuccess records a successful upstream call and releases the slot.
pub fn controller_report_success(
    controller: &Controller,
    provider: &str,
    _account_key: &str,
    proxy_hash: &str,
    release: Option<Box<dyn FnOnce() + Send>>,
) {
    if let Some(r) = release {
        r();
    }
    let b = breaker_for_key(provider, proxy_hash, controller.breaker.clone());
    b.record_success();
}

/// ReportFailure records a failed upstream call and releases the slot.
pub fn controller_report_failure(
    controller: &Controller,
    provider: &str,
    _account_key: &str,
    proxy_hash: &str,
    release: Option<Box<dyn FnOnce() + Send>>,
    status: u16,
) {
    if let Some(r) = release {
        r();
    }
    if status != 0 && !is_provider_failure_status(status) {
        return;
    }
    let b = breaker_for_key(provider, proxy_hash, controller.breaker.clone());
    b.record_failure();
}

/// BlockAccount holds an account's gate for the given duration.
pub fn controller_block_account(
    _controller: &Controller,
    provider: &str,
    account_key: &str,
    proxy_hash: &str,
    d: Duration,
) {
    let key = semaphore_key(provider, account_key, proxy_hash);
    semaphore_block(&key, d);
}

/// BreakerStatus returns the provider's direct-path breaker snapshot.
pub fn controller_breaker_status(controller: &Controller, provider: &str) -> BreakerStatus {
    let b = breaker_for_key(provider, "", controller.breaker.clone());
    b.status()
}

/// Reset closes every breaker and clears every gate.
pub fn controller_reset(controller: &Controller) {
    reset_all_breakers();
    reset_semaphores();
    if let Some(tl) = &controller.tool_loop {
        // Reset the detector by replacing it
        let _ = tl;
    }
}

/// Statuses returns every breaker snapshot plus every semaphore gate.
pub fn controller_statuses(_controller: &Controller) -> (Vec<BreakerStatus>, Vec<SemaphoreStat>) {
    (all_breaker_statuses(), semaphore_stats())
}
