//! C/C++ compiler output compression.
//! Port of `internal/tokensaver/build_cpp.go`.

use crate::config::build_lane_min_save_pct;

crate::lazy_re! {
    re_go_cpp_lane_command: &str = r"(?i)^(?:gcc|g\+\+|cc|c(?:89|99|11|17)|clang(?:\+\+)?)\b",
    re_cpp_warning_line: &str = r"^(.+?):\d+:\d+:\s+warning:\s+(.+)$",
}

const CPP_MIN_WARNING_LINES: usize = 20;

/// compressGoCppOutput folds repeated gcc/clang warning signatures.
pub fn compress_go_cpp_output(s: &str) -> Option<String> {
    let lines: Vec<&str> = s.split('\n').collect();
    let mut warnings = 0usize;
    for l in &lines {
        if re_cpp_warning_line().is_match(l) {
            warnings += 1;
        }
    }
    if warnings < CPP_MIN_WARNING_LINES {
        return None;
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut folded: std::collections::HashMap<String, i32> = std::collections::HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut changed = false;
    for l in &lines {
        if let Some(m) = re_cpp_warning_line().captures(l) {
            let sig = m.get(2).map_or("", |m| m.as_str()).to_string();
            if let Some(n) = folded.get_mut(&sig) {
                *n += 1;
                changed = true;
                continue;
            }
            folded.insert(sig.clone(), 0);
            order.push(sig);
            out.push(l.to_string());
        } else {
            out.push(l.to_string());
        }
    }
    if !changed {
        return None;
    }
    for sig in &order {
        if let Some(n) = folded.get(sig) {
            if *n > 0 {
                out.push(format!("… (warning ×{}: {})", n, sig));
            }
        }
    }
    let collapsed = out.join("\n");
    if (s.len() - collapsed.len()) * 100 < build_lane_min_save_pct as usize * s.len() {
        return None;
    }
    Some(collapsed)
}
