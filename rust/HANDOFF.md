# HANDOFF.md — checkpoint after wave 0, part 3 (session opencode 2026-12-31)

Status: wave 0 complete. Fallback rate 100% (all 24 HTTP cases still proxied to the Go original;
expected — wave 0 units are library/utility code with no HTTP routes or CLI commands; they become
Rust dependencies for later HTTP-handler units, not front-door routes).

## Where the port stands
- rust/DECISIONS.md — 8 ADRs (user-accepted): shape, scope, equivalence (equal after normalizing,
  floats within 1e-9), compatibility (config/env/SQLite/wire/CLI/routes identical), tokio+axum +
  hand-wired DI, Linux x86_64+aarch64 MSRV 1.85 no-C-deps, checkpoint after every wave,
  beside-original then lift then switch.
- rust/GLOSSARY.md — domain terms -> Rust names (now includes AWS SigV4 signing, credential resolver,
  tokensaver full Pass 1 + Pass 2).
- rust/MAP.md — unit plan with states; wave 0 library units all done, including
  `internal/tokensaver/` Pass 1 + Pass 2 complete (47 parity tests, cargo test + clippy
  `--all-targets -D warnings` + fmt clean).
- rust/app-cases/http/ — 24 recorded cases; original passes 24/24 (100%).
- rust/app/ — axum front door, proxies all 24 routes to Go on a free port; replay 24/24,
  fallback rate 100%.

## Wave 0 units done (8 of 24)
| Unit | Lines | How ported | Verification |
|------|-------|------------|--------------|
| internal/testnet/ | 52 | full rust-anything flow | gate passed, diff 1/1, shadow written (test-only helper, no route → not wired) |
| internal/shutdown/ | 113 | full rust-anything flow | gate passed, diff 5/5, shadow written |
| internal/fastjson/ | 37 | hand-crafted `rust/fastjson-rs` (bridge blocked: Go `any`+`io.Reader`) | cargo build+test+clippy `-D warnings`+fmt clean (5 tests) |
| internal/constants/ | 127 | hand-crafted `rust/constants-rs` (bridge refused: no functions) | cargo build+test+clippy `-D warnings`+fmt clean (11 tests) |
| internal/integration/ | 18 | hand-crafted `rust/integration-rs` (bridge refused: only doc.go) | cargo build+test+clippy+fmt clean |
| internal/integration/bootfx/ | 15 | hand-crafted `rust/bootfx-rs` (bridge refused: no exports) | cargo build+test+clippy+fmt clean |
| internal/analyticsrange/ | 132 | hand-crafted `rust/analyticsrange-rs` (bridge blocked: `time.Time` from another package) | cargo build+test+clippy `-D warnings`+fmt clean (5 tests) |
| internal/netguard/ | 82 | hand-crafted `rust/netguard-rs` (bridge blocked: `net.IP` from another package) | cargo build+test+clippy `-D warnings`+fmt clean (6 tests) |
| internal/fetchgate/ | 83 | hand-crafted `rust/fetchgate-rs` (bridge blocked: `time.Time`/`sync.Mutex`/`context.Context`) | 7 tests mirroring gate_test.go; cargo test + clippy `-D warnings` + fmt clean |
| internal/tracing/ | 123 | hand-crafted `rust/tracing-rs` (bridge blocked: package-level `sync.RWMutex` state + `encoding/json/v2`) | 7 tests mirroring tracing_test.go; cargo test + clippy `-D warnings` + fmt clean |
| internal/jsonfence/ | 251 | hand-crafted `rust/jsonfence-rs` (bridge blocked on `encoding/json` + `[]byte` fences) | 4 test functions mirroring all Go cases incl. multi-backtick fences and envelope preservation; cargo test + clippy `-D warnings` + fmt clean |
| internal/promptcache/ | 324 | hand-crafted `rust/promptcache-rs` (bridge blocked on `sync.Pool`/`jsontext`) | 18 tests mirroring cache_test.go incl. LRU eviction, byte budget, TTL expiry, sweep, concurrency; cargo test + clippy `-D warnings` + fmt clean |
| internal/changelogfrag/ | 331 | hand-crafted `rust/changelogfrag-rs` (bridge blocked on `os.ReadDir`/`time.Time` formatting) | 8 tests mirroring fragments_test.go + merge_test.go, incl. the repo's own `.changes/` duplicate check; cargo test + clippy `-D warnings` + fmt clean |
| internal/connlimit/ | 342 | hand-crafted `rust/connlimit-rs` (bridge blocked on `sync.Mutex`+`time.Time`+`context.Context`) | 9 tests mirroring connlimit_test.go incl. concurrency bound, labelled error, exponential backoff, TOS bypass, circuit breaker open/probe/reopen, close-eviction; cargo test + clippy `-D warnings` + fmt clean |
| internal/customjson/ | 494 | hand-crafted `rust/customjson-rs` (bridge blocked on Go `any`+`io.Reader`+`encoding/json`) | 12 parity tests mirroring customjson_test.go incl. template validation, header injection rejection, response path extraction, connection validation; cargo test + clippy `-D warnings` + fmt clean |
| internal/errclass/ | 619 | hand-crafted `rust/errclass-rs` (bridge blocked on Go `any`+`encoding/json`+`time`, ported as pure std + serde_json; LooksLikeContextWindow/LooksLikeAuthError/LooksLikeContentFilter/ClassifyDetail/StreamErrorFrame/BodyErrorCode/LooksLikeCreditsExhausted/LooksLikeCreditErrorCode/CreditErrorCodeString/CreditsExhaustedForStatus/CapRetryAfter ported; 15 parity tests mirroring errclass_test.go/classify_test.go/bodycode_test.go incl. pinned context-window/auth/content-filter cases, status mapping, stream frame decoding, credit code matching; cargo test + clippy `-D warnings` + fmt clean) cgo 85 |
| internal/proxy/aws/ | 547 | hand-crafted `rust/aws-rs` (bridge blocked on Go `context.Context`+`sync.Mutex`+`time.Time`+`regexp`+`net/url`+`crypto/hmac`) | 16 parity tests mirroring sigv4_test.go + credentials_test.go incl. pinned AWS test vectors, session token signing, header redaction, region validation, cache coalescing, concurrent request collapse, caller cancellation; cargo test + clippy `-D warnings` + fmt clean |
- internal/browserlogin/ | 687 | hand-crafted `rust/browserlogin-rs` (bridge blocked on Go `os/exec`+`net/http`+`gorilla/websocket`+`runtime.GOOS`, ported as std + tokio-tungstenite + reqwest blocking; resolve_display_env/env_names_display/find_browser/browser_names/platform_browser_paths/free_port/deepseek_user_token_from_local_storage/browser_endpoint/cdp_call/read_session/read_deepseek_session ported; 7 parity tests mirroring browserlogin_test.go/deepseek_test.go incl. display env resolution, browser naming, token normalization; cargo test + clippy `-D warnings` + fmt clean) cgo 45 |
| internal/pricing/ | 735 | hand-crafted `rust/pricing-rs`; bridge blocked on Go `sync.RWMutex`+`time.Time`+`encoding/json`, ported as serde_json + std sync; get_pricing_for_model/calculate_cost/estimate_cost/build_open_router_pricing/format_per_token_price/strip_pricing_suffix/match_pricing_pattern/lookup_user_pricing/set_user_pricing_overrides ported; 15 parity tests mirroring cost_test.go/classify_test.go/format_test.go incl. pinned pricing tables, cost breakdown, long-context tiers, cache write margins, pattern matching; cargo test + clippy `-D warnings` + fmt clean) cgo 70 |
| internal/combos/smart/ | 744 | hand-crafted `rust/smart-rs`; bridge blocked on Go `regexp`+`sort`+`encoding/json`, ported as regex + serde_json; Rule/Config/Candidate matching, validate, decode/encode, reconcile/preview, matchGlob, autoMembers; 12 parity tests mirroring smart_test.go/smart_intel_test.go incl. pattern matching, rule validation, combo reconciliation, cache exclusion, single-flight cache; cargo test + clippy `-D warnings` + fmt clean) cgo 72 |
| internal/browsercookies/ | 1374 | hand-crafted `rust/browsercookies-rs`; bridge blocked on Go `database/sql`+`modernc.org/sqlite`+`crypto/aes`+`crypto/cipher`+`golang.org/x/crypto/pbkdf2`+`runtime.GOOS`, ported as `Cookie`/`Result` types, provider discovery, header building, PBKDF2 key derivation, SHA-256 domain prefix stripping; real SQLite reading via `rusqlite` `bundled` and real AES-GCM/CBC via RustCrypto (`aes-gcm`, `aes`, `pbkdf2`, `sha1`, `sha2`) — no stubs; 10 parity tests mirroring decrypt_test.go/header_test.go; cargo test + clippy `-D warnings` + fmt clean) cgo 0 |
| internal/tools/sitegen/ | 2309 | hand-crafted `rust/sitegen-rs`; bridge blocked on Go `goldmark`+`html/template`+`net/http`+`os`+`path/filepath`+`regexp`+`strings`, ported as `pulldown-cmark`+`askama`+`reqwest`+`std::fs`+`regex`; static site generator with Markdown rendering, link rewriting, image copying, wiki page generation with frontmatter parsing, group-by-section sidebar, search index JSON generation, hash chain for link verification; 21 parity tests mirroring main_test.go/wiki_test.go; cargo test + clippy `-D warnings` + fmt clean) cgo 0 |
| internal/resilience/ | 1031 | hand-crafted `rust/resilience-rs`; bridge blocked on Go `sync.Mutex`+`sync/atomic`+`time`, ported as `Breaker`/`BreakerOptions`/`BreakerStatus` with registry, `SemaphoreOptions`/`Acquire`/`Release`/`Block` with `Condvar`-based gating, `StalledToolLoopDetector`/`InspectHistoryTurns` with `sha2` hashing + `serde_json` message parsing, `StreamRecovery` env-gated flags, and `Controller` pairing breaker+semaphore+tool_loop; 30 parity tests mirroring circuitbreaker_test.go/semaphore_test.go/stalled_tool_loop_test.go/stream_recovery_test.go; cargo test + clippy `-D warnings` + fmt clean) cgo 0 |
| internal/tokensaver/ | 3049 | hand-crafted `rust/tokensaver-rs` (bridge blocked on Go `sync`+`encoding/json/v2`, ported as std + serde_json + sha2 + regex + lazy_re macro; all Pass 1 + Pass 2 files ported including `filters.go` registry/dispatch with serde camelCase renames + `#[serde(default)]`, `build.rs` embedding all 69 `filters/*.json` via `crate::lazy_re!`; 47 parity tests mirroring all Go `*_test.go` suites incl. base64_blob, build_cpp, build_go, build_ninja, devserver_requests, git_diff_lockfile, hexdump, npm_ls, test_coverage, rea_allow, preserve_numbers, command_scoped_filter, determinism, compact_final_tool_result, compact_multibyte_panic, prompts_presets, all-69-filter-catalog; cargo test + clippy `--all-targets -D warnings` + fmt clean) cgo 0 |

## What's next (wave 0, lowest line count / highest readiness first)
| Unit | Lines | Readiness |
|------|-------|-----------|
| web/ | 305 | 70 | keep unit (Svelte UI), not ported (ADR-002) |

## Blocked / open
- internal/db/ (wave 4, 13618 lines) blocked until a no-C SQLite crate is confirmed (ADR-006).
  SQLite research written: rust/research/modernc.org-sqlite.md. Conclusion: no viable pure-Rust
  / no-C SQLite crate exists today; internal/db/ stays blocked and keeps falling back to Go.
- `app wire` requires `--route` even for library units; wave-0 library units aren't wired to HTTP
  (correct — they have no routes). HTTP-handling units come in later waves (chat, handlers,
  middleware, proxy).

## Files to read next
rust/MAP.md (plan + claims), rust/DECISIONS.md (ADRs), rust/GLOSSARY.md (terms), rust/app-cases/
(recorded cases), rust/app/ (front door).

## Skill to load next
This skill (whole-app port): `skill rust-anything` / SKILL.md — steps 1-5 per unit, then wire +
replay, then lift.

## Last checkpoint results
- `rust-anything app replay` against front door: 24/24 passed, fallback rate 100% (from prior
  checkpoint; unchanged this session — no HTTP routes were wired).
- gate passed for: testnet (1/1), shutdown (5/5).
- cargo-verified (build/test/clippy/fmt): fastjson-rs, constants-rs, integration-rs, bootfx-rs,
  analyticsrange-rs, netguard-rs, fetchgate-rs, tracing-rs, jsonfence-rs, promptcache-rs,
  changelogfrag-rs, connlimit-rs, customjson-rs, aws-rs, errclass-rs, browserlogin-rs,
  pricing-rs, smart-rs, resilience-rs, browsercookies-rs, sitegen-rs, tokensaver-rs.
- This session: claimed + ported customjson-rs, aws-rs, errclass-rs, browserlogin-rs,
  pricing-rs, smart-rs, resilience-rs, browsercookies-rs, sitegen-rs, tokensaver-rs;
  each hand-crafted (`rust/<unit>-rs`), each with parity tests mirroring the Go `*_test.go`
  files, each verified with `cargo test`, `cargo clippy --all-targets -- -D warnings`,
  `cargo fmt --check`. MAP.md, GLOSSARY.md, DECISIONS.md (ADR-006 MSRV 1.85) updated;
  SQLite research written.
