//! Truncation diagnostics: preserved diagnostic lines and splitForTruncation.
//! Port of `internal/tokensaver/preserve.go`.

use crate::filters::RTKFilter;

/// maxPreservedDiagnosticLines caps how many diagnostic lines a truncation may re-add.
pub const max_preserved_diagnostic_lines: usize = 20;

/// isDiagnosticLine reports whether a line carries a diagnostic the agent needs to see.
pub fn is_diagnostic_line(line: &str, f: Option<&RTKFilter>) -> bool {
    if let Some(f) = f {
        for re in &f.error_patterns {
            if re.is_match(line) {
                return true;
            }
        }
        for re in &f.summary_patterns {
            if re.is_match(line) {
                return true;
            }
        }
    }
    crate::filters::re_severity().is_match(line)
}

/// preservedDiagnosticLines returns the diagnostic lines of the middle of a body,
/// in their original order and without duplicates.
pub fn preserved_diagnostic_lines<'a>(
    middle: &[&'a str],
    kept: &[&str],
    f: Option<&RTKFilter>,
) -> Vec<&'a str> {
    let mut seen: HashMap<&str, bool> = HashMap::with_capacity(kept.len());
    for l in kept {
        seen.insert(l.trim(), true);
    }
    let mut out: Vec<&str> = Vec::with_capacity(max_preserved_diagnostic_lines);
    for l in middle {
        if out.len() >= max_preserved_diagnostic_lines {
            break;
        }
        let key = l.trim();
        if key.is_empty() || seen.contains_key(key) {
            continue;
        }
        if !is_diagnostic_line(l, f) {
            continue;
        }
        seen.insert(key, true);
        out.push(l);
    }
    out
}

/// splitForTruncation splits a body into head, preserved diagnostics, tail, and dropped count.
pub fn split_for_truncation<'a>(
    lines: &[&'a str],
    head_count: usize,
    tail_count: usize,
    f: Option<&RTKFilter>,
) -> (Vec<&'a str>, Vec<&'a str>, Vec<&'a str>, usize) {
    let head: Vec<&str> = lines[..head_count].to_vec();
    let tail: Vec<&str> = lines[lines.len() - tail_count..].to_vec();
    let middle: Vec<&str> = lines[head_count..lines.len() - tail_count].to_vec();

    let mut kept: Vec<&str> = Vec::with_capacity(head.len() + tail.len());
    kept.extend_from_slice(&head);
    kept.extend_from_slice(&tail);

    let preserved = preserved_diagnostic_lines(&middle, &kept, f);
    let dropped = middle.len() - preserved.len();
    (head, preserved, tail, dropped)
}

use std::collections::HashMap;
