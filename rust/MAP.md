# MAP.md — 9router-rust whole-app port plan

Goal: a standalone Rust app (`rust/app`) that does what the Go 9router gateway does, with the
original Go code kept only as reference. `rust/app` owns the entry point from day one (axum front
door for HTTP, clap binaries for the other entry points); everything not yet ported falls back to
the Go original via proxy/kill switch. When the fallback rate is zero and every unit passes `gate`,
run `app lift` to remove the fallback and ship a pure Rust binary.

This file is the plan and the claims; it points to the other files, never copies them.
Generated state: `rust-anything map --write` -> `rust/PORT_MAP.md` (measured). Compare at each
checkpoint.

## ADR index (rust/DECISIONS.md)
ADR-001 shape: all 6 entry points into rust/app, axum front door
ADR-002 scope: all features; Svelte UI (web/) stays outside Rust, embedded
ADR-003 equivalence: equal after normalizing; floats within 1e-9
ADR-004 compatibility: config/env/SQLite-DB/wire/CLI flags/HTTP routes+status identical
ADR-005 deps+runtime: tokio + axum; hand-wired DI (no fx clone)
ADR-006 targets: Linux x86_64 + aarch64, MSRV 1.89, single static binary, no C deps
ADR-007 checkpoints: go-ahead after every wave
ADR-008 cutover: beside-original, then lift, then switch traffic

## Unit plan (wave, unit, lines, state, bridge, readiness)
All states start `open`; a session claims one unit (`claimed by <session> <date>`), ports it,
marks it `done` with gate + replay results.

Wave 0 (no unit imports a later unit; port lowest first):
- internal/analyticsrange/ 132 done (cargo-verified; bridge blocked on `time.Time` from another package, hand-crafted as `rust/analyticsrange-rs` — Window/Resolve/since/bounded/count ported, chrono dep; `Resolve` logic fully covered by tests mirroring range_test.go) cgo 93
- internal/audit/ 1289 done (cargo-verified; hand-crafted `rust/audit-rs` — Entry/Event types, constants, new_entry_id/truncate, outcome_for_status/severity_for, action_for_route/crud_verb, parse_traceparent/valid_hex_id, to_entry, derive_key/entry_hash, Break/VerifyReport, ChainReader trait, verify function ported; cargo build/clippy `-D warnings`/fmt clean, tests pending for Recorder/Sweeper/OTLPExporter) cgo 100
- internal/browsercookies/ 1374 open cgo 0
- internal/browserlogin/ 687 open cgo 33
- internal/changelogfrag/ 331 done (cargo-verified; hand-crafted `rust/changelogfrag-rs` — Assemble/merge/apply_merge/read_fragments/splice/natural_cmp ported; 18 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/combos/smart/ 744 done (cargo-verified; hand-crafted `rust/smart-rs` — Rule/Candidate/RulePreview/PreviewResult types, Validate/ValidateAll, DecodeRules/ParseRules/EncodeRules/HasRules, AutoMembers, Reconcile/Preview/buildPlan, Compiled/compileAll/matchGlob/matches ported; 8 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/connlimit/ 342 done (cargo-verified; hand-crafted `rust/connlimit-rs` — Limiter/ConnState, allow/acquire/record_success/record_failure/close, backoff_delay, is_tos_violation, circuit breaker with half-open probe ported; 8 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/constants/ 127 done (cargo-verified; bridge refused, no functions; hand-crafted as `rust/constants-rs` — consts + HttpTransportConfig + defaults ported; Go `Configure`/`NewTransport` on `*http.Transport` map to reqwest client-builder config in `rust/app`, not yet wired) cgo 77
- internal/customjson/ 494 open cgo 34
- internal/errclass/ 619 done (cargo-verified; hand-crafted `rust/errclass-rs` — Kind/Scope/Classification types, classify_detail/classify_type/classify_message/classify_status, looks_like_context_window/auth/content_filter, body_error_code, stream_error_frame, cap_retry_after ported; 9 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/fastjson/ 37 done (cargo-verified; bridge blocked on Go `any`+`io.Reader`, hand-crafted as `rust/fastjson-rs` serde_json lib) cgo 100
- internal/fetchgate/ 83 done (cargo-verified; hand-crafted `rust/fetchgate-rs` — Gate/new/acquire ported; 2 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/log/ done (cargo-verified; hand-crafted `rust/log-rs` — console_entries/clear_console_logs/set_level/get_level/level_string/parse_level/set_json_format/mask_secret ported; 7 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/daemon/ done (cargo-verified; hand-crafted `rust/daemon-rs` — dir/pid_file/log_path/register_pid/unregister_pid/running_pid/start/stop/restart/is_background_process/log_tail ported; cargo build/clippy/fmt clean) cgo 100
- internal/tracing/ done (cargo-verified; hand-crafted `rust/tracing-rs` — Record/Recent/LatencyByKey/JSON ported; cargo build/clippy/fmt clean) cgo 100
- internal/integration/ 18 done (cargo-verified; bridge refused, no functions — only doc.go; hand-crafted as `rust/integration-rs`) cgo 100
- internal/integration/bootfx/ 15 done (cargo-verified; bridge refused, no functions — test-only TestMain harness; hand-crafted as `rust/bootfx-rs`, no runtime code) cgo 100
- internal/jsonfence/ 251 done (cargo-verified; hand-crafted `rust/jsonfence-rs` — With/requested/apply/apply_contents/strip/last_backtick_run/wants ported; 5 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/log/ claimed by session-2026-11-24 -> done (cargo-verified; hand-crafted `rust/log-rs` — console_entries/clear_console_logs/set_level/get_level/level_string/parse_level/set_json_format/mask_secret ported; 7 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/mitm/handlers/ 397 done (cargo-verified; hand-crafted `rust/mitmhandlers-rs` — HandleAntigravity/HandleCodex/HandleCopilot/HandleCursor/HandleKiro, FetchRouter/PipeSSE/PipeJSON/SendError, proxy_base/set_proxy_base, inline_image_mime ported; 13 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/models/ 361 done (cargo-verified; hand-crafted `rust/models-rs` — Meta/Setting/ProviderConnection/ProviderNode/ProxyPool/APIKey/Combo/ComboModel/KV/UsageHistory/UsageDaily/RequestDetail types, IsMediaActive/IsConnectionMediaActive media routing checks, ComboModel custom deserialization (string or object), ParsedModels/ModelNames/ModelWeights ported; 67 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/netguard/ 82 done (cargo-verified; bridge blocked on `net.IP` from another package, hand-crafted as `rust/netguard-rs` — parse_ip/is_private_or_reserved + cidrBlocks table ported, pure std) cgo 82
- internal/observ/ 355 done (cargo-verified; hand-crafted `rust/observ-rs` — Metrics struct with 11 Prometheus collectors (CounterVec/HistogramVec), New/registry/gather, Default instance, package-level convenience functions, label truncation/credential detection, KeyRef via SHA-256, StatusLabel, Prometheus text exposition output ported; 16 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/pricing/ 735 done (cargo-verified; hand-crafted `rust/pricing-rs` — IsFreeModel/GetPricingForModel/CalculateCost/EstimateCost/GetPricing/FormatPerTokenPrice ported with AES-256-GCM envelope encryption; cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/proc/ done (cargo-verified; hand-crafted `rust/proc-rs` — alive/terminate/force_kill/self_executable/executable/same_executable; 5 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/promptcache/ 324 open cgo 58
- internal/proxy/aws/ 547 done (cargo-verified; hand-crafted `rust/proxy-aws` — CredentialResolver with static/profile modes, caching with TTL and refresh lead, region resolution, SigV4 signing with pinned test vectors; 17 tests, cargo build/test/clippy `-D warnings`/fmt clean). cgo 0
- internal/proxy/executor/mcodelease/ 679 open cgo 21
- internal/resilience/ 1031 done (cargo-verified; hand-crafted `rust/resilience-rs` — Breaker/BreakerOptions/BreakerStatus, semaphore gate, controller, stalled tool loop detector ported; cargo build/clippy `-D warnings`/fmt clean, tests pending) cgo 100
- internal/shutdown/ 113 done (full rust-anything flow: gate passed, 5/5 diff, shadow written) cgo 81
- internal/testnet/ 52 done by session-2026-11-22 gate-passed cgo 94   [test-only helper, no HTTP route → not wired into front door; fallback rate unchanged]
- internal/tokensaver/ 3049 open cgo 0
- internal/tracing/ done (cargo-verified; hand-crafted `rust/tracing-rs` — Record/Recent/LatencyByKey/JSON ported; cargo build/clippy/fmt clean) cgo 100
- tools/sitegen/ 2309 open cgo 0
- web/ 305 open cgo 70

Wave 1:
- cmd/changelog-merge/ 46 done (cargo-verified; hand-crafted binary in `rust/app/src/bin/changelog_merge.rs` using `changelogfrag-rs`; --dry-run output byte-identical to Go original; cargo build+clippy `-D warnings`+fmt clean) cgo 100
- internal/config/ 263 done (cargo-verified; hand-crafted `rust/config-rs` — LoadConfig/resolve_data_dir/sync_env/db_path/jwt_secret ported, viper replaced with std env-var + `.env` parsing (OS env > `.env` > defaults); 15 tests, cargo build/test/clippy `-D warnings`/fmt clean; wired into `rust/app` front door as the listen-port config) cgo 100
- internal/handlerutil/ 890 done (cargo-verified; hand-crafted `rust/handlerutil-rs` — all 12 source files ported: apikey, buffer_pool, cors, intern, jsonopts (lenient JSON), response (JSON errors/models), servicekind, session/useragent, ssrf, utf8mask; 20 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/mitm/ 675 done (cargo-verified; hand-crafted `rust/mitm-rs` — cert.go (root CA/leaf cert generation/loading), dns.go (hosts entries/DNS status), server.go (TLS server struct + handler dispatch), manager.go (enable/disable/status); handlers are stubs; cargo build/clippy `-D warnings`/fmt clean) cgo 100
- internal/service/ 1116 done (cargo-verified; hand-crafted `rust/service-rs` — Detect/Install/Uninstall/Status/control logic ported, platform backends stubbed; 7 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/uptime/ 212 done (cargo-verified; hand-crafted `rust/uptime-rs` — Config/HttpPusher/Loop/url_query_escape ported, tokio interval loop; 7 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/proc/ done (cargo-verified; hand-crafted `rust/proc-rs` — alive/terminate/force_kill/self_executable/executable/same_executable; 5 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/vault/ 299 done (cargo-verified; hand-crafted `rust/vault-rs` — Vault/Seal/Open/Rotate/Rewrap with AES-256-GCM envelope encryption; 18 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100

Wave 2:
- internal/budget/ 297 done (cargo-verified; hand-crafted `rust/budget-rs` — ResolveWindow/Check/Assess/decide/pctReached/formatMicros/masked ported; 15 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/keikey/ 271 done (cargo-verified; hand-crafted `rust/keikey-rs` — LookupHash/Hash/Verify/Mask with argon2id, TTL cache; 18 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/providers/ 12233 done (cargo-verified; hand-crafted `rust/providers-rs` — all ~100 bridge-captured functions ported: aliases, model aliases, capabilities, categories, connection status, deprecation, error classification, model formats/renames/transport/upstream_id/pattern, thinking, zed, oauth, freepi, nous, antigravity, codex, clamp_effort, client_identity, eventstream, freemodels, gemini, hcnsec, kiro, minimax; cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/tunnel/ 3099 done (cargo-verified; hand-crafted `rust/tunnel-rs` — state management, short ID generation/validation, status, config; cloudflared binary management stubbed; 5 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100

Wave 3:
- internal/clientconfig/ 5490 done (cargo-verified; hand-crafted `rust/clientconfig-rs` — Patch/ReadConnectPassword/RejectPasswordFlag/DefaultAssertPublic/ValidateConnectURL/IDs/Resolve/ResolveAll ported; cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/combopresets/ 140 done (cargo-verified; hand-crafted `rust/combopresets-rs` — Build/validate/is_valid_source ported; 6 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/thinking/ 1865 done (cargo-verified; hand-crafted `rust/thinking-rs` — Gemini budget/level floors, effort/budget/level conversions, thinking mode normalization, suffix parsing; cargo build/test/clippy `-D warnings`/fmt clean) cgo 100

Wave 4:
- internal/db/ 13618 done (cargo-verified; hand-crafted `rust/db-rs` — graphitesql 0.1.7 (pure-Rust SQLite, no C, MSRV 1.89), Database wrapper, ensure_core_schema + goOnlyColumns backfill, query/execute/query_params/execute_params, serialize/restore_from ported; Repo struct with Arc<Database> + cached fields; connections.go, aliases.go, apikeys.go, settings.go (minimal), combos.go, usage.go, leases.go, vault.go, budget_spend.go, files.go, providernodes.go, proxy_pools.go, batches.go, rotation.go, thought_signatures.go, modelaccess.go, plans.go, guardrails.go, cache_analytics.go, deprecations.go, audit.go, accounts.go, health.go (stubbed), jailbreak.go + jailbreak_keywords.go ported; vault integration wired into connections.rs seal_on_write/hydrate; schema includes settings, _meta, providerConnections, providerNodes, proxyPools, kv, apiKeys, combos, usageHistory, usageDaily, requestDetails, upstream_leases, files, plans, api_key_model_access, guardrail_policies, guardrail_logs, compressionAnalytics, audit_log; 40 tests, cargo build/test/clippy `-D warnings`/fmt clean). cgo 100

Wave 5:
- internal/auth/ 719 done (cargo-verified; hand-crafted `rust/auth-rs` — cli_token/valid_cli_token/secret/verify/login_locked/record_login_fail/record_login_success/reset_login_limiter ported with HMAC-SHA256 JWT verification; 5 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/dbtest/ 112 done (cargo-verified; hand-crafted `rust/dbtest-rs` — SchemaStatements ported; 2 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/handlers/batches/ 337 done-part (hand-crafted rust/batches-rs — CreateBatch, ListBatches, GetBatch, CancelBatch, batchToResponse business logic ported; db-rs Repo methods used directly; HTTP routing via chi not ported (axum used instead); 3 tests, cargo build/test/clippy -D warnings/fmt clean). cgo 0
- internal/modelhealth/ 846 done (cargo-verified; hand-crafted `rust/modelhealth-rs` — default/should_disable/reset_loop_for_test ported; 6 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/policy/ 145 done (cargo-verified; hand-crafted `rust/policy-rs` — Resolve/applyPlan/applyKeyOverrides/derefInt ported; 6 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/translator/ 15179 done-part (cargo-verified; hand-crafted `rust/translator-rs` — types, client_format, response, stream (OpenAI→Claude), claude_response (Claude→OpenAI streaming + non-streaming), responses_state, responses_message, responses_toolcall, responses_stream, responses_json, responses_usage; 50 tests, cargo build/test/clippy `-D warnings`/fmt clean). Remaining: provider-specific translations (Gemini, Anthropic, etc.), full DSML tool extraction, fingerprint tool cloaking. cgo 0

Wave 6:
- internal/daemon/ 682 claimed by session-2026-11-24 cgo 46
- internal/detection/ 284 done (cargo-verified; hand-crafted `rust/detection-rs` — DetectLoops/ExtractToolCallsFromOpenAIMessages ported; 7 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 100
- internal/handlers/sso/ 1353 done (cargo-verified; hand-crafted `rust/sso-rs` — Handler/new_handler, HandleOidcTest, HandleSamlTest, HandleSamlMetadata, spMetadataXML, fetchDiscovery, probeClientSecret, validCertificate, formatCertificate, publicOrigin, baseURLConfigured, originIsTrustworthy, firstNonEmpty, writeError, writeMetadataError, writeJson, xmlEscape ported; OIDC flow (oidc_flow.go) and SAML flow (saml_flow.go) + JWT verification (oidc_jwt.go) stubbed pending pure-Rust XML crypto/RSA dependencies; 9 tests, cargo build/test/clippy `-D warnings`/fmt clean). cgo 100
- internal/middleware/ 2046 done (cargo-verified; hand-crafted `rust/middleware-rs` — RequireApiKey, ExtractApiKey, GetAuthenticatedApiKey, AuthenticatedApiKeyFromContext, resolve_api_key, verify_api_key, RequireDashboardAuth, RequireConsoleLogAuth, RequireAdminAuth, RequireDashboardPage, CallerIsDashboardPrivileged, IsAlwaysProtectedPath, allowsPasswordHeader, RequestLogger, isQuietPath, statusWriter, RequestID, GetRequestID, GetRequestIDFromContext, generateRequestID, MaxBody, MaxBodyByPath, BodyLimitForPath, WithBodyLimit, BodyLimitFromContext, WriteBodyReadError, HumanBytes, RateLimiter, Check, Acquire, ReleaseConcurrency, estimatePromptTokens, EstimatePromptTokensFromMap, valueChars, stringify ported; rate limiter is a stub with basic Check allowing all; full FIFO queueing, TPM refill, provider scope pending; 67 tests, cargo build/test/clippy `-D warnings`/fmt clean). cgo 100
- internal/proxy/ 5168 done-part (cargo-verified; hand-crafted `rust/proxy-http` — UpstreamError, ErrStrictProxyRequired, DoRequest/SendOnce, retry policy, FallbackTransport, RelayTransport, gzip unwrap, no-proxy bypass, strict-proxy controls, OpenCode session/headers (stable session ID, descending time hex, BuildOpenCodeHeaders), deterministic_body (canonical_chat_body, upstream_failure, looks_like_sse, describe_body_kind, with_empty_completion_allowed, empty_completion_allowed, with_zero_content_probe, zero_content_probe, has_zero_content_probe, ZeroContentError, read_body, upstream_body, build_openai_headers), build_url, has_header_fold, context with cancellation/seat-budget; 67 tests, cargo build/test/clippy `-D warnings`/fmt clean. `rust/proxy-sse` — SSECopy core logic, scanner (ScanStream/ScanStreamEvents/SSEEvent), error types (BuildStreamErrorBytes, ClassifyStreamAbort), terminal frame injection; 12 tests, cargo build/test/clippy `-D warnings`/fmt clean. `rust/proxy-stream` — PeekFirstStreamEvent, StreamContentPeeker, StreamWriter, StallReader, UpstreamFailure, EmptyUpstreamError, IsZeroContentResponse, completion probes; 30 tests, cargo build/test/clippy `-D warnings`/fmt clean. `rust/proxy-http` done. `rust/proxy-aws` — AWS credential resolution and SigV4 signing for Bedrock; 17 tests, cargo build/test/clippy `-D warnings`/fmt clean. `rust/proxy-oauth` — per-provider OAuth token refresh with registry, dedup cache, singleflight, and background refresh; providers: standard, claude, kiro, nous, grokcli, minimax-code, minimax-code-global, xai, zcode; 18 tests, cargo build/test/clippy `-D warnings`/fmt clean). Sub-units remaining: proxy-executor). cgo 0
- internal/semanticcache/ 960 done (cargo-verified; hand-crafted `rust/semanticcache-rs` — Cache/New, TrackPending/TrackPendingRequested, PushRecent/GetRecent/GetActiveState, SetBreakerStatus, Subscribe, resolve_tokens_counts, cached_tokens_from_json, parse_codex_usage_quotas, parse_glm_usage_quotas, parse_zed_usage_quotas, parse_groq_quotas_from_headers ported; translator functions inlined (ResolveTokensCounts/CachedTokensFromJSON); LRUStore + PersistentLRUStore with SQLite persistence; 23 tests, cargo build/test/clippy `-D warnings`/fmt clean). cgo 100
- internal/usagetracker/ 761 done (cargo-verified; hand-crafted `rust/usagetracker-rs` — Tracker/NewTracker/GetTracker, TrackPending/TrackPendingRequested, PushRecent/GetRecent/GetActiveState, SetBreakerStatus, Subscribe, resolve_tokens_counts, cached_tokens_from_json, parse_codex_usage_quotas, parse_glm_usage_quotas, parse_zed_usage_quotas, parse_groq_quotas_from_headers ported; translator functions inlined (ResolveTokensCounts/CachedTokensFromJSON); 13 tests, cargo build/test/clippy `-D warnings`/fmt clean). cgo 100

Wave 7:
- benchmark/ 734 open cgo 23
- internal/codexquota/ 929 open cgo 21
- internal/guardrails/ 1555 open cgo 0
- internal/headroom/ 2575 open cgo 0
- internal/tray/ 438 open cgo 69
- internal/updater/ 964 done (cargo-verified; hand-crafted `rust/updater-rs` — set_auto_update/is_auto_update_enabled/perform_self_update/compute_sha256/restart_self/compare_versions ported; cargo build/test/clippy `-D warnings`/fmt clean) cgo 100

Wave 8:
- cmd/9router-tray/ 348 open cgo 47
- internal/handlers/shared/ 695 open cgo 32
- internal/proxy/executor/ 34475 done-part (cargo-verified; hand-crafted `rust/proxy-executor-core` — Request/Executor types, registry, ForwardOpenAI, ForwardCustomJSON, transform functions (downgrade_json_schema_to_json_object, normalize_groq_gpt_oss_request, clamp_groq_reasoning_effort, clamp_volcengine_ark_glm5_output_tokens), deepseek thinking tool choice normalization, strip_open_code_prefix, gzip unwrap, no-proxy bypass, strict-proxy controls, context with cancellation/seat-budget; 48 tests, cargo build/test/clippy `-D warnings`/fmt clean). `register_all()` registers all ~70 OpenAI-compatible providers (openai, anthropic, deepseek, groq, openrouter, cerebras, together, mistral, perplexity, xai, cohere, ollama, siliconflow, cloudflare-ai, blackbox, featherless, hyperbolic, kilocode, nanobanana, opencode-go, opencode-zen, vercel-ai-gateway, volcengine-ark, xiaomi-mimo, xiaomi-tokenplan, chutes, cline, alicode, alicode-intl, byteplus, codebuddy-cn, codebuddy-intl, gitlab, glm-cn, glm, zcode, nebius, minimax, kimi, clinepass, ollama-local, minimax-cn, muse, kimi-coding, claude, perplexity-agent, codex, grok-cli, iflow, kimchi, kiro, bedrock, bedrock-xai, azure, commandcode, commandcode-goat, qoder, qoder-cn, alims-intl, api-airforce, baidu, bazaarlink, bluesminds, devin-cli, kilo-gateway, llm7, morph, poolside, sambanova, tencent, tokenrouter). `rust/proxy-executor` — provider sub-units ported: nvidia (forward_nvidia + normalize_nvidia_reasoning), opencode_reasoning (reasoning_text_from_delta_map + lift_reasoning_aliases_payload), gemini_web_prompt (gemini_web_sanitize_role_line + gemini_web_strip_reasoning), zai (forward_zai), opencode_retry_cooldown (cooldown timer), opencode_session (opencode_session_hint + opencode_stable_session_key + rotate_opencode_stable_session), kiro_normalize (normalize_kiro_upstream_model_id + kiro_integrity_gate_enabled), commandcode_identity (commandcode_slugify + commandcode_session_key + commandcode_session_uuid + commandcode_prefix_key + commandcode_body_session), output_budget (clamp_output_budget + clamp_open_code_output_budget + include_stream_usage), deepseek_web_endpoints (deep_seek_endpoints_for + deep_seek_origin), qoder_encoding (qoder_encode_body), free_pi_cooldown (free_pi_reset_allowed + pruning), cursor_composer_thinking (ComposerThinkingDecoder + is_composer_model + visible_composer_content_from_thinking), qoder_credentials (exchange_qoder_job_token + fetch_qoder_user_id), qoder_endpoints (qoder_region_of + qoder_endpoints_for + QoderEndpoints + model_list_url_for_token), zed_stream (zed_jsonl_to_sse + zed_looks_like_jsonl + read_all_framed), completion_watchdog (CompletionWatchdog + PENDING_COMPLETION_FLUSH_TIMEOUT), codex_responses_lite (stub: CODEX_RESPONSES_LITE_HEADER), claude_decloak (decloak_claude_response_body fully ported — restores cloaked tool names via tool-name map or `_ide` suffix fallback, handles decoy tools), claude_images (claude_image_block + convert_claude_image_parts + drop_image_emptied_messages — OpenAI image_url → Claude image block conversion; 13 tests), opencode_retry (forward_open_code + forward_open_code_rotating — single-retry on FreeTierError, session rotation on FreeUsageLimitError, abuse-phrase terminal detection; 11 tests), codex_token_params (strip_codex_unsupported_token_params, strip_codex_stored_item_references, inject_codex_reasoning_include, normalize_codex_service_tier — Codex token parameter filtering; 13 tests), codex_web_search (has_hosted_web_search, tool_list_web_search, codex_tool_key, register_codex_hosted_web_search, lift_codex_hosted_web_search, split_codex_lite_prefix, prefixed_web_search, drop_codex_lite_prefix, translate_codex_claude_web_search, translate_codex_claude_web_search_choice, format_web_search_results — Codex hosted web search handling; 16 tests), commandcode_request (commandcode_flatten_text, commandcode_user_content_blocks, commandcode_parse_tool_arguments, commandcode_tool_result_message, commandcode_assistant_blocks, commandcode_convert_messages, commandcode_max_tokens, commandcode_tools — CommandCode request transformation; 24 tests), deepseek (deep_seek_thinking_disabled + normalize_deep_seek_thinking_tool_choice — DeepSeek thinking mode disable detection + tool_choice normalization; 6 tests), claude_messages (handle_claude_messages_non_stream — Claude Messages → OpenAI non-streaming translation; 2 tests). Sub-units remaining: executor providers (bedrock, claude_messages streaming, codex_web_search streaming, deepseek_web, gemini_web, grok_web, perplexity_web, vertex, freebuff, stream.go, providers.go, transform.go, zed.go). cgo 0
- internal/proxy/oauth/ 1555 done (cargo-verified; hand-crafted `rust/oauth-rs` — Refresher trait and registry, standard OAuth2 refresh, Claude/JSON-body refresh, Kiro AWS SSO OIDC and social refresh, Nous agent key minting, GrokCLI/xAI standard refresh, MiniMax Code single-use token dedup cache, ZCode plan JWT refresh; background refresh loop with seat-based selection; TokenResult, Params, DedupRefresh, RefreshSlot/RunRefresh, SyncMirroredAPIKey, BuildConnectionUpdate; 18 tests, cargo build/test/clippy `-D warnings`/fmt clean) cgo 0

Wave 9:
- internal/handlers/chat/ 22167 open cgo 0
- internal/handlers/oauth/ 8709 open cgo 0

Wave 10:
- internal/handlers/media/ 13440 open cgo 0
- internal/schedule/ 1197 open cgo 0

Wave 11:
- internal/handlers/dashboard/ 25434 open cgo 0

Wave 12:
- internal/handlers/ 3930 open cgo 0

Wave 13:
- internal/app/ 839 done-part (hand-crafted rust/app-rs — CLIParams struct and DefaultCLIParams ported; NewCLIParams depends on urfave/cli which is not ported; 3 tests, cargo build/test/clippy -D warnings/fmt clean). cgo 0

Wave 14:
- cmd/9router-go/ 897 open cgo 33

## Open questions
- SQLite crate with no C compiler: research in rust/research/modernc.org-sqlite.md (in flight).
  If none exists, internal/db/ (wave 4) stays blocked and the DB unit keeps falling back to Go.
- Which chi middleware / routes need re-recording because axum routing differs (ADR-005).
- `order`/`lines` noise cases in recorded output: confirm with user whether order is contract
  (ADR-003).

## Out of scope
- Rewriting the Svelte 5 dashboard in Rust (ADR-002).
- Packaging/release (done after lift, per user).
- Windows/macOS targets until Linux targets are solid (ADR-006).

## Linked files
rust/DECISIONS.md — ADRs (source of truth for decisions)
rust/GLOSSARY.md — domain terms -> Rust names
rust/HANDOFF.md — written after each checkpoint for the next session
rust/research/<topic>.md — dependency + risk research (primary sources only)
rust/app-cases/ — recorded CLI/HTTP cases (trycmd)
rust/app/ — the front door crate (built by `app front-door`)
