//! Go build output compression.
//! Port of `internal/tokensaver/build_go.go`.

crate::lazy_re! {
    re_go_build_lane_command: &str = r"(?i)^go\s+(?:build|vet|install|generate|mod\s+(?:download|tidy|get|verify))\b",
    re_go_module_progress: &str = r"^go: (?:downloading|finding module) ",
}

const GO_BUILD_MIN_RUN: usize = 10;

/// compressGoBuildOutput collapses runs of go: downloading/finding module lines.
pub fn compress_go_build_output(s: &str) -> Option<String> {
    let lines: Vec<&str> = s.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut changed = false;
    let mut i = 0;
    while i < lines.len() {
        if !re_go_module_progress().is_match(lines[i]) {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        let start = i;
        while i < lines.len() && re_go_module_progress().is_match(lines[i]) {
            i += 1;
        }
        let run = i - start;
        if run > GO_BUILD_MIN_RUN {
            out.push(format!(
                "… ({} modules downloaded; last: {})",
                run,
                lines[i - 1]
            ));
            changed = true;
        } else {
            for l in &lines[start..i] {
                out.push(l.to_string());
            }
        }
    }
    if !changed {
        return None;
    }
    let collapsed = out.join("\n");
    if (s.len() - collapsed.len()) * 100 < crate::config::build_lane_min_save_pct as usize * s.len()
    {
        return None;
    }
    Some(collapsed)
}
