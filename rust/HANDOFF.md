# HANDOFF.md — checkpoint: proxy-executor sub-units ported

Status: proxy-executor sub-units ported (nvidia, opencode_reasoning, gemini_web_prompt, zai, opencode_retry_cooldown, deepseek_web_endpoints, codex_responses_lite stub, claude_decloak fully ported, claude_images ported, opencode_retry ported, deepseek ported, codex_token_params ported, codex_web_search ported, commandcode_request ported, claude_messages non-streaming ported); proxy-executor-core deepseek thinking tool choice normalization + claude_thinking sanitize implemented; forward_openai now sends HTTP requests via reqwest (no longer a stub) + register_all() registers all ~70 OpenAI-compatible providers; translator-rs responses bridge + Claude→OpenAI translation fully ported. proxy-http SSE module (WriteSSEHeaders, HeartbeatWriter) added.
Fallback rate unchanged (library-only units, not wired to HTTP routes).

## Where the port stands
- rust/DECISIONS.md — 8 ADRs (user-accepted); ADR-006 MSRV 1.89, graphitesql selected as SQLite crate
- rust/GLOSSARY.md — domain terms -> Rust names
- rust/MAP.md — updated: proxy-executor sub-units claimed/done; MSRV 1.89
- rust/app/ — axum front door; depends on config-rs and changelogfrag-rs only
- rust/app-caches/http/ — 24 recorded cases; original passes 24/24 (100%)

## Units ported (total: 44 + proxy-executor sub-units)
| Unit | How ported | Verification |
|------|-----------|--------------|
| internal/jsonfence/ | hand-crafted rust/jsonfence-rs | 5 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/errclass/ | hand-crafted rust/errclass-rs | 9 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/connlimit/ | hand-crafted rust/connlimit-rs | 8 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/resilience/ | hand-crafted rust/resilience-rs | cargo build/clippy -D warnings/fmt clean; 0 tests (pending) |
| internal/models/ | hand-crafted rust/models-rs | 19 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/audit/ | hand-crafted rust/audit-rs | 11 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/combos/smart/ | hand-crafted rust/smart-rs | 8 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/observ/ | hand-crafted rust/observ-rs | 16 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/mitm/handlers/ | hand-crafted rust/mitmhandlers-rs | 13 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/db/ | hand-crafted rust/db-rs (core + repos + connections + aliases + apikeys + settings + combos + usage + leases + vault + budget_spend + files + providernodes + proxy_pools + batches + rotation + thought_signatures + modelaccess + plans + guardrails + cache_analytics + deprecations + audit + accounts + health + jailbreak + jailbreak_keywords) | 40 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/handlers/sso/ | hand-crafted rust/sso-rs (Handler, HandleOidcTest, HandleSamlTest, HandleSamlMetadata, spMetadataXML, fetchDiscovery, probeClientSecret, validCertificate, formatCertificate, publicOrigin, baseURLConfigured, originIsTrustworthy, firstNonEmpty, writeError, writeMetadataError, writeJson, xmlEscape) | 9 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/middleware/ | hand-crafted rust/middleware-rs (RequireApiKey, ExtractApiKey, GetAuthenticatedApiKey, AuthenticatedApiKeyFromContext, RequireDashboardAuth, RequireConsoleLogAuth, RequireAdminAuth, RequireDashboardPage, CallerIsDashboardPrivileged, IsAlwaysProtectedPath, allowsPasswordHeader, RequestLogger, isQuietPath, RequestID, GetRequestID, GetRequestIDFromContext, generateRequestID, MaxBody, MaxBodyByPath, BodyLimitForPath, WithBodyLimit, BodyLimitFromContext, WriteBodyReadError, HumanBytes, estimatePromptTokens, EstimatePromptTokensFromMap, valueChars, RateLimiter, Check) | 19 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/usagetracker/ | hand-crafted rust/usagetracker-rs (Tracker, TrackPending/TrackPendingRequested, PushRecent/GetRecent/GetActiveState, SetBreakerStatus, Subscribe, resolve_tokens_counts, cached_tokens_from_json, parse_codex_usage_quotas, parse_glm_usage_quotas, parse_zed_usage_quotas, parse_groq_quotas_from_headers) | 13 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/semanticcache/ | hand-crafted rust/semanticcache-rs (Cache/New, TrackPending/TrackPendingRequested, PushRecent/GetRecent/GetActiveState, SetBreakerStatus, Subscribe, LRUStore/NewLRUStore, PersistentLRUStore/NewPersistentStore, build_cache_key, extract_prompt_text, estimate_tokens, parse_codex_usage_quotas, parse_glm_usage_quotas, parse_zed_usage_quotas, parse_groq_quotas_from_headers, clamp_percentage) | 23 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/http | hand-crafted rust/proxy-http | 67 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/sse | hand-crafted rust/proxy-sse | 12 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/stream | hand-crafted rust/proxy-stream | 30 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/aws | hand-crafted rust/proxy-aws | 17 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/oauth | hand-crafted rust/proxy-oauth | 11 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor-core | hand-crafted rust/proxy-executor-core | 48 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/nvidia | hand-crafted rust/proxy-executor/src/nvidia.rs | 3 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/opencode_reasoning | hand-crafted rust/proxy-executor/src/opencode_reasoning.rs | 6 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/opencode_retry | hand-crafted rust/proxy-executor/src/opencode_retry.rs — forward_open_code + forward_open_code_rotating — single-retry on FreeTierError, session rotation on FreeUsageLimitError, abuse-phrase terminal detection | 11 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/gemini_web_prompt | hand-crafted rust/proxy-executor/src/gemini_web_prompt.rs | 4 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/qoder_endpoints | hand-crafted rust/proxy-executor/src/qoder_endpoints.rs | 6 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/qoder_credentials | hand-crafted rust/proxy-executor/src/qoder_credentials.rs | 7 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/zed_stream | hand-crafted rust/proxy-executor/src/zed_stream.rs | 4 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/completion_watchdog | hand-crafted rust/proxy-executor/src/completion_watchdog.rs | 2 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/cursor_composer_thinking | hand-crafted rust/proxy-executor/src/cursor_composer_thinking.rs | 6 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/free_pi_cooldown | hand-crafted rust/proxy-executor/src/free_pi_cooldown.rs | 5 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/qoder_encoding | hand-crafted rust/proxy-executor/src/qoder_encoding.rs | 4 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/zai | hand-crafted rust/proxy-executor/src/zai.rs | 1 test, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/opencode_retry_cooldown | hand-crafted rust/proxy-executor/src/opencode_retry_cooldown.rs | 5 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/opencode_session | hand-crafted rust/proxy-executor/src/opencode_session.rs | 6 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/kiro_normalize | hand-crafted rust/proxy-executor/src/kiro_normalize.rs | 15 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/commandcode_identity | hand-crafted rust/proxy-executor/src/commandcode_identity.rs | 16 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/output_budget | hand-crafted rust/proxy-executor/src/output_budget.rs | 10 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/deepseek_web_endpoints | hand-crafted rust/proxy-executor/src/deepseek_web_endpoints.rs | 5 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor-core/opencode_zen | hand-crafted rust/proxy-executor-core/src/opencode_zen.rs | 7 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/codex_responses_lite | stub (CODEX_RESPONSES_LITE_HEADER) | 2 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/codex_token_params | strip_codex_unsupported_token_params, strip_codex_stored_item_references, inject_codex_reasoning_include, normalize_codex_service_tier — Codex token parameter filtering | 13 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/codex_web_search | has_hosted_web_search, tool_list_web_search, codex_tool_key, register_codex_hosted_web_search, lift_codex_hosted_web_search, split_codex_lite_prefix, prefixed_web_search, drop_codex_lite_prefix, translate_codex_claude_web_search, translate_codex_claude_web_search_choice, format_web_search_results — Codex hosted web search handling | 16 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/commandcode_request | commandcode_flatten_text, commandcode_user_content_blocks, commandcode_parse_tool_arguments, commandcode_tool_result_message, commandcode_assistant_blocks, commandcode_convert_messages, commandcode_max_tokens, commandcode_tools — CommandCode request transformation | 24 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/deepseek | deep_seek_thinking_disabled + normalize_deep_seek_thinking_tool_choice — DeepSeek thinking mode disable detection + tool_choice normalization | 6 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/claude_messages | handle_claude_messages_non_stream — Claude Messages → OpenAI non-streaming translation | 2 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/claude_decloak | decloak_claude_response_body fully ported — restores cloaked tool names via tool-name map or `_ide` suffix fallback, handles decoy tools | 6 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/proxy/executor/claude_images | claude_image_block + convert_claude_image_parts + drop_image_emptied_messages — OpenAI image_url → Claude image block conversion | 13 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/translator | hand-crafted rust/translator-rs — types, client_format, response, stream (OpenAI→Claude), claude_response (Claude→OpenAI), responses_state, responses_message, responses_toolcall, responses_stream, responses_json, responses_usage | 50 tests, cargo build/test/clippy -D warnings/fmt clean |
| internal/app/ | hand-crafted rust/app-rs | 3 tests, cargo build/test/clippy -D warnings/fmt clean |

## db-rs modules ported
| Module | Go source | Status |
|--------|-----------|--------|
| port.rs | schema.go + core layer | Database, Error, Result, QueryResult, TableDef, schema(), ensure_core_schema(), go_only_columns() |
| repos.rs | repos.go | Repo struct, now_utc(), secs_to_rfc3339(), set_vault(), vault(), sealing_enabled(), invalidate_active_pool_ids() |
| connections.rs | connections.go | Connection CRUD, routing resolution, media; seal_on_write/hydrate wired to vault.rs |
| aliases.rs | aliases.go | modelAliases, customModels KV store; split_custom_model_key |
| accounts.rs | accounts.go | Account management (model locking, health, cooldowns): validate_provider_connection, resolve_provider, connection_model_locked_data, is_connection_model_locked, unlock_connection_model, reset_connection_health_state, get_connection_backoff_level, connection_cooldown_until, connection_requires_reauth, connection_blocked_until, connection_account_lock_until |
| apikeys.rs | apikeys.go | validate/get/find/hash/rotate/set display |
| settings.rs | settings.go (minimal) | SettingsData, ComboStrategy, GetSettings, default_settings, resolve_combo_strategy |
| combos.rs | combos.go | GetComboByName, GetComboById, GetCombos, GetComboModels |
| usage.rs | usage.go | InsertUsageHistory, UpsertUsageDaily, InsertRequestDetail, GetUsageDaily, GetUsageHistorySince/Between/Recent, GetUsageDailyRecent/Range, GetUsageHistoryWatermark/ChartSince, GetUsageGroupByProvider/Model/ClientKeySince, GetUsageTopModelSince, GetUsageCacheHitTotalsSince, GetRequestDetailPerf, GetModelLatency, GetModelTPSSince, GetRequestDetailByID, GetRequestDetailsErrorCountSince, UsageGroupRow::fold/top_by_tokens |
| leases.rs | leases.go | EnsureUpstreamLeases, ReadLease, AcquireLease, RefreshLease, ReleaseLease, lease_key, LEASE_SCOPE_FREEBUFF_SESSION, LEASE_SCOPE_FREE_PI_SESSION |
| vault.rs | vault.go | SLOT_SECRET/TOKEN/REFRESH constants, PROVIDER_SPECIFIC_SECRET_FIELDS, SLOT_FIELDS, SLOT_COLUMNS, SEALED_SLOTS, SEALED_COLUMNS; GetConnectionSealed, SetConnectionSealed, ListConnectionsNeedingSeal, VaultCounts, SealConnectionData, OpenConnectionData, Hydrate, SealedPairFor, SealOnWrite |
| budget_spend.rs | budget_spend.go | SpendForKeySince, BUDGET_SPEND_QUERY |
| files.rs | files.go | SaveFile, GetFile, GetFileContent, ListFiles, DeleteFile, GenerateFileID, ERR_FILE_NOT_FOUND |
| providernodes.rs | providernodes.go | ProviderNodeData, GetProviderNodeByID/ByPrefix/ByPrefixMap/GetNodes/Create/Update/Delete, prune_custom_models, custom_model_value_alias |
| proxy_pools.rs | proxyPools.go | ProxyPool, ProxyPoolData, IsEdgeRelay/IsEdgeRelayURL, GetProxyPool, NextURL, InsertProxyPool, ListProxyPools, ActivePoolIDs, DeleteProxyPool, UpdateProxyPool, SetProxyPoolStatus, randomID, poolPayloadHasURL, IsProxyPoolRotation |
| batches.rs | batches.go | Batch, BatchFilter, CreateBatch, GetBatch, ListBatches, UpdateBatchStatus, CancelBatch, generate_batch_id |
| rotation.rs | rotation.go | TouchConnectionRotation, UpdateConnectionLastUsed, stamp_connection, next_rotation_stamp, NextRotationStamp |
| thought_signatures.rs | thought_signatures.go | ThoughtSignatureRow, ensure_thought_signature_tables, SaveThoughtSignature, GetThoughtSignature, LoadThoughtSignatures, TrimThoughtSignatures, PruneThoughtSignatures |
| modelaccess.rs | modelaccess.go | SENTINEL_DENY_ALL, GetAllowedModels, GetAllowedModelsForKeys, SetAllowedModels, HasAllowedModelsTable |
| plans.rs | plans.go | Plan, PLAN_PERIOD_*, is_valid_plan_period, ERR_NO_PLANS_TABLE, CreatePlan, GetPlan, ListPlans, SetApiKeyPlan, UpdatePlan, DeletePlan, CountPlanKeys, GetPlansForKeys, HasPlansTable |
| guardrails.rs | guardrails.go | DEFAULT_GUARDRAIL_TENANT, GUARDRAIL_POLICY_COLUMNS, GuardrailPolicy, GuardrailLog, ListGuardrailPolicies, ListGuardrailPoliciesForScope, GetGuardrailPolicy, CreateGuardrailPolicy, UpdateGuardrailPolicy, DeleteGuardrailPolicy, InsertGuardrailLog, ListGuardrailLogs |
| cache_analytics.rs | cache_analytics.go | PromptCacheProviderStats, PromptCacheModelStats, PromptCacheMetrics, CacheTrendPoint, GetPromptCacheMetrics, GetPromptCacheTrend, history_window_where, ranked_bucket_names, provider_stats, model_stats, estimate_cache_savings |
| deprecations.rs | deprecations.go | DeprecationStatus, ModelDeprecation, DEPRECATION_SCOPE, deprecation_key, MODEL_COOLDOWN_SEC, RecordModelDeprecation, RecordModelCooldown, GetModelDeprecation, ListModelDeprecations, ClearModelDeprecation, RetainLiveModels, KV store helpers (set_kv, get_kv, get_kv_scope, delete_kv) |
| health.rs | health.go | IsProviderHealthy, ResetProviderHealth (stubs - need accounts.go) |
| jailbreak.rs | jailbreak.go | JailbreakDoc, JailbreakModelConfig, get/save/delete preset, get/save model config, get/save model toggle, list models/configs, record/read usage, reorder presets, delete model, resolve/explain doc |
| jailbreak_keywords.rs | jailbreak_keywords.go | JailbreakKeyword, JailbreakKeywordRule, JailbreakRuleSet, normalize_jailbreak_keywords, jailbreak_word_match, matches, excluded |

## What's next
Wave 4 (COMPLETE): internal/db/, sso-rs, middleware-rs, usagetracker-rs, semanticcache-rs all done.
proxy-http (core transport) done — 67 tests including deterministic_body (canonical_chat_body, upstream_failure, looks_like_sse, describe_body_kind, with_empty_completion_allowed, empty_completion_allowed, with_zero_content_probe, zero_content_probe, has_zero_content_probe, ZeroContentError, read_body, upstream_body, build_openai_headers), OpenCode session/headers (stable session ID, descending time hex, BuildOpenCodeHeaders), build_url, has_header_fold. proxy-sse (SSE streaming) done — 12 tests. proxy-stream (SSE peeking, content peeking, stream writer, stall reader, empty-body detection) done — 30 tests. proxy-aws (credential resolution, SigV4 signing) done — 17 tests. proxy-oauth (OAuth token refresh: registry, standard/claude/kiro/nous/grokcli/minimax-code/xai/zcode refreshers, dedup cache, singleflight, background refresh loop) done — 11 tests. proxy-executor-core (executor framework: Request/Executor types, registry, ForwardOpenAI, ForwardCustomJSON, transform functions, ResponsesBridge, gzip unwrap, no-proxy bypass, strict-proxy controls) done — 48 tests.
proxy-executor provider sub-units done: nvidia (forward_nvidia), opencode_reasoning (reasoning_text_from_delta_map + lift_reasoning_aliases_payload), gemini_web_prompt (gemini_web_sanitize_role_line + gemini_web_strip_reasoning), zai (forward_zai), opencode_retry_cooldown (cooldown timer), opencode_session (opencode_session_hint + opencode_stable_session_key + rotate_opencode_stable_session), kiro_normalize (normalize_kiro_upstream_model_id + kiro_integrity_gate_enabled), commandcode_identity (commandcode_slugify + commandcode_session_key + commandcode_session_uuid + commandcode_prefix_key + commandcode_body_session), output_budget (clamp_output_budget + clamp_open_code_output_budget + include_stream_usage), deepseek_web_endpoints (deep_seek_endpoints_for + deep_seek_origin), qoder_encoding (qoder_encode_body), free_pi_cooldown (free_pi_reset_allowed + pruning), cursor_composer_thinking (ComposerThinkingDecoder + is_composer_model), qoder_endpoints (qoder_region_of + qoder_endpoints_for + QoderEndpoints), zed_stream (zed_jsonl_to_sse + zed_looks_like_jsonl + read_all_framed), completion_watchdog (CompletionWatchdog + PENDING_COMPLETION_FLUSH_TIMEOUT), qoder_credentials (exchange_qoder_job_token + fetch_qoder_user_id). Stubs: codex_responses_lite. claude_decloak, claude_images, and opencode_retry fully ported.

Next: continue proxy-executor provider sub-units (openai, antigravity, claude, codex, opencode, gemini_web, etc.), then daemon, batches, chat, dashboard, app.

## Open questions
- resilience-rs needs tests
- customjson uses Go 1.23 jsontext package
- deprecations.go defines provider types locally (DeprecationStatus, ModelDeprecation) - could be moved to providers-rs
- client.go is Go-specific sql.DB management, skipped
- health.go is stubbed - needs accounts.go for IsProviderAvailable/ResetProviderHealth
- translator-rs: core types, response parsing, TranslateOpenAIToClaude, streaming translation (TranslateOpenAIToClaudeStreamSession), AND responses bridge (InitResponsesState, TranslateOpenAIToResponses, FlushResponses, FormatResponsesSSE, ParseResponsesUsage, ChatResponseToResponses), AND Claude→OpenAI translation (TranslateClaudeChunkToOpenAI, TranslateClaudeResponseToOpenAI, ClaudeToOpenAIStreamState) ported — 50 tests; provider-specific translations remain. This unblocks proxy-executor provider sub-units that need Claude stream or Responses bridge translation.

## Files to read next
rust/MAP.md, rust/DECISIONS.md, rust/GLOSSARY.md, rust/proxy-executor/.

## Skill to load next
skill rust-anything — steps 1-5 per unit, then wire + replay, then lift.