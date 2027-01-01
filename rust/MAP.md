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
ADR-006 targets: Linux x86_64 + aarch64, MSRV 1.85, single static binary, no C deps
ADR-007 checkpoints: go-ahead after every wave
ADR-008 cutover: beside-original, then lift, then switch traffic

## Unit plan (wave, unit, lines, state, bridge, readiness)
All states start `open`; a session claims one unit (`claimed by <session> <date>`), ports it,
marks it `done` with gate + replay results.

Wave 0 (no unit imports a later unit; port lowest first):
- internal/analyticsrange/ 132 done (cargo-verified; bridge blocked on `time.Time` from another package, hand-crafted as `rust/analyticsrange-rs` — Window/Resolve/since/bounded/count ported, chrono dep; `Resolve` logic fully covered by tests mirroring range_test.go) cgo 93
- internal/audit/ 1289 done (hand-crafted `rust/audit-rs`; bridge blocked on Go `sync.Mutex`+`sync/atomic`+`time`+`crypto/hmac`+`net/http`, ported as `Entry`/`Event` with hash chain, `Recorder` with buffered batch writes, `Sweeper` for retention, `OTLPExporter` for HTTP/JSON+gzip export; 11 parity tests mirroring audit_test.go incl. action/route mapping, traceparent parsing, outcome/severity mapping, hash chain verify/tamper/gap detection, non-blocking record, failed batch chain integrity, nil recorder safety, retention sweep; cargo test + clippy `-D warnings` + fmt clean) cgo 0
- internal/browsercookies/ 1374 done (hand-crafted `rust/browsercookies-rs`; bridge blocked on Go `database/sql`+`modernc.org/sqlite`+`crypto/aes`+`crypto/cipher`+`golang.org/x/crypto/pbkdf2`+`runtime.GOOS`, ported as `Cookie`/`Result` types, provider discovery (`find_cookie_db`, `browser_user_data_dirs`, `detect_profile_lock`, `browser_from_db_path`), header building (`build_google_header`, `build_domain_header`, `normalize_cookie_header_input`), PBKDF2-SHA1 key derivation (`pbkdf2_key`, `pbkdf2_key_rounds`), SHA-256 domain prefix stripping (`strip_domain_prefix`), real AES-256-GCM/AES-128-CBC decryption via RustCrypto crates (`aes-gcm`, `aes`, `pbkdf2`, `sha1`, `sha2`), real SQLite reading via `rusqlite` `bundled` feature (statically linked libsqlite3, zero dynamic C deps at runtime per ADR-006-amend); 10 parity tests mirroring decrypt_test.go/header_test.go incl. GCM decryption, wrong-key rejection, PBKDF2 derivation, domain prefix stripping, cookie header building/normalization, browser path detection; cargo test + clippy `-D warnings` + fmt clean) cgo 0
- internal/browserlogin/ 687 done (hand-crafted `rust/browserlogin-rs`; bridge blocked on Go `os/exec`+`net/http`+`gorilla/websocket`+`runtime.GOOS`, ported as std + tokio-tungstenite + reqwest blocking; resolve_display_env/env_names_display/find_browser/browser_names/platform_browser_paths/free_port/deepseek_user_token_from_local_storage/browser_endpoint/cdp_call/read_session/read_deepseek_session ported; 7 parity tests mirroring browserlogin_test.go/deepseek_test.go incl. display env resolution, browser naming, token normalization; cargo test + clippy `-D warnings` + fmt clean) cgo 45
- internal/changelogfrag/ 331 done (hand-crafted `rust/changelogfrag-rs`; bridge blocked on `os.ReadDir`/`time.Time` formatting, ported as std fs + chrono; `Assemble`/`Merge`/`ApplyMerge` with natural PR-number sort, `[Unreleased]` splice, tag validation; 8 tests mirroring fragments_test.go and merge_test.go incl. the repo's own `.changes/` duplicate check; cargo test + clippy `-D warnings` + fmt clean) cgo 65
- internal/combos/smart/ 744 done (hand-crafted `rust/smart-rs`; bridge blocked on Go `regexp`+`sort`+`encoding/json/v2`, ported as regex + serde_json; Rule/Config/Candidate matching, validate, decode/encode, reconcile/preview, matchGlob, autoMembers; 12 parity tests mirroring smart_test.go/smart_intel_test.go incl. pattern matching, rule validation, combo reconciliation, cache exclusion, single-flight cache; cargo test + clippy `-D warnings` + fmt clean) cgo 72
- internal/connlimit/ 342 done (hand-crafted `rust/connlimit-rs`; bridge blocked on `sync.Mutex`+`time.Time`+`context.Context`, ported as `Limiter`/`Allow`/`Acquire` with `Arc<ConnState>` under `Mutex`, `SystemTime` pacing, no threads; 9 tests mirroring connlimit_test.go incl. concurrency bound, labelled error, exponential backoff, TOS bypass, circuit breaker open/probe/reopen, close-eviction; cargo test + clippy `-D warnings` + fmt clean) cgo 55
- internal/constants/ 127 done (cargo-verified; bridge refused, no functions; hand-crafted as `rust/constants-rs` — consts + HttpTransportConfig + defaults ported; Go `Configure`/`NewTransport` on `*http.Transport` map to reqwest client-builder config in `rust/app`, not yet wired) cgo 77
- internal/customjson/ 494 done (hand-crafted `rust/customjson-rs`; bridge blocked on Go `any`+`io.Reader`+`encoding/json`, ported as serde_json + regex; Config/normalize/build_request/extract_text/is_connection/from_connection ported; 12 parity tests mirroring customjson_test.go incl. template validation, header injection rejection, response path extraction, connection validation; cargo test + clippy `-D warnings` + fmt clean) cgo 75
- internal/errclass/ 619 done (hand-crafted `rust/errclass-rs`; bridge blocked on Go `any`+`encoding/json`+`time`, ported as pure std + serde_json; LooksLikeContextWindow/LooksLikeAuthError/LooksLikeContentFilter/ClassifyDetail/StreamErrorFrame/BodyErrorCode/LooksLikeCreditsExhausted/LooksLikeCreditErrorCode/CreditErrorCodeString/CreditsExhaustedForStatus/CapRetryAfter ported; 15 parity tests mirroring errclass_test.go/classify_test.go/bodycode_test.go incl. pinned context-window/auth/content-filter cases, status mapping, stream frame decoding, credit code matching; cargo test + clippy `-D warnings` + fmt clean) cgo 85
- internal/proxy/aws/ 547 done (hand-crafted `rust/aws-rs`; bridge blocked on Go `context.Context`+`sync.Mutex`+`time.Time`+`regexp`+`net/url`+`crypto/hmac`, ported as sigv4 signing + credential resolver with async cache; 16 parity tests mirroring sigv4_test.go + credentials_test.go incl. pinned AWS test vectors, session token signing, header redaction, region validation, cache coalescing, concurrent request collapse, caller cancellation; cargo test + clippy `-D warnings` + fmt clean) cgo 60
- internal/fastjson/ 37 done (cargo-verified; bridge blocked on Go `any`+`io.Reader`, hand-crafted as `rust/fastjson-rs` serde_json lib) cgo 100
- internal/fetchgate/ 83 done (hand-crafted `rust/fetchgate-rs`; bridge blocked on Go `time.Time`/`sync.Mutex`/`context.Context`, ported as `Gate::new`/`acquire` with `Instant` pacing and `tokio_util::sync::CancellationToken`; 7 parity tests mirroring gate_test.go; cargo test + clippy `-D warnings` + fmt clean) cgo 87
- internal/integration/ 18 done (cargo-verified; bridge refused, no functions — only doc.go; hand-crafted as `rust/integration-rs`) cgo 100
- internal/integration/bootfx/ 15 done (cargo-verified; bridge refused, no functions — test-only TestMain harness; hand-crafted as `rust/bootfx-rs`, no runtime code) cgo 100
- internal/jsonfence/ 251 done (hand-crafted `rust/jsonfence-rs`; bridge blocked on `encoding/json` + `[]byte` fences, ported as serde_json + byte-level `strip`/`wants`/`apply`/`apply_contents` with `Cow<[u8]>` zero-copy returns; 4 test functions mirroring all Go cases incl. multi-backtick fences and envelope preservation; cargo test + clippy `-D warnings` + fmt clean) cgo 56
- internal/log/ 378 done (hand-crafted `rust/log-rs`; bridge blocked on `encoding/json/v2`+`regexp`+`runtime.Stat` color detection, ported as `Level`/leveled output + `redactSecrets` + in-memory console ring + rotating file sink using `regex`+`serde_json` (no C); 8 tests mirroring log_test.go/console_test.go/rotation_test.go incl. secret masking, JSON log output, ring buffer bound; cargo test + clippy `-D warnings` + fmt clean) cgo 48
- internal/mitm/handlers/ 397 done (hand-crafted `rust/mitmhandlers-rs`; bridge blocked on `http.Handler`+`json.Marshal`+`http.Client`, ported as provider-specific MITM handlers + blocking reqwest client; 5 tests mirroring mitm_handlers_test.go incl. UA rewriting, model prefixing, Kiro image handling; cargo test + clippy `-D warnings` + fmt clean) cgo 49
- internal/models/ 361 done (hand-crafted `rust/models-rs`; bridge blocked on `encoding/json/v2`+`any`, ported as serde data types + `ComboModel` custom Deserialize; 9 tests mirroring combo_test.go incl. weight clamping, fullModel/name/id fallback, disabledKinds, mediaEnabled; cargo test + clippy `-D warnings` + fmt clean) cgo 46
- internal/netguard/ 82 done (cargo-verified; bridge blocked on `net.IP` from another package, hand-crafted as `rust/netguard-rs` — parse_ip/is_private_or_reserved + cidrBlocks table ported, pure std) cgo 82
- internal/observ/ 355 done (hand-crafted `rust/observ-rs`; bridge blocked on `prometheus/client_golang`+`keyedhash`, ported as `Metrics` + Prometheus text encoder using `prometheus`+`hmac`+`sha2` crates (no C); 11 tests mirroring metrics_test.go/metrics_queue_test.go incl. label bounding, credential masking, registry isolation, KeyRef; cargo test + clippy `-D warnings` + fmt clean) cgo 56
- internal/pricing/ 735 done (hand-crafted `rust/pricing-rs`; bridge blocked on Go `sync.RWMutex`+`time.Time`+`encoding/json`, ported as serde_json + std sync; get_pricing_for_model/calculate_cost/estimate_cost/build_open_router_pricing/format_per_token_price/strip_pricing_suffix/match_pricing_pattern/lookup_user_pricing/set_user_pricing_overrides ported; 15 parity tests mirroring cost_test.go/classify_test.go/format_test.go incl. pinned pricing tables, cost breakdown, long-context tiers, cache write margins, pattern matching; cargo test + clippy `-D warnings` + fmt clean) cgo 70
- internal/proc/ 352 done (hand-crafted `rust/proc-rs`; bridge blocked on `syscall`+`os.Executable`, ported as `Alive`/`Terminate`/`ForceKill`/`SelfExecutable`/`Executable`/`Detached` using Linux `/proc` + isolated `unsafe` `libc::kill`; 7 tests mirroring proc_test.go/executable_test.go; `libc` dep is FFI bindings only, no cc; cargo test + clippy `-D warnings` + fmt clean) cgo 47
- internal/promptcache/ 324 done (hand-crafted `rust/promptcache-rs`; bridge blocked on `sync.Pool`/`jsontext`, ported as `IndexMap`-based LRU with `RwLock`, SHA-256 `hash_request` via `sha2`; 18 tests mirroring cache_test.go incl. LRU eviction, byte budget, TTL expiry, sweep, concurrency; cargo test + clippy `-D warnings` + fmt clean) cgo 58
- internal/proxy/executor/mcodelease/ 679 done (hand-crafted `rust/mcodelease-rs`; bridge blocked on Go `net.UnixConn`+`sync.Mutex`+`sync.Cond`+`time.Time`, ported as sync unix domain socket + length-prefixed JSON frames + condvar single-flight cache; 18 parity tests mirroring mcodelease_test.go incl. endpoint resolution, capability validation, frame encoding, assertOK codes, single-flight, cache margin; cargo test + clippy `-D warnings` + fmt clean) cgo 50
- internal/resilience/ 1031 done (hand-crafted `rust/resilience-rs`; bridge blocked on Go `sync.Mutex`+`sync/atomic`+`time`, ported as `Breaker`/`BreakerOptions`/`BreakerStatus` with registry, `SemaphoreOptions`/`Acquire`/`Release`/`Block` with `Condvar`-based gating, `StalledToolLoopDetector`/`InspectHistoryTurns` with `sha2` hashing + `serde_json` message parsing, `StreamRecovery` env-gated flags, and `Controller` pairing breaker+semaphore+tool_loop; 30 parity tests mirroring circuitbreaker_test.go/semaphore_test.go/stalled_tool_loop_test.go/stream_recovery_test.go incl. breaker open/degrade/half-open/backoff, semaphore acquire/release/queue/timeout/cancel/block, stalled loop detection + history inspection, stream recovery env override; cargo test + clippy `-D warnings` + fmt clean) cgo 0
- internal/shutdown/ 113 done (full rust-anything flow: gate passed, 5/5 diff, shadow written) cgo 81
- internal/testnet/ 52 done by session-2026-11-22 gate-passed cgo 94   [test-only helper, no HTTP route → not wired into front door; fallback rate unchanged]
- internal/tokensaver/ 3049 done (hand-crafted `rust/tokensaver-rs`; all Pass 1 + Pass 2 implementation files ported: `compact.go`, `compress.go`, `config.go`, `dedup.go`, `caveman.go`, `injection.go`, `prompts.go`, `prompts_custom.go`, `prompts_presets.go`, `rea_allow.go`, `read_numbered.go`, `rtk.go`, `rtk_category_stats.go`, `safecleanup.go`, `base64_blob.go`, `build_cpp.go`, `build_go.go`, `build_ninja.go`, `devserver_requests.go`, `git_diff_lockfile.go`, `hexdump.go`, `npm_ls.go`, `test_coverage.go`, full `filters.go` registry/dispatch with serde camelCase field renames + default handling, `build.rs` embedding all 69 `filters/*.json` via `crate::lazy_re!`; 28 source files total). Zero C deps. 47 parity tests mirroring protected_tools_test.go/dedup_test.go/compact_test.go/injection_test.go/caveman_test.go/prompts tests + Pass 2 suites (base64_blob, build_cpp, build_go, build_ninja, devserver_requests, git_diff_lockfile, hexdump, npm_ls, test_coverage, rea_allow, preserve_numbers, command_scoped_filter, determinism, compact_final_tool_result, compact_multibyte_panic, prompts_presets, all-69-filter-catalog); cargo test + clippy `--all-targets -D warnings` + fmt clean) cgo 0
- internal/tracing/ 123 done (hand-crafted `rust/tracing-rs`; bridge blocked on package-level `sync.RWMutex` state + `encoding/json/v2`, ported as `LazyLock<RwLock>` + serde_json; `record`/`recent`/ring trim, `latency_by_key` p50/p95/p99 with integer ceil-div matching Go's `math.Ceil`, `json` payload; 6 parity tests mirroring tracing_test.go plus `recent` trimming; cargo test + clippy `-D warnings` + fmt clean) cgo 78
- tools/sitegen/ 2309 done (hand-crafted `rust/sitegen-rs`; bridge blocked on Go `goldmark`+`html/template`+`net/http`+`os`+`path/filepath`+`regexp`+`strings`, ported as `pulldown-cmark`+`askama`+`reqwest`+`std::fs`+`regex`; static site generator with Markdown rendering, link rewriting, image copying, wiki page generation with frontmatter parsing, group-by-section sidebar, search index JSON generation, hash chain for link verification, and OTLP-style config; 21 parity tests mirroring main_test.go/wiki_test.go (blob URL, isAsset, hasScheme, renderMarkdown link rewrite + image copy, splitFrontmatter, renderWikiPage links/missing-image/intra-wiki-html, headings/anchors, generateWiki sidebar+search-index, groupBySection, wrapTables idempotent+unclosed, imageSize real headers, generateWiki empty-dir error, searchableText, fenced-code headings, releaseNewer, anchorID); also fixed two porting divergences vs Go wiki.go: `.md` wiki links now get `.html` appended and the `.html` wiki-link check runs on the fragment-stripped destination; cargo test + clippy `-D warnings` + fmt clean) cgo 0
- web/ 305 keep per ADR-002 (Svelte UI, not ported; served as embedded assets) cgo 70

Wave 1:
- cmd/changelog-merge/ 46 open cgo 100
- internal/config/ 263 open cgo 64
- internal/handlerutil/ 890 open cgo 3
- internal/mitm/ 675 open cgo 25
- internal/service/ 1116 open cgo 53
- internal/uptime/ 212 open cgo 54
- internal/vault/ 299 open cgo 62

Wave 2:
- internal/budget/ 297 open cgo 83
- internal/keikey/ 271 open cgo 48
- internal/providers/ 12233 open cgo 0
- internal/tunnel/ 3099 open cgo 0

Wave 3:
- internal/clientconfig/ 5490 open cgo 0
- internal/combopresets/ 140 open cgo 95
- internal/thinking/ 1865 open cgo 0

Wave 4:
- internal/db/ 13618 open cgo 0   [unblocked for Wave 4 via ADR-006-amend: rusqlite `bundled` statically linked; zero dynamic C deps at runtime]

Wave 5:
- internal/auth/ 719 open cgo 26
- internal/dbtest/ 112 open cgo 99
- internal/handlers/batches/ 337 open cgo 56
- internal/modelhealth/ 846 open cgo 21
- internal/policy/ 145 open cgo 77
- internal/translator/ 15179 open cgo 0

Wave 6:
- internal/daemon/ 682 open cgo 46
- internal/detection/ 284 open cgo 75
- internal/handlers/sso/ 1353 open cgo 0
- internal/middleware/ 2046 open cgo 0
- internal/proxy/ 5168 open cgo 0
- internal/semanticcache/ 960 open cgo 2
- internal/usagetracker/ 761 open cgo 0

Wave 7:
- benchmark/ 734 open cgo 23
- internal/codexquota/ 929 open cgo 21
- internal/guardrails/ 1555 open cgo 0
- internal/headroom/ 2575 open cgo 0
- internal/tray/ 438 open cgo 69
- internal/updater/ 964 open cgo 12

Wave 8:
- cmd/9router-tray/ 348 open cgo 47
- internal/handlers/shared/ 695 open cgo 32
- internal/proxy/executor/ 34475 open cgo 0
- internal/proxy/oauth/ 1555 open cgo 0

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
- internal/app/ 839 open cgo 26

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
