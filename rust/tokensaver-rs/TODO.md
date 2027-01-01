todo: Port rtk.go → rtk.rs (DetectCategory, CompressGitStatus, CompressBuildOutput, CompressTestOutput, CompressPackageOutput, CompressContainerOutput, normalizeToolResult, compressTestFailuresVerbatim, compressGoTestVerbatim, CompressTextDetailed, compressBuildLane, DeduplicateLines, smartTruncate, CompressText, etc.)
todo: Extend compress.rs (CompressMessages, CompressMessagesWithConfig, compressToolText, compressToolTextDetailed, bodyMentionsToolOutput, compressTextIfChanged)
todo: Port filters.go → filters.rs (LoadFilters, MatchFilter, ApplyRTKFilter, commandGatedFilter, normalizeCommand, isStructuredOutput, isHTTPExchangeJSON)
todo: Add build.rs to embed 69 filter JSON files via include_str!
todo: Port preserve.go → preserve.rs (splitForTruncation, preservedDiagnosticLines)
todo: Port prompts_presets.go → prompts_presets.rs (InjectPromptPairs)
todo: Port rea_allow.go → rea_allow.rs (ApplyReaAllow, StripSystemPromptSegments)
todo: Port rtk_category_stats.go → rtk_category_stats.rs (RTKCategoryCounts)
todo: Port safecleanup.go → safecleanup.rs (ApplySafeCleanup)
todo: Port specialized filters: base64_blob, build_cpp, build_go, build_ninja, devserver_requests, git_diff_lockfile, hexdump, npm_ls, test_coverage
todo: Wire all modules into lib.rs
todo: Port parity tests for all Pass 2 modules
todo: Run cargo test, clippy --all-targets -D warnings, fmt --check
todo: Run rust-anything app replay (24/24 HTTP)
todo: Update MAP.md, GLOSSARY.md, HANDOFF.md for Wave 0 100%
