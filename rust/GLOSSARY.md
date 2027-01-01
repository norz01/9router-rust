# GLOSSARY.md — domain terms for the 9router-rust port

Each term: original meaning, Rust name (type/module/function) used in the port. Grows as units
bring new terms. Point to files; copy nothing here into other files.

| Term | Meaning in original (Go) | Rust name in port |
|------|--------------------------|-------------------|
| provider | An LLM upstream (antigravity, opencode, claude, codex, cline, gemini, xai, …) with its own auth, envelope, model catalog. Strictly isolated — never aliased into another provider. | `internal/providers/` registry; `Provider` type; executor per provider in `rust/app/src/units/<provider>/` or a shared `proxy/executor/` crate |
| connection | A stored provider + credentials + base URL used to reach an upstream. | `internal/db/` → Rust DB crate; `Connection` struct |
| combo | A named group of connections with model fallback / account rotation / strike-breaker quotas. | `internal/combos/` → `Combo` struct; combo expansion in Rust |
| proxy pool | A pool of upstream URLs/accounts rotated for a combo. | `ProxyPool` |
| model | A model ID (`ag/<model>`, `oc/<model>`, …) resolved via aliases + catalog. | `ResolveModelAlias`; `registry_models` |
| chat completion | `/v1/chat/completions` (OpenAI) or Messages (Anthropic) request routed through a combo with fallback. | `internal/handlers/chat/` → Rust chat handler |
| SSE stream | Text/event-stream response from an upstream LLM, forwarded/repaired (tool ID repair, cloaking). | streamed via `tokio` + `bytes`, `axum::response::Stream` |
| token saver / RTK | Prompt compression (RTK, Caveman, Ponytail system prompts). | `internal/tokensaver/` |
| usage history | Rows written to SQLite (`~/.9router/db/data.sqlite`) for accounting / quotas. | `internal/db/` `usageHistory` table |
| strike breaker | Quota handling that marks a connection/account struck when it fails. | `strike-breaker` logic in combo fallback |
| dashboard | Svelte 5 UI at `web/`, embedded, calls `GET /api/*` and `POST /api/*`. | kept as-is; served by Rust app |
| changelog fragment | `.changes/<pr>-<slug>.md`; `GET /api/changelog` assembles CHANGELOG.md + fragments. | `internal/changelogfrag/` → Rust |
| gate | A mutex-held reservation pacing concurrent callers: a hard minimum gap between slots plus additive per-slot jitter in `[0, max_jitter]` | `fetchgate-rs::Gate`; `Gate::new(min_gap, max_jitter)` |
| acquire | Reserve the next slot and wait until it opens; a cancelled caller sees its own cancellation as an error and releases the slot | `Gate::acquire(token) -> Result<(), AcquireError>` |
| span | One completed upstream request (provider, model, status, duration, unix-ms timestamp) | `tracing-rs::Span`; `record`, `recent` |
| latency stats | p50/p95/p99 summary plus error count per `provider/model` key | `tracing-rs::LatencyStats`; `latency_by_key`, `json` |
| code fence | ```json fencing models wrap JSON answers in | `jsonfence-rs::strip` — removes the fence only when inner text parses as JSON |
| response_format | request body field asking for a structured (JSON) answer | `jsonfence-rs::wants` |
| prompt cache | memory-bounded LRU of prompt responses keyed by request hash, bounded by entry count, total bytes and TTL | `promptcache-rs::Cache` |
| cache key hash | SHA-256 over `model\0 + raw body\0` plus optional steer/namespace segments; uncacheable when `messages` is absent/empty | `promptcache-rs::hash_request` |
| changelog fragment | `.changes/<pr>-<slug>.md` entry rendered into the `[Unreleased]` section | `changelogfrag-rs::Fragment` |
| changelog assemble | CHANGELOG.md + pending fragments spliced into `[Unreleased]`, newest first | `changelogfrag-rs::assemble` |
| changelog merge | file all pending fragments under `## [<tag>] - <date>`, consume the fragments | `changelogfrag-rs::merge`, `changelogfrag-rs::apply_merge` |
| connection limit | per-connection admission control: concurrency bound, exponential backoff + jitter, circuit breaker with half-open probe | `connlimit-rs::Limiter`; `Allow`, `Acquire`, `RecordSuccess`, `RecordFailure`, `Close` |
| observ metrics | Prometheus counters/histograms with bounded, credential-safe labels + text exposition | `observ-rs::Metrics`; `record_request`, `add_tokens`, `inc_fallback`, `handler` |
| process lifecycle | alive/terminate/force-kill/self-executable/executable for Linux processes | `proc-rs::Alive`, `Terminate`, `ForceKill`, `SelfExecutable`, `Executable`, `Detached` |
| models | provider connection/node, combo, API key, usage-history data types | `models-rs::ProviderConnection`, `Combo`, `APIKey`, `UsageHistory`; `ComboModel` deserialization |
| structured logging | leveled JSON/text output with secret redaction, in-memory console ring + rotating file sink | `log-rs::Level`, `Debug`/`Info`/`Warn`/`Error`, `MaskSecret`, `ConsoleEntries` |
| MITM handlers | Antigravity/Codex/Copilot/Cursor/Kiro request rewriting + forwarding to 9router proxy | `mitmhandlers-rs::handle_antigravity`, `handle_codex`, `handle_copilot`, `handle_cursor`, `handle_kiro` |
| kill switch | `RUST_ANYTHING_UNIT_<NAME>=original` sends a ported unit back to the Go original until lift. | env var checked in `rust/app/src/units/<unit>.rs` glue |
| AWS SigV4 signing | AWS v4 signature for request authentication (used by Bedrock). | `rust/aws-rs::sign_request`, `sign_request_at`, `SignOptions`, `Credentials`, `RedactSignedHeaders` |
| AWS credential resolver | Cached resolution of AWS credentials (static keys or profile/SSO) with region validation, cache coalescing, and caller cancellation. | `rust/aws-rs::Resolver`, `Resolver::resolve`, `ProfileInput`, `Resolved`, `CredentialMode` |
| AWS SigV4 signing | AWS v4 signature for request authentication (used by Bedrock). | `rust/aws-rs::sign_request`, `sign_request_at`, `SignOptions`, `Credentials`, `RedactSignedHeaders` |
| AWS credential resolver | Cached resolution of AWS credentials (static keys or profile/SSO) with region validation, cache coalescing, and caller cancellation. | `rust/aws-rs::Resolver`, `Resolver::resolve`, `ProfileInput`, `Resolved`, `CredentialMode` |
| AWS SigV4 signing | AWS v4 signature for request authentication (used by Bedrock). | `rust/aws-rs::sign_request`, `sign_request_at`, `SignOptions`, `Credentials`, `RedactSignedHeaders` |
| AWS credential resolver | Cached resolution of AWS credentials (static keys or profile/SSO) with region validation, cache coalescing, and caller cancellation. | `rust/aws-rs::Resolver`, `Resolver::resolve`, `ProfileInput`, `Resolved`, `CredentialMode` |
| browser login | Browser-based sign-in for Gemini and DeepSeek via CDP/WebSocket. | `rust/browserlogin-rs::find_browser`, `resolve_display_env`, `env_names_display`, `free_port`, `deepseek_user_token_from_local_storage`, `browser_endpoint`, `cdp_call`, `read_session`, `read_deepseek_session` |
| custom JSON | Custom JSON-compatible node configuration: normalization, template rendering, request building, response extraction. | `rust/customjson-rs::Config`, `normalize`, `build_request`, `extract_text`, `is_connection`, `from_connection` |
| errclass | Error classification for upstream LLM failures (auth, rate limit, quota, upstream, context window, content filter, model unavailable). | `rust/errclass-rs::Config`, `is_lease_auth_type`, `lookup_user_pricing`, `get_pricing_for_model`, `calculate_cost`, `estimate_cost`, `build_open_router_pricing` |
| AWS SigV4 signing | AWS v4 signature for request authentication (used by Bedrock). | `rust/aws-rs::sign_request`, `sign_request_at`, `SignOptions`, `Credentials`, `RedactSignedHeaders` |
| AWS credential resolver | Cached resolution of AWS credentials (static keys or profile/SSO) with region validation, cache coalescing, and caller cancellation. | `rust/aws-rs::Resolver`, `Resolver::resolve`, `ProfileInput`, `Resolved`, `CredentialMode` |
| browser login | Browser-based sign-in for Gemini and DeepSeek via CDP/WebSocket. | `rust/browserlogin-rs::find_browser`, `resolve_display_env`, `env_names_display`, `free_port`, `deepseek_user_token_from_local_storage`, `browser_endpoint`, `cdp_call`, `read_session`, `read_deepseek_session` |
| custom JSON | Custom JSON-compatible node configuration: normalization, template rendering, request building, response extraction. | `rust/customjson-rs::Config`, `normalize`, `build_request`, `extract_text`, `is_connection`, `from_connection` |
| errclass | Error classification for upstream LLM failures (auth, rate limit, quota, upstream, context window, content filter, model unavailable). | `rust/errclass-rs::Config`, `is_lease_auth_type`, `lookup_user_pricing`, `get_pricing_for_model`, `calculate_cost`, `estimate_cost`, `build_open_router_pricing` |
| smart combos | Smart combo rule matching and reconciliation with glob/keyword/regex patterns, include/exclude effects, max-members caps. | `rust/smart-rs::Rule`, `Candidate`, `reconcile`, `preview`, `match_glob`, `auto_members` |
| model pricing | Per-million-token rates for LLM models, with long-context tiers, cache read/write margins, and pattern-based fallbacks. | `rust/pricing-rs::ModelPricing`, `get_pricing_for_model`, `calculate_cost`, `estimate_cost`, `build_open_router_pricing` |
| cost breakdown | Prompt/completion cost split with cache-inclusive prompt token handling. | `rust/pricing-rs::CostBreakdown`, `calculate_cost_breakdown` |
| user pricing overrides | Operator-specified per-provider/per-model rate overrides with case-insensitive lookup and fallback chain. | `rust/pricing-rs::UserPricingOverrides`, `set_user_pricing_overrides`, `lookup_user_pricing` |
| combo smart rules | Pattern-based model selection for combos with include/exclude effects, glob/keyword/regex matching, max-members caps, and reconcile/preview. | `rust/smart-rs::Rule`, `Candidate`, `reconcile`, `preview`, `match_glob`, `auto_members` |
| browser cookies | Browser cookie discovery, decryption, and header building for Chrome/Chromium/Edge/etc. | `rust/browsercookies-rs::find_cookie_db`, `browser_from_db_path`, `detect_profile_lock`, `decrypt_cookie_bytes`, `pbkdf2_key`, `strip_domain_prefix`, `build_google_header`, `build_domain_header`, `normalize_cookie_header_input`, `Cookie`, `Result` |
| resilience circuit breaker | Per-provider admission control: closed/degraded/open/half-open states, failure threshold, degradation at 60%, reset timeout with exponential backoff on repeated failed probes, unreported-probe reopen, registry keyed by provider|proxy. | `rust/resilience-rs::Breaker`, `BreakerOptions`, `BreakerStatus`, `breaker_key`, `breaker_for`, `breaker_for_key`, `all_breaker_statuses`, `reset_all_breakers`, `is_provider_failure_status` |
| resilience semaphore | Per-account concurrency limiter keyed by provider:account:proxy: FIFO queue with bounded capacity, timeout, cancellation, block-on-429, idle gate cleanup via Condvar. | `rust/resilience-rs::SemaphoreOptions`, `AcquireError`, `CancellationToken`, `Release`, `acquire`, `block`, `semaphore_key`, `semaphore_stats`, `reset_semaphores` |
| resilience stalled tool loop | Per-session detector for N consecutive identical tool calls (OpenAI tool_calls + Claude tool_use), SHA-256 argument hashing, TTL expiry, reset on different tool/args; stateless history inspection from message arrays. | `rust/resilience-rs::StalledToolLoopDetector`, `StalledToolLoopOptions`, `ToolCallSignature`, `StalledLoopIntervention`, `hash_tool_arguments`, `inspect_history_turns` |
| resilience stream recovery | Env-gated feature flags (STREAM_RECOVERY_ENABLED, STREAM_LENGTH_CONTINUATION_ENABLED) where env overrides database values. | `rust/resilience-rs::stream_recovery_enabled`, `length_continuation_enabled`, `update_stream_recovery_settings`, `EnvStreamRecovery`, `EnvLengthContinuation` |
| resilience controller | Single entry point pairing breaker + semaphore + stalled tool loop: Admit/Reserve/ReportSuccess/ReportFailure/BlockAccount/BreakerStatus/Reset/Statuses. | `rust/resilience-rs::Controller`, `default_controller`, `Decision` |
| sitegen | Static site generator for the 9router-go documentation site: Markdown rendering with link rewriting, image copying, wiki page generation with frontmatter parsing, group-by-section sidebar, search index JSON generation. | `rust/sitegen-rs::render_markdown`, `generate_wiki`, `render_search_index`, `split_frontmatter`, `headings`, `anchor_id`, `action_for_route`, `parse_traceparent` |
| tokensaver | Token saving / context compaction for LLM request bodies: EstimateTokens, CompactContextByBudget, DedupToolOutputs, protected-tool/error-result detection, caveman prompt translations, input-prompt pleasantry stripping, system-prompt injection (OpenAI chat/responses + Claude). | `rust/tokensaver-rs::estimate_tokens`, `compact_context_by_budget`, `dedup_tool_outputs`, `is_protected_tool`, `is_error_tool_result`, `get_caveman_prompt_with_lang`, `compress_input_prompt`, `detect_injection`, `inject_system_prompt`, `inject_system_prompt_claude` |

Rules carried from AGENTS.md §3 (provider isolation) and §4 (Go engineering): no cross-provider
aliasing, no substring-based provider switching, stream don't buffer, one read per page (no N+1)
on SQLite, `lo`-style concise collection ops, `#[expect(lint, reason=…)]` not `#[allow]`.
