//! npm/pnpm/yarn/bun ls listing compression.
//! Port of `internal/tokensaver/npm_ls.go`.

const NPM_LS_MIN_LINES: usize = 200;
const NPM_LS_KEPT_DEPTH: usize = 2;

crate::lazy_re! {
    re_npm_ls_problem: &str = r"(?i)unmet dependency|\binvalid\b|\bextraneous\b|\bmissing\b|\bdeduped\b",
}

/// npmLsDepth reports the tree depth of a listing line and the text after glyphs.
fn npm_ls_depth(line: &str) -> (usize, String) {
    let mut depth = 0usize;
    let mut i = 0;
    let bytes = line.as_bytes();
    while i < bytes.len() {
        let (r, size) = match std::str::from_utf8(&bytes[i..]) {
            Ok(rest) => {
                let ch = rest.chars().next().unwrap_or('\0');
                (ch, ch.len_utf8())
            }
            Err(_) => (' ', 1),
        };
        match r {
            '│' | '├' | '└' => depth += 1,
            '─' | '┬' | '┆' | '┝' | '━' | ' ' | '\t' => {}
            _ => return (depth, line[i..].trim().to_string()),
        }
        i += size;
    }
    (depth, String::new())
}

fn is_npm_ls_problem_line(name: &str) -> bool {
    if name.contains("npm ERR!") || name.contains("ERR_") || name.starts_with("error ") {
        return true;
    }
    re_npm_ls_problem().is_match(name)
}

/// collapseNpmLs elides deep healthy subtrees of an npm listing.
pub fn collapse_npm_ls(s: &str) -> Option<String> {
    let lines: Vec<&str> = s.split('\n').collect();
    if lines.len() < NPM_LS_MIN_LINES {
        return None;
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut ancestor = String::new();
    let mut pending = 0usize;
    let mut changed = false;

    let flush =
        |out: &mut Vec<String>, pending: &mut usize, ancestor: &mut String, changed: &mut bool| {
            if *pending > 0 {
                let anc = if ancestor.is_empty() {
                    "the tree"
                } else {
                    ancestor.as_str()
                };
                out.push(format!(
                    "... ({} deeper levels elided under {})",
                    pending, anc
                ));
                *pending = 0;
                *changed = true;
            }
        };

    for line in &lines {
        let (depth, name) = npm_ls_depth(line);
        match depth {
            d if d <= NPM_LS_KEPT_DEPTH => {
                flush(&mut out, &mut pending, &mut ancestor, &mut changed);
                out.push(line.to_string());
                if d > 0 && !name.is_empty() {
                    ancestor = name;
                }
            }
            _ if is_npm_ls_problem_line(&name) => {
                flush(&mut out, &mut pending, &mut ancestor, &mut changed);
                out.push(line.to_string());
            }
            _ => {
                pending += 1;
            }
        }
    }
    flush(&mut out, &mut pending, &mut ancestor, &mut changed);
    if !changed {
        return None;
    }
    let joined = out.join("\n");
    if joined.len() >= s.len() {
        return None;
    }
    Some(joined)
}
