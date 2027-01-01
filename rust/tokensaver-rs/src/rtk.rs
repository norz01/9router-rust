//! RTK category compression: DetectCategory, CompressGitStatus,
//! CompressBuildOutput, CompressTestOutput, CompressPackageOutput,
//! CompressContainerOutput, smartTruncateLines, CompressTextWithConfig,
//! normalizeToolResult, compressTestFailuresVerbatim, compressGoTestVerbatim,
//! CompressTextDetailed, compressBuildLane, DeduplicateLines, smartTruncate,
//! CompressText, and the detection regexes.
//! Port of `internal/tokensaver/rtk.go` (compression half).

use crate::config::{
    RTKConfig, default_rtk_config, filter_enabled_by_id, is_cat_enabled, resolve_limits,
};
use crate::filters::match_filter;
use crate::preserve::split_for_truncation;
use std::sync::OnceLock;

/// RawCap is upstream's RAW_CAP (10 MiB). Outputs larger than this are skipped
/// or truncated.
pub const RawCap: usize = 10 * 1024 * 1024;

static RE_GIT_LOG_LINE: OnceLock<regex::Regex> = OnceLock::new();
static RE_TS_ERROR: OnceLock<regex::Regex> = OnceLock::new();
static RE_ESLINT_ERROR: OnceLock<regex::Regex> = OnceLock::new();
static RE_GO_BUILD_ERROR: OnceLock<regex::Regex> = OnceLock::new();
static RE_CARGO_COMPILE: OnceLock<regex::Regex> = OnceLock::new();
static RE_PIP_REQUIREMENT: OnceLock<regex::Regex> = OnceLock::new();
static RE_LS_LINE: OnceLock<regex::Regex> = OnceLock::new();
static RE_PS_AUX_HEADER: OnceLock<regex::Regex> = OnceLock::new();
static RE_DOCKER_PS_HEADER: OnceLock<regex::Regex> = OnceLock::new();
static RE_KUBECTL_GET_HEADER: OnceLock<regex::Regex> = OnceLock::new();

static RE_ANSI_OSC: OnceLock<regex::Regex> = OnceLock::new();
static RE_PYTEST_BANNER: OnceLock<regex::Regex> = OnceLock::new();
static RE_PYTEST_FAILURES_HDR: OnceLock<regex::Regex> = OnceLock::new();
static RE_GO_TEST_FAIL_LINE: OnceLock<regex::Regex> = OnceLock::new();
static RE_GO_TEST_JSON: OnceLock<regex::Regex> = OnceLock::new();

static RE_GO_BUILD_LANE_COMMAND: OnceLock<regex::Regex> = OnceLock::new();
static RE_GO_CPP_LANE_COMMAND: OnceLock<regex::Regex> = OnceLock::new();
static RE_NINJA_LANE_COMMAND: OnceLock<regex::Regex> = OnceLock::new();

static RE_BUILD_PROGRESS: OnceLock<regex::Regex> = OnceLock::new();
static RE_NPM_DEPRECATED: OnceLock<regex::Regex> = OnceLock::new();
static RE_NPM_WARN: OnceLock<regex::Regex> = OnceLock::new();

fn re_git_log_line() -> &'static regex::Regex {
    RE_GIT_LOG_LINE
        .get_or_init(|| regex::Regex::new(r"^([a-f0-9]{7,40}\s|commit\s[a-f0-9]{7,})").unwrap())
}
fn re_ts_error() -> &'static regex::Regex {
    RE_TS_ERROR.get_or_init(|| regex::Regex::new(r"error TS\d+:").unwrap())
}
fn re_eslint_error() -> &'static regex::Regex {
    RE_ESLINT_ERROR.get_or_init(|| regex::Regex::new(r"\d+:\d+\s+error\s+").unwrap())
}
fn re_go_build_error() -> &'static regex::Regex {
    RE_GO_BUILD_ERROR.get_or_init(|| regex::Regex::new(r"(?m)^.*\.go:\d+:\d+: ").unwrap())
}
fn re_cargo_compile() -> &'static regex::Regex {
    RE_CARGO_COMPILE.get_or_init(|| regex::Regex::new(r"(?m)^\s*Compiling\s+[\w\-]+.*$").unwrap())
}
fn re_pip_requirement() -> &'static regex::Regex {
    RE_PIP_REQUIREMENT
        .get_or_init(|| regex::Regex::new(r"(?m)^Requirement already satisfied:.*$").unwrap())
}
fn re_ls_line() -> &'static regex::Regex {
    RE_LS_LINE.get_or_init(|| regex::Regex::new(r"^[dcbsp-][rwx-]{9}\s+").unwrap())
}
fn re_ps_aux_header() -> &'static regex::Regex {
    RE_PS_AUX_HEADER.get_or_init(|| regex::Regex::new(r"(?i)^USER\s+PID\s+%(?:CPU|MEM)").unwrap())
}
fn re_docker_ps_header() -> &'static regex::Regex {
    RE_DOCKER_PS_HEADER.get_or_init(|| regex::Regex::new(r"(?i)^CONTAINER ID\s+IMAGE").unwrap())
}
fn re_kubectl_get_header() -> &'static regex::Regex {
    RE_KUBECTL_GET_HEADER.get_or_init(|| {
        regex::Regex::new(r"(?i)^NAME\s+(?:READY\s+STATUS|TYPE\s+CLUSTER-IP)").unwrap()
    })
}

fn re_ansi_osc() -> &'static regex::Regex {
    RE_ANSI_OSC.get_or_init(|| regex::Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap())
}
fn re_pytest_banner() -> &'static regex::Regex {
    RE_PYTEST_BANNER.get_or_init(|| regex::Regex::new(r"=+\s+test session starts\s+=+").unwrap())
}
fn re_pytest_failures_hdr() -> &'static regex::Regex {
    RE_PYTEST_FAILURES_HDR
        .get_or_init(|| regex::Regex::new(r"(?m)^=+\s+(?:FAILURES|ERRORS)\s+=+\s*$").unwrap())
}
fn re_go_test_fail_line() -> &'static regex::Regex {
    RE_GO_TEST_FAIL_LINE
        .get_or_init(|| regex::Regex::new(r"(?m)^--- FAIL:|^FAIL\t|^panic:").unwrap())
}
fn re_go_test_json() -> &'static regex::Regex {
    RE_GO_TEST_JSON
        .get_or_init(|| regex::Regex::new(r#""Action"\s*:\s*"(?:output|fail|pass|skip)""#).unwrap())
}

fn re_go_build_lane_command() -> &'static regex::Regex {
    RE_GO_BUILD_LANE_COMMAND.get_or_init(|| {
        regex::Regex::new(
            r"(?i)^go\s+(?:build|vet|install|generate|mod\s+(?:download|tidy|get|verify))\b",
        )
        .unwrap()
    })
}
fn re_go_cpp_lane_command() -> &'static regex::Regex {
    RE_GO_CPP_LANE_COMMAND.get_or_init(|| {
        regex::Regex::new(r"(?i)^(?:gcc|g\+\+|cc|c(?:89|99|11|17)|clang(?:\+\+)?)\b").unwrap()
    })
}
fn re_ninja_lane_command() -> &'static regex::Regex {
    RE_NINJA_LANE_COMMAND
        .get_or_init(|| regex::Regex::new(r"(?i)^(?:ninja|cmake\s+--build)\b").unwrap())
}

fn re_build_progress() -> &'static regex::Regex {
    RE_BUILD_PROGRESS.get_or_init(|| {
        regex::Regex::new(r"^(?:Compiling|Downloading|Fetching|Collecting|Using cached|Requirement already satisfied)\b")
            .unwrap()
    })
}
fn re_npm_deprecated() -> &'static regex::Regex {
    RE_NPM_DEPRECATED.get_or_init(|| regex::Regex::new(r"npm warn deprecated").unwrap())
}
fn re_npm_warn() -> &'static regex::Regex {
    RE_NPM_WARN.get_or_init(|| regex::Regex::new(r"npm warn").unwrap())
}

/// RTKCompressResult contains compression metrics and the compressed text.
#[derive(Clone, Debug, serde::Serialize)]
pub struct RTKCompressResult {
    pub original_tokens: usize,
    pub compressed_tokens: usize,
    pub saved_tokens: usize,
    pub saved_pct: f64,
    pub text: String,
    pub detected_category: String,
    pub matched_filter: Option<String>,
    pub techniques_used: Vec<String>,
}

/// DeduplicateLines collapses consecutive identical lines into a summary count.
pub fn deduplicate_lines(s: &str) -> Option<String> {
    let lines: Vec<&str> = s.split('\n').collect();
    if lines.len() < 2 {
        return None;
    }
    let mut result: Vec<String> = Vec::with_capacity(lines.len());
    let mut changed = false;
    let mut i = 0;
    while i < lines.len() {
        let current = lines[i];
        let trimmed = current.trim();
        let mut j = i + 1;
        while j < lines.len()
            && (lines[j] == current || (!trimmed.is_empty() && lines[j].trim() == trimmed))
        {
            j += 1;
        }
        let count = j - i;
        result.push(current.to_string());
        if count >= 3 {
            result.push(format!("... (repeated {} times)", count - 1));
            changed = true;
            i = j;
        } else if count == 2 {
            result.push(lines[i + 1].to_string());
            i = j;
        } else {
            i += 1;
        }
    }
    if !changed {
        return None;
    }
    Some(result.join("\n"))
}

/// DetectCategory identifies the command or tool domain of the given text.
pub fn detect_category(s: &str) -> String {
    let trimmed = s.trim();

    if trimmed.starts_with("diff --git")
        || trimmed.starts_with("--- a/")
        || re_git_log_line().is_match(trimmed)
        || trimmed.contains("On branch ")
        || trimmed.contains("Changes to be committed:")
        || trimmed.contains("Changes not staged for commit:")
        || trimmed.contains("Untracked files:")
    {
        return "git".to_string();
    }

    if re_ts_error().is_match(trimmed)
        || (trimmed.contains("Found ") && trimmed.contains(" error"))
        || re_eslint_error().is_match(trimmed)
        || trimmed.contains("[vite]")
        || trimmed.contains("[webpack]")
        || trimmed.contains("Module build failed")
        || trimmed.contains("Failed to compile")
        || re_go_build_error().is_match(trimmed)
    {
        return "build".to_string();
    }

    if ((trimmed.contains("PASS ") || trimmed.contains("FAIL "))
        && (trimmed.contains("Test Suites:") || trimmed.contains("Tests:")))
        || trimmed.contains("expect(received).to")
        || trimmed.contains("=== FAILURES ===")
        || trimmed.contains("=== test session starts ===")
        || trimmed.contains("=== RUN ")
        || trimmed.contains("--- FAIL: ")
        || trimmed.contains("--- PASS: ")
        || (trimmed.contains("running ") && trimmed.contains(" tests\ntest "))
    {
        return "test".to_string();
    }

    if trimmed.contains("npm WARN")
        || trimmed.contains("npm ERR!")
        || trimmed.contains("packages are looking for funding")
        || (trimmed.contains("added ") && trimmed.contains("packages in"))
        || trimmed.contains("Requirement already satisfied:")
        || (trimmed.contains("Compiling ") && trimmed.contains("crates"))
        || trimmed.contains("[bun]")
        || trimmed.contains("bun install")
    {
        return "package".to_string();
    }

    if re_docker_ps_header().is_match(trimmed)
        || re_kubectl_get_header().is_match(trimmed)
        || trimmed.contains("├──")
        || trimmed.contains("└──")
        || is_grep_output(trimmed)
        || re_ls_line().is_match(trimmed)
        || trimmed.starts_with("total ")
        || re_ps_aux_header().is_match(trimmed)
        || trimmed.contains("* Connected to ")
        || (trimmed.contains("> GET ") && trimmed.contains("< HTTP/"))
    {
        return "docker".to_string();
    }
    "general".to_string()
}

/// isGitDiff reports whether the text looks like a git diff.
pub fn is_git_diff(s: &str) -> bool {
    s.starts_with("diff --git") || s.starts_with("--- a/")
}

/// isGitLog reports whether the text looks like a git log.
pub fn is_git_log(s: &str) -> bool {
    let lines: Vec<&str> = s.splitn(2, '\n').collect();
    if lines.is_empty() {
        return false;
    }
    re_git_log_line().is_match(lines[0])
}

/// isGrepOutput reports whether the text looks like grep output.
pub fn is_grep_output(s: &str) -> bool {
    let lines: Vec<&str> = s.splitn(4, '\n').collect();
    if lines.len() < 3 {
        return false;
    }
    let mut count = 0;
    for l in &lines[..3] {
        if l.splitn(2, ':').count() >= 2 {
            count += 1;
        }
    }
    count >= 2
}

/// isTreeOutput reports whether the text looks like a tree listing.
pub fn is_tree_output(s: &str) -> bool {
    s.contains("├──") || s.contains("└──")
}

/// CompressGitStatus strips only the "(use ...)" hint lines. If nothing in the
/// input looks like git-status porcelain, the input is returned untouched.
pub fn compress_git_status(s: &str) -> String {
    let lines: Vec<&str> = s.split('\n').collect();
    let mut result: Vec<&str> = Vec::with_capacity(lines.len());
    let mut parsed = false;
    for l in &lines {
        let trimmed = l.trim();
        if trimmed.starts_with("(use \"git add")
            || trimmed.starts_with("(use \"git restore")
            || trimmed.starts_with("(use \"git push")
            || trimmed.starts_with("(commit or discard")
        {
            parsed = true;
            continue;
        }
        if re_git_status_marker().is_match(l) {
            parsed = true;
        }
        result.push(l);
    }
    if !parsed {
        return s.to_string();
    }
    result.join("\n")
}

static RE_GIT_STATUS_MARKER: OnceLock<regex::Regex> = OnceLock::new();

fn re_git_status_marker() -> &'static regex::Regex {
    RE_GIT_STATUS_MARKER.get_or_init(|| {
        regex::Regex::new(r"^(?:On branch |Your branch |Changes |Untracked files:|nothing to commit|\s*[MADRCU?!]{1,2}\s+\S)").unwrap()
    })
}

/// CompressBuildOutput collapses only progress/noise runs and keeps every
/// other line in order, uncapped.
pub fn compress_build_output(s: &str, _max_lines: usize) -> String {
    let _ = _max_lines; // kept for API parity; the cap is not applied here upstream
    let lines: Vec<&str> = s.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut progress_run = 0usize;
    let mut last_progress_label = String::new();
    let mut last_progress_line = String::new();
    let mut deprecated_run = 0usize;
    let mut deprecated_tail: Vec<&str> = Vec::new();
    let mut warn_run = 0usize;
    let mut warn_tail: Vec<&str> = Vec::new();
    let mut blank_run = 0usize;

    let flush = |out: &mut Vec<String>,
                 progress_run: &mut usize,
                 last_progress_label: &mut String,
                 last_progress_line: &mut String,
                 deprecated_run: &mut usize,
                 deprecated_tail: &mut Vec<&str>,
                 warn_run: &mut usize,
                 warn_tail: &mut Vec<&str>,
                 blank_run: &mut usize| {
        if *progress_run > 1 {
            out.push(format!(
                "… {} more {} lines",
                *progress_run - 1,
                *last_progress_label
            ));
        } else if *progress_run == 1 {
            out.push(last_progress_line.clone());
        }
        *progress_run = 0;
        if *deprecated_run > 3 {
            out.push(format!(
                "… {} more npm warn deprecated lines",
                *deprecated_run - 3
            ));
        }
        for l in &*deprecated_tail {
            if *deprecated_run <= 3 {
                out.push(l.to_string());
            }
        }
        *deprecated_run = 0;
        deprecated_tail.clear();
        if *warn_run > 5 {
            out.push(format!("… {} more npm warn lines", *warn_run - 5));
        }
        for l in &*warn_tail {
            if *warn_run <= 5 {
                out.push(l.to_string());
            }
        }
        *warn_run = 0;
        warn_tail.clear();
        if *blank_run > 0 {
            out.push(String::new());
        }
        *blank_run = 0;
    };

    for line in &lines {
        if line.is_empty() {
            if progress_run > 0 || deprecated_run > 0 || warn_run > 0 {
                flush(
                    &mut out,
                    &mut progress_run,
                    &mut last_progress_label,
                    &mut last_progress_line,
                    &mut deprecated_run,
                    &mut deprecated_tail,
                    &mut warn_run,
                    &mut warn_tail,
                    &mut blank_run,
                );
            }
            blank_run += 1;
            continue;
        }
        if re_build_progress().is_match(line) {
            if deprecated_run > 0 || warn_run > 0 {
                flush(
                    &mut out,
                    &mut progress_run,
                    &mut last_progress_label,
                    &mut last_progress_line,
                    &mut deprecated_run,
                    &mut deprecated_tail,
                    &mut warn_run,
                    &mut warn_tail,
                    &mut blank_run,
                );
            }
            let label = progress_label(line);
            if progress_run > 0 && label != last_progress_label {
                flush(
                    &mut out,
                    &mut progress_run,
                    &mut last_progress_label,
                    &mut last_progress_line,
                    &mut deprecated_run,
                    &mut deprecated_tail,
                    &mut warn_run,
                    &mut warn_tail,
                    &mut blank_run,
                );
            }
            if progress_run == 0 {
                last_progress_line = line.to_string();
            }
            last_progress_label = label;
            progress_run += 1;
            continue;
        }
        if progress_run > 0 {
            flush(
                &mut out,
                &mut progress_run,
                &mut last_progress_label,
                &mut last_progress_line,
                &mut deprecated_run,
                &mut deprecated_tail,
                &mut warn_run,
                &mut warn_tail,
                &mut blank_run,
            );
        }
        if re_npm_deprecated().is_match(line) {
            if warn_run > 0 {
                flush(
                    &mut out,
                    &mut progress_run,
                    &mut last_progress_label,
                    &mut last_progress_line,
                    &mut deprecated_run,
                    &mut deprecated_tail,
                    &mut warn_run,
                    &mut warn_tail,
                    &mut blank_run,
                );
            }
            deprecated_run += 1;
            deprecated_tail.push(line);
            continue;
        }
        if deprecated_run > 0 {
            flush(
                &mut out,
                &mut progress_run,
                &mut last_progress_label,
                &mut last_progress_line,
                &mut deprecated_run,
                &mut deprecated_tail,
                &mut warn_run,
                &mut warn_tail,
                &mut blank_run,
            );
        }
        if re_npm_warn().is_match(line) {
            warn_run += 1;
            warn_tail.push(line);
            continue;
        }
        if warn_run > 0 {
            flush(
                &mut out,
                &mut progress_run,
                &mut last_progress_label,
                &mut last_progress_line,
                &mut deprecated_run,
                &mut deprecated_tail,
                &mut warn_run,
                &mut warn_tail,
                &mut blank_run,
            );
        }
        out.push(line.to_string());
    }
    flush(
        &mut out,
        &mut progress_run,
        &mut last_progress_label,
        &mut last_progress_line,
        &mut deprecated_run,
        &mut deprecated_tail,
        &mut warn_run,
        &mut warn_tail,
        &mut blank_run,
    );
    out.join("\n")
}

fn progress_label(line: &str) -> String {
    if let Some(i) = line.find(' ') {
        if i > 0 {
            return line[..i].to_string();
        }
    }
    line.to_string()
}

/// CompressTestOutput filters test output to highlight failures and summarize passes.
pub fn compress_test_output(s: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = s.split('\n').collect();
    let has_failures = s.contains("FAIL") || s.contains("failed");
    if !has_failures && lines.len() > max_lines {
        let mut summary_lines: Vec<&str> = Vec::with_capacity(5);
        for l in &lines {
            if l.contains("passed")
                || l.contains("PASS")
                || l.contains("Tests:")
                || l.contains("test result:")
            {
                summary_lines.push(l);
            }
        }
        if !summary_lines.is_empty() {
            return format!(
                "{}\n... (all tests passed; {} verbose lines omitted)",
                summary_lines.join("\n"),
                lines.len() - summary_lines.len()
            );
        }
        return smart_truncate_lines(&lines, max_lines, None);
    }

    if has_failures {
        let mut filtered: Vec<&str> = Vec::with_capacity(lines.len());
        for l in &lines {
            let trimmed = l.trim();
            if trimmed.starts_with("PASS ") || trimmed.starts_with("--- PASS:") {
                continue;
            }
            filtered.push(l);
        }
        return filtered.join("\n");
    }
    smart_truncate_lines(&lines, max_lines, None)
}

/// CompressPackageOutput collapses verbose package manager output.
pub fn compress_package_output(s: &str, max_lines: usize) -> String {
    let mut s = s.to_string();
    if re_pip_requirement().is_match(&s) {
        let lines: Vec<&str> = s.split('\n').collect();
        let mut non_req: Vec<&str> = Vec::with_capacity(lines.len());
        let mut req_count = 0usize;
        for l in &lines {
            if l.trim_start().starts_with("Requirement already satisfied:") {
                req_count += 1;
            } else {
                non_req.push(l);
            }
        }
        if req_count > 2 {
            s = format!(
                "... ({} packages already satisfied)\n{}",
                req_count,
                non_req.join("\n")
            );
        }
    }

    if re_cargo_compile().is_match(&s) {
        let lines: Vec<&str> = s.split('\n').collect();
        let mut non_comp: Vec<&str> = Vec::with_capacity(lines.len());
        let mut comp_count = 0usize;
        for l in &lines {
            if l.trim_start().starts_with("Compiling ") {
                comp_count += 1;
            } else {
                non_comp.push(l);
            }
        }
        if comp_count > 3 {
            s = format!(
                "... ({} crates compiled)\n{}",
                comp_count,
                non_comp.join("\n")
            );
        }
    }

    let lines: Vec<&str> = s.split('\n').collect();
    let mut filtered: Vec<&str> = Vec::with_capacity(lines.len());
    for l in &lines {
        let trimmed = l.trim();
        if trimmed.contains("packages are looking for funding")
            || trimmed.contains("run `npm fund`")
        {
            continue;
        }
        filtered.push(l);
    }
    if filtered.len() > max_lines {
        return smart_truncate_lines(&filtered, max_lines, None);
    }
    filtered.join("\n")
}

/// CompressContainerOutput truncates tabular docker/kubectl/system outputs while preserving column headers.
pub fn compress_container_output(s: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = s.split('\n').collect();
    if lines.len() <= max_lines {
        return s.to_string();
    }
    let header = &lines[0];
    let rows = &lines[1..];
    if rows.len() > max_lines {
        let mut keep = max_lines - 2;
        if keep < 5 {
            keep = 5;
        }
        let mut result: Vec<String> = Vec::with_capacity(keep + 2);
        result.push(header.to_string());
        for r in &rows[..keep] {
            result.push(r.to_string());
        }
        result.push(format!(
            "... ({} table entries truncated)",
            rows.len() - keep
        ));
        return result.join("\n");
    }
    smart_truncate_lines(&lines, max_lines, None)
}

pub fn smart_truncate_lines(
    lines: &[&str],
    max_lines: usize,
    _f: Option<&crate::filters::RTKFilter>,
) -> String {
    if lines.len() <= max_lines {
        return lines.join("\n");
    }
    let mut head_count = (max_lines * 6) / 10;
    let mut tail_count = max_lines - head_count;
    if head_count < 1 {
        head_count = 1;
    }
    if tail_count < 1 {
        tail_count = 1;
    }
    if head_count + tail_count >= lines.len() {
        head_count = lines.len() / 2;
        tail_count = lines.len() - head_count;
    }
    let (head, preserved, tail, dropped) =
        split_for_truncation(lines, head_count, tail_count, None);
    let mut result: Vec<String> = Vec::with_capacity(head.len() + preserved.len() + tail.len() + 1);
    for h in &head {
        result.push(h.to_string());
    }
    result.push(format!("... ({} lines truncated)", dropped));
    for p in &preserved {
        result.push(p.to_string());
    }
    for t in &tail {
        result.push(t.to_string());
    }
    result.join("\n")
}

/// normalizeToolResult strips a leading BOM, OSC/CSI escape sequences and
/// carriage-return redraws, and trims trailing blank lines.
const normalize_min_chars: usize = 400;

pub fn normalize_tool_result(s: &str) -> String {
    let mut s: String = s.trim_start_matches('\u{feff}').to_string();
    if s.len() < normalize_min_chars {
        return s;
    }
    if !s.contains('\x1b') && !s.contains('\r') {
        return s;
    }
    let orig = s.clone();
    s = re_ansi_osc().replace_all(&s, "").to_string();
    s = crate::filters::re_ansi_pub()
        .replace_all(&s, "")
        .to_string();
    let lines: Vec<&str> = s.split('\n').collect();
    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());
    for l in &lines {
        let mut l = l.to_string();
        if l.contains('\r') {
            l = l.trim_end_matches('\r').to_string();
            if l.contains('\r') {
                let parts: Vec<&str> = l.split('\r').collect();
                l = parts.last().unwrap_or(&"").to_string();
            }
        }
        l = strip_trailing_space_tabs(&l);
        out_lines.push(l);
    }
    let mut s = out_lines.join("\n");
    s = s.trim_end_matches('\n').to_string();
    if s == orig || s.len() >= orig.len() {
        return orig;
    }
    s
}

fn strip_trailing_space_tabs(line: &str) -> String {
    let mut cut = line.len();
    let had_cr = cut > 0 && line.as_bytes()[cut - 1] == b'\r';
    if had_cr {
        cut -= 1;
    }
    while cut > 0 && (line.as_bytes()[cut - 1] == b' ' || line.as_bytes()[cut - 1] == b'\t') {
        cut -= 1;
    }
    if had_cr {
        return format!("{}\r", &line[..cut]);
    }
    line[..cut].to_string()
}

/// compressTestFailuresVerbatim keeps test-failure payloads verbatim.
pub fn compress_test_failures_verbatim(s: &str) -> Option<String> {
    if re_pytest_banner().is_match(s) || re_pytest_failures_hdr().is_match(s) {
        let mut s = s.to_string();
        if s.contains('\x1b') {
            let stripped = re_ansi_osc().replace_all(&s, "").to_string();
            let stripped = crate::filters::re_ansi_pub()
                .replace_all(&stripped, "")
                .to_string();
            if stripped.len() < s.len() {
                s = stripped;
            }
        }
        return compress_pytest_verbatim(&s);
    }
    if re_go_test_json().is_match(s) || re_go_test_fail_line().is_match(s) {
        return compress_go_test_verbatim(s);
    }
    None
}

fn compress_pytest_verbatim(s: &str) -> Option<String> {
    let idx = re_pytest_failures_hdr().find(s);
    if idx.is_none() {
        if re_pytest_banner().is_match(s) {
            return Some(s.to_string());
        }
        return None;
    }
    let idx = idx.unwrap();
    Some(s[idx.start()..].to_string())
}

fn compress_go_test_verbatim(s: &str) -> Option<String> {
    let lines: Vec<&str> = s.split('\n').collect();
    if !re_go_test_json().is_match(s) {
        if !re_go_test_fail_line().is_match(&lines.join("\n")) {
            return None;
        }
        return Some(compress_test_output(s, lines.len()));
    }
    #[derive(Clone, Default)]
    struct TestOut {
        _name: String,
        buf: Vec<String>,
        failed: bool,
    }
    let mut order: Vec<TestOut> = Vec::new();
    let mut by_name: HashMap<String, TestOut> = HashMap::new();
    let mut pkg_summary: Vec<String> = Vec::new();
    let mut pkgs: HashMap<String, bool> = HashMap::new();
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;

    for line in &lines {
        let ev: serde_json::Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let action = ev.get("Action").and_then(|v| v.as_str()).unwrap_or("");
        if action.is_empty() {
            continue;
        }
        let package = ev.get("Package").and_then(|v| v.as_str()).unwrap_or("");
        pkgs.insert(package.to_string(), true);
        match action {
            "output" => {
                let test = ev.get("Test").and_then(|v| v.as_str()).unwrap_or("");
                if !test.is_empty() {
                    let key = format!("{}/{}", package, test);
                    let is_new = !by_name.contains_key(&key);
                    let t = by_name.entry(key.clone()).or_insert_with(|| TestOut {
                        _name: test.to_string(),
                        buf: Vec::new(),
                        failed: false,
                    });
                    if is_new {
                        order.push(t.clone());
                    }
                    let output = ev.get("Output").and_then(|v| v.as_str()).unwrap_or("");
                    let t = by_name.get_mut(&key).unwrap();
                    t.buf.push(output.trim_end_matches('\n').to_string());
                } else {
                    let output = ev.get("Output").and_then(|v| v.as_str()).unwrap_or("");
                    if !output.trim().is_empty() {
                        pkg_summary.push(output.trim_end_matches('\n').to_string());
                    }
                }
            }
            "pass" => {
                if ev.get("Test").and_then(|v| v.as_str()).is_some() {
                    passed += 1;
                }
            }
            "skip" => {
                if ev.get("Test").and_then(|v| v.as_str()).is_some() {
                    skipped += 1;
                }
            }
            "fail" => {
                let test = ev.get("Test").and_then(|v| v.as_str()).unwrap_or("");
                if !test.is_empty() {
                    failed += 1;
                    let key = format!("{}/{}", package, test);
                    if let Some(t) = by_name.get_mut(&key) {
                        t.failed = true;
                        t.buf.push(format!("--- FAIL: {}", test));
                    }
                }
            }
            _ => {}
        }
    }
    if failed == 0 {
        return None;
    }
    let header = format!(
        "Go test: {} passed, {} failed in {} packages",
        passed,
        failed,
        pkgs.len()
    );
    let header = if skipped > 0 {
        format!("{}, {} skipped", header, skipped)
    } else {
        header
    };
    let mut sb = String::new();
    sb.push_str(&header);
    sb.push('\n');
    for t in &order {
        if !t.failed {
            continue;
        }
        for l in &t.buf {
            sb.push_str(l);
            sb.push('\n');
        }
    }
    for l in &pkg_summary {
        if l.starts_with("FAIL") || l.starts_with("ok ") || l.starts_with("---") {
            sb.push_str(l);
            sb.push('\n');
        }
    }
    Some(sb.trim_end_matches('\n').to_string())
}

/// CompressTextWithConfig compresses text according to RTKConfig settings.
pub fn compress_text_with_config(text: &str, cfg: &RTKConfig) -> String {
    compress_text_detailed(text, cfg).text
}

/// CompressTextWithCommand compresses text with a known command.
pub fn compress_text_with_command(text: &str, command: &str, cfg: &RTKConfig) -> String {
    compress_text_detailed_with_command(text, command, cfg).text
}

/// compressTextWithTool is the tool-known/command-unknown lane.
pub fn compress_text_with_tool(text: &str, tool_name: &str, cfg: &RTKConfig) -> String {
    let _ = tool_name;
    compress_text_detailed(text, cfg).text
}

/// compressTextWithToolDetailed is compressTextWithTool with metrics.
pub fn compress_text_with_tool_detailed(
    text: &str,
    tool_name: &str,
    cfg: &RTKConfig,
) -> RTKCompressResult {
    let _ = tool_name;
    compress_text_detailed(text, cfg)
}

/// CompressTextDetailed runs RTK compression and returns comprehensive metrics and metadata.
pub fn compress_text_detailed(text: &str, cfg: &RTKConfig) -> RTKCompressResult {
    compress_text_detailed_with_command(text, "", cfg)
}

/// CompressTextDetailedWithCommand is CompressTextDetailed for text whose
/// originating command is known.
pub fn compress_text_detailed_with_command(
    text: &str,
    command: &str,
    cfg: &RTKConfig,
) -> RTKCompressResult {
    let orig_len = text.len();
    let orig_tokens = (orig_len + 3) / 4;
    if orig_len == 0 {
        return RTKCompressResult {
            original_tokens: 0,
            compressed_tokens: 0,
            saved_tokens: 0,
            saved_pct: 0.0,
            text: String::new(),
            detected_category: "general".to_string(),
            matched_filter: None,
            techniques_used: vec!["none".to_string()],
        };
    }

    let (max_lines, max_chars) = resolve_limits(cfg);
    let mut techniques: Vec<String> = Vec::with_capacity(4);
    let mut matched: Option<String> = None;
    let mut curr = text.to_string();

    if cfg.deduplicate.unwrap_or(true) {
        if let Some(deduped) = deduplicate_lines(&curr) {
            curr = deduped;
            techniques.push("line-deduplication".to_string());
        }
    }

    let base = curr.clone();
    let trimmed = curr.trim().to_string();
    let mut normalized = trimmed.clone();
    let normalize_known = !command.is_empty();
    if normalize_known {
        normalized = normalize_tool_result(&trimmed);
    }
    let cat = detect_category(&trimmed);

    // Test-failure payloads are kept verbatim before any line-capped filter.
    if let Some(c) = compress_test_failures_verbatim(&trimmed) {
        curr = c;
        let _ = cat;
        let _cat = "test".to_string();
        matched = Some("test".to_string());
        techniques.push("test-failures-verbatim".to_string());
        if curr == base {
            if let Some(c2) = apply_coverage_stage(&curr, command, cfg) {
                curr = c2;
                matched = Some("test-coverage".to_string());
                techniques.push("test-coverage".to_string());
            }
        }
    } else {
        let (out, id, claimed) = compress_build_lane(&trimmed, command, cfg);
        if claimed {
            if let Some(id_str) = &id {
                if !id_str.is_empty() {
                    curr = out;
                    matched = Some(id_str.clone());
                    techniques.push(id_str.clone());
                }
            }
        } else {
            if let Some(c) = apply_coverage_stage(&trimmed, command, cfg) {
                curr = c;
                matched = Some("test-coverage".to_string());
                techniques.push("test-coverage".to_string());
            } else if let Some(c) = apply_hexdump_stage(&trimmed, command, cfg) {
                curr = c;
                matched = Some("hexdump".to_string());
                techniques.push("hexdump".to_string());
            } else {
                let matched_filter = match_filter(&trimmed, command, cfg);
                if let Some(mf) = &matched_filter {
                    if command.is_empty()
                        && crate::filters::DISABLED_CONTENT_FILTERS.contains(&mf.id.as_str())
                    {
                        // content-only matching skips lossy filters
                    } else {
                        let mut body = trimmed.clone();
                        match mf.id.as_str() {
                            "git-diff" => {
                                if filter_enabled_by_id(cfg, "git-diff-lockfile") {
                                    if let Some(c) =
                                        crate::git_diff_lockfile::collapse_git_diff_lockfile(&body)
                                    {
                                        body = c;
                                        techniques.push("git-diff-lockfile".to_string());
                                    }
                                }
                            }
                            "devserver-requests" => {
                                if let Some(c) =
                                    crate::devserver_requests::collapse_devserver_requests(&body)
                                {
                                    body = c;
                                    techniques.push("devserver-requests".to_string());
                                }
                            }
                            "npm-ls" => {
                                if let Some(c) = crate::npm_ls::collapse_npm_ls(&body) {
                                    body = c;
                                    techniques.push("npm-ls".to_string());
                                }
                            }
                            _ => {}
                        }
                        let (filtered, filter_techs) =
                            crate::filters::apply_rtk_filter(mf, &body, max_lines as i32);
                        if filtered != body && filtered.len() < body.len() {
                            matched = Some(mf.id.clone());
                            curr = filtered;
                            techniques.extend(filter_techs);
                        } else if body != trimmed && body.len() < trimmed.len() {
                            matched = Some(mf.id.clone());
                            curr = body;
                        }
                    }
                } else if is_cat_enabled(cfg, &cat) {
                    match cat.as_str() {
                        "git" => {
                            if trimmed.contains("On branch ")
                                || trimmed.contains("Changes to be committed:")
                            {
                                let c = compress_git_status(&trimmed);
                                if c != trimmed {
                                    curr = c;
                                    matched = Some("git-status".to_string());
                                    techniques.push("git-status-filter".to_string());
                                }
                            }
                        }
                        "build" => {
                            let c = compress_build_output(&trimmed, max_lines);
                            if c != trimmed {
                                curr = c;
                                matched = Some("build".to_string());
                                techniques.push("build-filter".to_string());
                            }
                        }
                        "test" => {
                            let c = compress_test_output(&trimmed, max_lines);
                            if c != trimmed {
                                curr = c;
                                matched = Some("test".to_string());
                                techniques.push("test-filter".to_string());
                            }
                        }
                        "package" => {
                            let c = compress_package_output(&trimmed, max_lines);
                            if c != trimmed {
                                curr = c;
                                matched = Some("package".to_string());
                                techniques.push("package-filter".to_string());
                            }
                        }
                        "docker" | "system" => {
                            let is_table = re_docker_ps_header().is_match(&trimmed)
                                || re_kubectl_get_header().is_match(&trimmed)
                                || re_ps_aux_header().is_match(&trimmed)
                                || re_ls_line().is_match(&trimmed);
                            if is_table {
                                let c = compress_container_output(&trimmed, max_lines);
                                if c != trimmed {
                                    curr = c;
                                    matched = Some("system-table".to_string());
                                    techniques.push("system-table-filter".to_string());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    if curr == base && normalized != trimmed {
        curr = normalized;
        techniques.push("normalize".to_string());
    }

    // Base64 blobs.
    if normalize_known && filter_enabled_by_id(cfg, "base64-blob") {
        if let Some(c) = crate::base64_blob::collapse_base64_blobs(&curr) {
            curr = c;
            if matched.is_none() {
                matched = Some("base64-blob".to_string());
            }
            techniques.push("base64-blob".to_string());
        }
    }

    // Character truncation if still over maxChars.
    if curr.len() > max_chars {
        let mut cut_idx = max_chars;
        if let Some(idx) = curr[..max_chars].rfind('\n') {
            if idx > max_chars / 2 {
                cut_idx = idx;
            }
        }
        while cut_idx > 0 && !is_rune_start(&curr, cut_idx) {
            cut_idx -= 1;
        }
        curr = format!(
            "{}\n... (output truncated at {} chars)",
            &curr[..cut_idx],
            max_chars
        );
        techniques.push("char-truncation".to_string());
    }

    if techniques.is_empty() {
        techniques.push("none".to_string());
    }

    let comp_len = curr.len();
    let comp_tokens = (comp_len + 3) / 4;
    let mut saved_tokens = orig_tokens.saturating_sub(comp_tokens);
    if saved_tokens > comp_tokens {
        saved_tokens = 0;
    }
    let saved_pct = if orig_tokens > 0 && saved_tokens > 0 {
        ((saved_tokens as f64 / orig_tokens as f64) * 100.0 * 10.0).round() / 10.0
    } else {
        0.0
    };

    RTKCompressResult {
        original_tokens: orig_tokens,
        compressed_tokens: comp_tokens,
        saved_tokens,
        saved_pct,
        text: curr,
        detected_category: cat,
        matched_filter: matched,
        techniques_used: techniques,
    }
}

fn apply_coverage_stage(s: &str, command: &str, cfg: &RTKConfig) -> Option<String> {
    if !crate::test_coverage::command_gated_filter("test-coverage", command, cfg) {
        return None;
    }
    let (c, ok) = crate::test_coverage::compress_coverage_tables(s, 0);
    if !ok || c.len() >= s.len() {
        return None;
    }
    Some(c)
}

fn apply_hexdump_stage(s: &str, command: &str, cfg: &RTKConfig) -> Option<String> {
    if !crate::hexdump::command_gated_filter("hexdump", command, cfg) {
        return None;
    }
    let (c, ok) = crate::hexdump::collapse_hexdump_rows(s);
    if !ok || c.len() >= s.len() {
        return None;
    }
    Some(c)
}

fn is_rune_start(s: &str, idx: usize) -> bool {
    let bytes = s.as_bytes();
    if idx >= bytes.len() {
        return true;
    }
    (bytes[idx] & 0xC0) != 0x80
}

use std::collections::HashMap;

/// CompressText is the content-scoped legacy entry point.
pub fn compress_text(text: &str) -> String {
    if text.len() < crate::compress::MinCompressSize {
        return text.to_string();
    }
    compress_text_with_command(text, "", &default_rtk_config())
}

fn compress_build_lane(
    text: &str,
    command: &str,
    cfg: &RTKConfig,
) -> (String, Option<String>, bool) {
    if re_go_build_lane_command().is_match(command) {
        if !build_lane_enabled(cfg, "build-go") {
            return ("".to_string(), None, false);
        }
        if let Some(collapsed) = crate::build_go::compress_go_build_output(text) {
            return (collapsed, Some("build-go".to_string()), true);
        }
        return (text.to_string(), Some("build-go".to_string()), true);
    }
    if re_go_cpp_lane_command().is_match(command) {
        if !build_lane_enabled(cfg, "build-cpp") {
            return ("".to_string(), None, false);
        }
        if let Some(collapsed) = crate::build_cpp::compress_go_cpp_output(text) {
            return (collapsed, Some("build-cpp".to_string()), true);
        }
        return (text.to_string(), Some("build-cpp".to_string()), true);
    }
    if re_ninja_lane_command().is_match(command) {
        if !build_lane_enabled(cfg, "build-ninja") {
            return ("".to_string(), None, false);
        }
        if let Some(collapsed) = crate::build_ninja::compress_ninja_output(text) {
            return (collapsed, Some("build-ninja".to_string()), true);
        }
        return (text.to_string(), Some("build-ninja".to_string()), true);
    }
    ("".to_string(), None, false)
}

fn build_lane_enabled(cfg: &RTKConfig, id: &str) -> bool {
    let f = crate::filters::RTKFilter {
        id: id.to_string(),
        category: "build".to_string(),
        ..Default::default()
    };
    crate::filters::is_filter_enabled(&f, cfg)
}
