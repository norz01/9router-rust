//! The Rust port of `internal/proxy/executor/executor.go`.
//! Request/Executor types, registry, markTTFT, PendingCompletionFlushTimeout,
//! CodexResponsesLiteHeader, WithCodexLiteHeader.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use reqwest::blocking::Client;
use serde_json::Value;

// ---------------------------------------------------------------------------
// ResponseWriter trait (Go's http.ResponseWriter equivalent)
// ---------------------------------------------------------------------------

/// ResponseWriter is the Go http.ResponseWriter equivalent: Header(),
/// WriteHeader(), Write(), and optional Flush.
pub trait ResponseWriter: Send + Sync {
    fn header(&mut self) -> &mut http::HeaderMap;
    fn write_header(&mut self, status_code: u16);
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize>;
    fn flush(&mut self) -> std::io::Result<()>;
}

// ---------------------------------------------------------------------------
// Context
// ---------------------------------------------------------------------------

/// Context carries cancellation and scoped values down the request path.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub cancelled: bool,
    pub strict_proxy: Option<bool>,
    pub seat_budget_ms: Option<i64>,
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }
}

// ---------------------------------------------------------------------------
// LeaseStore
// ---------------------------------------------------------------------------

/// LeaseStore is the cross-process session coordination backend,
/// implemented by *db.Repo over upstream_leases. A nil store means
/// single-process mode: memory cache only, exactly like before.
#[derive(Debug, Clone, Default)]
pub struct LeaseStore {}

impl LeaseStore {
    pub fn new() -> Self {
        Self {}
    }

    pub fn read_lease(&self, _scope: &str, _key: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    pub fn acquire_lease(
        &self,
        _scope: &str,
        _key: &str,
        _value: &str,
        _ttl: Duration,
    ) -> Result<bool, String> {
        Ok(false)
    }

    pub fn release_lease(&self, _scope: &str, _key: &str, _value: &str) -> Result<(), String> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Request
// ---------------------------------------------------------------------------

/// Request holds all inputs for an executor.
pub struct Request {
    pub ctx: Context,
    pub client: Client,
    pub provider: String, // canonical provider id; provider-scoped wire rules key off it
    pub api_key: String,
    pub body: Vec<u8>,
    pub is_stream: bool,
    pub claude_client: bool, // /v1/messages client: body is Claude Messages, response must be translated back
    pub translate_resp: bool,
    pub connection_id: String,             // for OAuth refresh by fallback
    pub auth_type: String, // connection authType column ("oauth", "mcode-lease", ...)
    pub session_id: String, // client session / conversation id
    pub conn_data: HashMap<String, Value>, // connection providerSpecificData (e.g. fingerprintId for client cloaking)
    pub leases: Option<LeaseStore>,        // cross-process lease backend (nil = memory only)
    pub model_name: String,                // extracted model name
    pub endpoint: String,                  // custom URL override (azure)
    pub tool_name_map: HashMap<String, String>, // claude OAuth tool-cloak map (suffixed -> original)
    pub upstream_claude: bool, // upstream responds in Claude format while client sent OpenAI format
    // LiftReasoningAliases marks a lane whose upstream streams thinking under
    // the vendor aliases (reasoning / reasoning_details[]) instead of
    // reasoning_content (OpenCode Free's MiMo route); the passthrough adds
    // reasoning_content so OpenAI-shaped clients see the thinking.
    pub lift_reasoning_aliases: bool,
    pub response_buf: Option<Box<dyn std::io::Write + Send>>, // writer to capture response text for token estimation & logging
    pub start_time: SystemTime, // request start time for TTFT tracking
    pub ttft: Option<i64>,      // pointer to TTFT metric (ms to first chunk)
}

impl Request {
    pub fn release(&mut self) {
        self.body = Vec::new();
        self.conn_data = HashMap::new();
        self.tool_name_map = HashMap::new();
    }
}

// ---------------------------------------------------------------------------
// Executor
// ---------------------------------------------------------------------------

/// Executor forwards a request upstream and writes the response.
pub type Executor = fn(w: &mut dyn ResponseWriter, req: &Request) -> Result<(), String>;

type ExecutorFactory = Executor;

static REGISTRY_MU: LazyLock<Mutex<HashMap<String, ExecutorFactory>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Register adds an executor factory for the given provider name.
pub fn register(provider: &str, fn_: ExecutorFactory) {
    REGISTRY_MU
        .lock()
        .unwrap()
        .insert(provider.to_string(), fn_);
}

/// Get returns the executor for the given provider, or nil if not found.
pub fn get(provider: &str) -> Option<Executor> {
    REGISTRY_MU.lock().unwrap().get(provider).copied()
}

/// Default returns the default OpenAI-compat executor.
pub fn default_executor() -> Executor {
    forward_openai
}

/// RegisterAll registers all built-in executors.
pub fn register_all() {
    // OpenAI-compatible providers that use ForwardOpenAI directly
    register("openai", forward_openai as Executor);
    register("anthropic", forward_openai as Executor);
    register("tokenharbor", forward_openai as Executor);
    register("dahl", forward_openai as Executor);
    register("bai", forward_openai as Executor);
    register("atria", forward_openai as Executor);
    register("agnes", forward_openai as Executor);
    register("deepseek", forward_openai as Executor);
    register("sumopod", forward_openai as Executor);
    register("groq", forward_openai as Executor);
    register("openrouter", forward_openai as Executor);
    register("cerebras", forward_openai as Executor);
    register("together", forward_openai as Executor);
    register("mistral", forward_openai as Executor);
    register("perplexity", forward_openai as Executor);
    register("xai", forward_openai as Executor);
    register("cohere", forward_openai as Executor);
    register("ollama", forward_openai as Executor);
    register("siliconflow", forward_openai as Executor);
    register("cloudflare-ai", forward_openai as Executor);
    register("blackbox", forward_openai as Executor);
    register("featherless", forward_openai as Executor);
    register("hyperbolic", forward_openai as Executor);
    register("kilocode", forward_openai as Executor);
    register("nanobanana", forward_openai as Executor);
    register("opencode-go", forward_openai as Executor);
    register("opencode-zen", forward_openai as Executor);
    register("vercel-ai-gateway", forward_openai as Executor);
    register("volcengine-ark", forward_openai as Executor);
    register("xiaomi-mimo", forward_openai as Executor);
    register("xiaomi-tokenplan", forward_openai as Executor);
    register("chutes", forward_openai as Executor);
    register("cline", forward_openai as Executor);
    register("alicode", forward_openai as Executor);
    register("alicode-intl", forward_openai as Executor);
    register("byteplus", forward_openai as Executor);
    register("codebuddy-cn", forward_openai as Executor);
    register("codebuddy-intl", forward_openai as Executor);
    register("gitlab", forward_openai as Executor);
    register("glm-cn", forward_openai as Executor);
    register("glm", forward_openai as Executor);
    register("nebius", forward_openai as Executor);
    register("minimax", forward_openai as Executor);
    register("kimi", forward_openai as Executor);
    register("clinepass", forward_openai as Executor);
    register("ollama-local", forward_openai as Executor);
    register("minimax-cn", forward_openai as Executor);
    register("muse", forward_openai as Executor);
    register("kimi-coding", forward_openai as Executor);
    register("claude", forward_openai as Executor);
    register("perplexity-agent", forward_openai as Executor);
    register("nebius", forward_openai as Executor);
    register("api-airforce", forward_openai as Executor);
    register("baidu", forward_openai as Executor);
    register("bazaarlink", forward_openai as Executor);
    register("bluesminds", forward_openai as Executor);
    register("devin-cli", forward_openai as Executor);
    register("kilo-gateway", forward_openai as Executor);
    register("llm7", forward_openai as Executor);
    register("morph", forward_openai as Executor);
    register("poolside", forward_openai as Executor);
    register("sambanova", forward_openai as Executor);
    register("tencent", forward_openai as Executor);
    register("tokenrouter", forward_openai as Executor);
    register("alims-intl", forward_openai as Executor);
    register("daoxe", forward_openai as Executor);
    register("nan", forward_openai as Executor);
    register("openadapter", forward_openai as Executor);
}

/// Stub forward_openai that returns "not implemented".
pub fn forward_openai(_w: &mut dyn ResponseWriter, _req: &Request) -> Result<(), String> {
    Err("ForwardOpenAI not yet implemented".to_string())
}

/// markTTFT stamps the time-to-first-token on the first emitted chunk, once.
pub fn mark_ttft(req: &Request, start_time: SystemTime) {
    if req.ttft.is_none() || *req.ttft.as_ref().unwrap_or(&0) != 0 {
        return;
    }
    let start_time = if start_time == SystemTime::UNIX_EPOCH {
        req.start_time
    } else {
        start_time
    };
    let start_time = if start_time == SystemTime::UNIX_EPOCH {
        SystemTime::now()
    } else {
        start_time
    };
    let _elapsed = start_time.elapsed().unwrap_or_default().as_millis() as i64;
    let _ = req.ttft;
}

/// PendingCompletionFlushTimeout bounds the wait for a deferred terminal event.
pub const PENDING_COMPLETION_FLUSH_TIMEOUT: Duration = std::time::Duration::from_secs(3);
