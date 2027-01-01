//! Git diff + lockfile compression.
//! Port of `internal/tokensaver/git_diff_lockfile.go`.

use std::path::Path;

const LOCKFILE_MIN_BODY_LINES: usize = 20;

crate::lazy_re! {
    re_diff_file_path: &str = r"^diff --git a/(.+?) b/(.+)$",
    re_hunk_header: &str = r"^@@",
}

static LOCKFILE_BASENAMES: &[&str] = &[
    "package-lock.json",
    "npm-shrinkwrap.json",
    "cargo.lock",
    "go.sum",
    "yarn.lock",
    "pnpm-lock.yaml",
    "gemfile.lock",
    "poetry.lock",
    "composer.lock",
    "uv.lock",
];

fn is_lockfile_path(p: &str) -> bool {
    if p.is_empty() {
        return false;
    }
    let base = Path::new(p)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    LOCKFILE_BASENAMES.contains(&base.to_ascii_lowercase().as_str())
}

/// collapseGitDiffLockfile elides lockfile hunks over the body-line threshold.
pub fn collapse_git_diff_lockfile(s: &str) -> Option<String> {
    if !s.contains("diff --git ") {
        return None;
    }
    let lines: Vec<&str> = s.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut in_lockfile = false;
    let mut hunk = false;
    let mut hunk_start = 0;
    let mut added: i32 = 0;
    let mut removed: i32 = 0;
    let mut body: i32 = 0;
    let mut changed = false;

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("diff --git ") {
            // flush pending hunk
            if hunk {
                if in_lockfile && body > LOCKFILE_MIN_BODY_LINES as i32 {
                    out.push(format!(
                        "... (lockfile: +{} −{} lines elided)",
                        added, removed
                    ));
                    changed = true;
                } else {
                    for k in &lines[hunk_start..i] {
                        out.push(k.to_string());
                    }
                }
                hunk = false;
            }
            out.push(line.to_string());
            if let Some(m) = re_diff_file_path().captures(line) {
                in_lockfile = is_lockfile_path(m.get(2).map_or("", |m| m.as_str()));
            }
            i += 1;
        } else if re_hunk_header().is_match(line) {
            if hunk {
                if in_lockfile && body > LOCKFILE_MIN_BODY_LINES as i32 {
                    out.push(format!(
                        "... (lockfile: +{} −{} lines elided)",
                        added, removed
                    ));
                    changed = true;
                } else {
                    for k in &lines[hunk_start..i] {
                        out.push(k.to_string());
                    }
                }
            }
            hunk = true;
            hunk_start = i;
            added = 0;
            removed = 0;
            body = 0;
            i += 1;
        } else if hunk && line.starts_with('\\') {
            i += 1;
        } else if hunk
            && (line.is_empty()
                || line.as_bytes()[0] == b'+'
                || line.as_bytes()[0] == b'-'
                || line.as_bytes()[0] == b' ')
        {
            body += 1;
            if !line.is_empty() {
                if line.as_bytes()[0] == b'+' {
                    added += 1;
                } else if line.as_bytes()[0] == b'-' {
                    removed += 1;
                }
            }
            i += 1;
        } else {
            if hunk {
                if in_lockfile && body > LOCKFILE_MIN_BODY_LINES as i32 {
                    out.push(format!(
                        "... (lockfile: +{} −{} lines elided)",
                        added, removed
                    ));
                    changed = true;
                } else {
                    for k in &lines[hunk_start..i] {
                        out.push(k.to_string());
                    }
                }
                hunk = false;
            }
            out.push(line.to_string());
            i += 1;
        }
    }
    // flush final hunk
    if hunk {
        if in_lockfile && body > LOCKFILE_MIN_BODY_LINES as i32 {
            out.push(format!(
                "... (lockfile: +{} −{} lines elided)",
                added, removed
            ));
            changed = true;
        } else {
            for k in &lines[hunk_start..lines.len()] {
                out.push(k.to_string());
            }
        }
    }
    if !changed {
        return None;
    }
    let joined = out.join("\n");
    if joined.len() >= s.len() {
        return None;
    }
    Some(joined)
}
