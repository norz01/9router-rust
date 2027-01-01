//! Ninja/cmake build output compression.
//! Port of `internal/tokensaver/build_ninja.go`.

crate::lazy_re! {
    re_ninja_lane_command: &str = r"(?i)^(?:ninja|cmake\s+--build)\b",
    re_ninja_progress: &str = r"^\[\d+/\d+\]\s+\S",
    re_ninja_progress_nums: &str = r"^\[(\d+)/(\d+)\]"
}

const NINJA_MIN_RUN: usize = 20;

/// compressNinjaOutput collapses runs of ninja/cmake progress lines.
pub fn compress_ninja_output(s: &str) -> Option<String> {
    let lines: Vec<&str> = s.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut changed = false;
    let mut i = 0;
    while i < lines.len() {
        if !re_ninja_progress().is_match(lines[i]) {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        let start = i;
        while i < lines.len() && re_ninja_progress().is_match(lines[i]) {
            i += 1;
        }
        let run = i - start;
        if run > NINJA_MIN_RUN {
            let first = lines[start];
            let last = lines[i - 1];
            out.push(first.to_string());
            if let Some(f) = re_ninja_progress_nums().captures(first) {
                if let Some(l) = re_ninja_progress_nums().captures(last) {
                    out.push(format!(
                        "… (progress: {} → {} of {} steps)",
                        f.get(1).map_or("", |m| m.as_str()),
                        l.get(1).map_or("", |m| m.as_str()),
                        l.get(2).map_or("", |m| m.as_str()),
                    ));
                }
            }
            out.push(last.to_string());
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
    Some(out.join("\n"))
}
