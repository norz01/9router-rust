//! The Rust port of `internal/changelogfrag`.
//!
//! Assembles the changelog the dashboard renders from a released
//! `CHANGELOG.md` plus the per-PR fragments in `.changes/`. Every pull request
//! writes its own fragment file, so two concurrent PRs never share a line and
//! cannot conflict (this repo merges through GitHub's web merge button, which
//! ignores merge drivers entirely).
//!
//! `Assemble` is the live rendering used by the dashboard; `Merge` and
//! `ApplyMerge` fold pending fragments into `CHANGELOG.md` at release time.
//! `ApplyMerge` is the only function that writes `CHANGELOG.md`, which is what
//! keeps that file out of every concurrent PR diff.

use std::fs;
use std::path::Path;

/// Result is the assembled changelog plus the fragments that went into it.
#[derive(Debug, Clone, Default)]
pub struct AssembleResult {
    /// Markdown is CHANGELOG.md with the fragments spliced into the
    /// `[Unreleased]` section, ready to hand to the dashboard.
    pub markdown: String,
    /// Fragments lists the fragment file names, in the order they were spliced.
    pub fragments: Vec<String>,
    /// Err is set only when nothing could be read at all, so a caller can fall
    /// back to the remote copy. A partial read is not an error.
    pub err: Option<String>,
}

#[derive(Debug, Clone)]
struct Fragment {
    name: String,
    body: String,
}

pub const DIR: &str = ".changes";
pub const MAIN_FILE: &str = "CHANGELOG.md";
pub const UNRELEASED_HEADING: &str = "## [Unreleased]";
pub const FILE_SUFFIX: &str = ".md";

/// Assemble reads the released changelog and the pending fragments under root,
/// and returns whatever it could read.
pub fn assemble(root: &str) -> AssembleResult {
    let frags = read_fragments(root);
    let names: Vec<String> = frags.iter().map(|f| f.name.clone()).collect();
    let bodies: Vec<String> = frags.iter().map(|f| f.body.clone()).collect();

    let main_path = Path::new(root).join(MAIN_FILE);
    let main = fs::read_to_string(&main_path).unwrap_or_default();

    if !main.trim().is_empty() {
        return AssembleResult {
            markdown: splice(&main, &bodies),
            fragments: names,
            err: None,
        };
    }
    if !bodies.is_empty() {
        return AssembleResult {
            markdown: splice("", &bodies),
            fragments: names,
            err: None,
        };
    }
    AssembleResult {
        markdown: String::new(),
        fragments: names,
        err: Some("changelogfrag: no changelog or fragments found".to_string()),
    }
}

/// read_fragments loads every fragment, newest first.
fn read_fragments(root: &str) -> Vec<Fragment> {
    let dir = Path::new(root).join(DIR);
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };

    let mut collected: Vec<Fragment> = Vec::new();
    for e in entries.flatten() {
        if !is_fragment(&e) {
            continue;
        }
        let path = dir.join(e.file_name());
        let data = match fs::read_to_string(&path) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let body = data.trim().to_string();
        if body.is_empty() {
            continue;
        }
        collected.push(Fragment {
            name: e.file_name().to_string_lossy().to_string(),
            body,
        });
    }

    // Descending: higher PR number was written later; changelog is read newest-first.
    collected.sort_by(|a, b| natural_cmp(&b.name, &a.name));
    collected
}

/// is_fragment reports whether a directory entry is a changelog entry.
fn is_fragment(e: &std::fs::DirEntry) -> bool {
    if e.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
        return false;
    }
    let name = e.file_name().to_string_lossy().to_string();
    if !name.ends_with(FILE_SUFFIX) {
        return false;
    }
    let stem = name.trim_end_matches(FILE_SUFFIX);
    !stem.eq_ignore_ascii_case("README")
}

/// natural_cmp compares two fragment names by digit runs as numbers.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let a_bytes = a.as_bytes();
    let b_bytes = b.as_bytes();
    let mut ai = 0usize;
    let mut bi = 0usize;

    while ai < a_bytes.len() && bi < b_bytes.len() {
        let a_digit = is_digit(a_bytes[ai]);
        let b_digit = is_digit(b_bytes[bi]);
        if a_digit && b_digit {
            let a_start = ai;
            let b_start = bi;
            while ai < a_bytes.len() && is_digit(a_bytes[ai]) {
                ai += 1;
            }
            while bi < b_bytes.len() && is_digit(b_bytes[bi]) {
                bi += 1;
            }
            let a_num: Vec<u8> = a_bytes[a_start..ai]
                .iter()
                .skip_while(|&&c| c == b'0')
                .copied()
                .collect();
            let b_num: Vec<u8> = b_bytes[b_start..bi]
                .iter()
                .skip_while(|&&c| c == b'0')
                .copied()
                .collect();
            match a_num.len().cmp(&b_num.len()) {
                std::cmp::Ordering::Equal => {}
                other => return other,
            }
            for (&ac, &bc) in a_num.iter().zip(b_num.iter()) {
                match ac.cmp(&bc) {
                    std::cmp::Ordering::Equal => {}
                    other => return other,
                }
            }
            continue;
        }
        if a_bytes[ai] != b_bytes[bi] {
            return a_bytes[ai].cmp(&b_bytes[bi]);
        }
        ai += 1;
        bi += 1;
    }
    (a_bytes.len() - ai).cmp(&(b_bytes.len() - bi))
}

fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

/// splice inserts the fragments directly beneath the `[Unreleased]` heading.
fn splice(changelog: &str, frags: &[String]) -> String {
    if frags.is_empty() {
        return changelog.to_string();
    }

    let block = format!("{}\n\n{}\n", UNRELEASED_HEADING, frags.join("\n\n"));

    match changelog.find(UNRELEASED_HEADING) {
        Some(at) => {
            let insert = at + UNRELEASED_HEADING.len();
            let rest = &changelog[insert..];
            let rest = if rest.starts_with('\n') {
                rest.to_string()
            } else {
                format!("\n{}", rest)
            };
            format!("{}\n\n{}{}", &changelog[..insert], frags.join("\n\n"), rest)
        }
        None => {
            format!("{}\n{}", block, changelog.trim_start_matches('\n'))
        }
    }
}

/// Merge returns CHANGELOG.md with every pending fragment filed under a new
/// `## [<tag>] - <date>` heading, placed above the current topmost release and
/// below the file title.
//
// `now` is a `std::time::SystemTime` mirroring Go's `time.Time`; it is formatted
/// as `YYYY-MM-DD` (Go layout `2006-01-02`).
pub fn merge(
    root: &str,
    tag: &str,
    now: std::time::SystemTime,
) -> std::result::Result<String, String> {
    let tag = tag.trim();
    if tag.is_empty() {
        return Err("changelogfrag: tag is required".to_string());
    }
    if tag.contains(['[', ']']) {
        return Err(format!("changelogfrag: tag {tag:?} contains a bracket"));
    }

    let frags = read_fragments(root);
    if frags.is_empty() {
        return Err("changelogfrag: no fragments to merge".to_string());
    }

    let main_path = Path::new(root).join(MAIN_FILE);
    let current = fs::read_to_string(&main_path);

    let mut bodies: Vec<String> = frags.iter().map(|f| f.body.clone()).collect();
    if let Ok(content) = &current {
        if let Some(unreleased) = unreleased_body(content) {
            bodies.push(unreleased);
        }
    }

    let date = format_time(now);
    let release = format!("## [{tag}] - {date}\n\n{}", bodies.join("\n\n"));

    match current {
        Err(_) => {
            // A first release has no CHANGELOG.md yet; the fragments become it.
            Ok(format!("# Changelog\n\n{release}\n"))
        }
        Ok(content) => Ok(insert_release(&content, &release)),
    }
}

/// ApplyMerge writes the merged changelog and removes the fragments it consumed.
pub fn apply_merge(
    root: &str,
    tag: &str,
    now: std::time::SystemTime,
) -> std::result::Result<(), String> {
    let merged = merge(root, tag, now)?;

    let main = Path::new(root).join(MAIN_FILE);
    fs::write(&main, merged.as_bytes())
        .map_err(|e| format!("changelogfrag.ApplyMerge: write {}: {e}", main.display()))?;

    let frags = read_fragments(root);
    for f in &frags {
        let path = Path::new(root).join(DIR).join(&f.name);
        fs::remove_file(&path)
            .map_err(|e| format!("changelogfrag.ApplyMerge: remove {}: {e}", path.display()))?;
    }
    Ok(())
}

/// insert_release places a version section above the topmost existing one.
fn insert_release(changelog: &str, release: &str) -> String {
    let at = unreleased_heading_index(changelog);
    if at < 0 {
        if let Some((end, _)) = title_end(changelog) {
            return format!(
                "{}\n\n{}\n\n{}",
                changelog[..end].trim_end_matches('\n'),
                release,
                changelog[end..].trim_start_matches('\n')
            );
        }
        return format!("{release}\n\n{}", changelog.trim_start_matches('\n'));
    }

    let at = at as usize;
    let rest = &changelog[at + UNRELEASED_HEADING.len()..];
    let next = rest.find("\n## ");
    match next {
        Some(n) => {
            let boundary = at + UNRELEASED_HEADING.len() + n + 1;
            format!("{}{release}\n\n{}", &changelog[..at], &changelog[boundary..])
        }
        None => {
            format!("{}{release}\n", changelog[..at].trim_end_matches('\n'))
        }
    }
}

/// unreleased_body returns the text currently under `[Unreleased]`.
fn unreleased_body(changelog: &str) -> Option<String> {
    let at = unreleased_heading_index(changelog);
    if at < 0 {
        return None;
    }
    let at = at as usize;
    let rest = &changelog[at + UNRELEASED_HEADING.len()..];
    let rest = match rest.find("\n## ") {
        Some(n) => &rest[..n],
        None => rest,
    };
    let body = rest.trim();
    if body.is_empty() {
        None
    } else {
        Some(body.to_string())
    }
}

/// unreleased_heading_index returns the offset of the `## [Unreleased]` heading line.
fn unreleased_heading_index(changelog: &str) -> isize {
    let mut offset: usize = 0;
    for line in changelog.split_inclusive('\n') {
        if line.trim_end_matches(&['\r', '\n', ' ', '\t'][..]) == UNRELEASED_HEADING {
            return offset as isize;
        }
        offset += line.len();
    }
    -1
}

/// title_end reports the offset just past the changelog's H1 title.
fn title_end(changelog: &str) -> Option<(usize, usize)> {
    let rest = changelog.trim_start_matches('\n');
    let start_offset = changelog.len() - rest.len();
    let (line, line_len) = match rest.find('\n') {
        Some(at) => (&rest[..at], at + 1),
        None => (rest, rest.len()),
    };
    if !line.starts_with("# ") {
        return None;
    }
    Some((start_offset + line_len, start_offset))
}

/// format_time formats a SystemTime as `YYYY-MM-DD` (Go layout `2006-01-02`).
fn format_time(now: std::time::SystemTime) -> String {
    let dur = now.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs();
    let days = secs / 86400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    static TEST_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn write_frag(dir: &Path, name: &str, body: &str) {
        fs::create_dir_all(dir.join(DIR)).ok();
        let p = dir.join(DIR).join(name);
        fs::write(&p, body).ok();
    }

    fn write_main(dir: &Path, content: &str) {
        fs::write(dir.join(MAIN_FILE), content).ok();
    }

    fn tempfile_dir() -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("changelogfrag-rs-test-{pid}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn assemble_merges_fragments_newest_first() {
        let dir = tempfile_dir();
        write_main(&dir, "# Changelog\n\n## [v1.0]\n\nold\n");
        write_frag(&dir, "219-a.md", "### A\nbullet\n");
        write_frag(&dir, "88-b.md", "### B\nbullet\n");

        let r = assemble(dir.to_str().unwrap());
        assert!(r.err.is_none());
        assert_eq!(r.fragments, vec!["219-a.md", "88-b.md"]);
        // 219's fragment body should appear above 88's (newest first).
        let pos_a = r.markdown.find("### A").unwrap();
        let pos_b = r.markdown.find("### B").unwrap();
        assert!(pos_a < pos_b);
    }

    #[test]
    fn assemble_no_unreleased_prepends() {
        let dir = tempfile_dir();
        write_main(&dir, "# Changelog\n\n## [v1.0]\n\nold\n");
        write_frag(&dir, "5-x.md", "body\n");

        let r = assemble(dir.to_str().unwrap());
        assert!(r.markdown.starts_with("## [Unreleased]"));
        assert!(r.markdown.contains("body"));
    }

    #[test]
    fn read_fragments_skips_readme() {
        let dir = tempfile_dir();
        fs::create_dir_all(dir.join(DIR)).ok();
        fs::write(dir.join(DIR).join("README.md"), "instructions\n").ok();
        write_frag(&dir, "1-a.md", "body\n");

        let frags = read_fragments(dir.to_str().unwrap());
        assert_eq!(frags.len(), 1);
        assert_eq!(frags[0].name, "1-a.md");
    }

    #[test]
    fn natural_less_puts_three_digit_before_two() {
        assert!(natural_cmp("88-b", "1000-a") == std::cmp::Ordering::Less);
        assert!(natural_cmp("1000-a", "88-b") == std::cmp::Ordering::Greater);
        assert!(natural_cmp("2-a", "10-b") == std::cmp::Ordering::Less);
    }

    #[test]
    fn splice_joins_with_blank_lines() {
        let changelog = "# Changelog\n\n## [Unreleased]\n\nold\n";
        let frags = vec!["frag1".to_string(), "frag2".to_string()];
        let out = splice(changelog, &frags);
        assert!(out.contains("frag1\n\nfrag2"));
    }

    #[test]
    fn merge_requires_tag() {
        let dir = tempfile_dir();
        let res = merge(dir.to_str().unwrap(), "", std::time::UNIX_EPOCH);
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("tag is required"));
    }

    #[test]
    fn merge_rejects_brackets() {
        let dir = tempfile_dir();
        let res = merge(dir.to_str().unwrap(), "v[1]", std::time::UNIX_EPOCH);
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("bracket"));
    }

    #[test]
    fn merge_no_fragments_errors() {
        let dir = tempfile_dir();
        let res = merge(dir.to_str().unwrap(), "v1.0", std::time::UNIX_EPOCH);
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("no fragments to merge"));
    }

    #[test]
    fn merge_first_release_creates_title() {
        let dir = tempfile_dir();
        write_frag(&dir, "1-a.md", "body\n");
        let res = merge(dir.to_str().unwrap(), "v1.0", std::time::UNIX_EPOCH);
        assert!(res.is_ok());
        let out = res.unwrap();
        assert!(out.starts_with("# Changelog\n\n## [v1.0] - 1970-01-01\n\nbody\n"));
    }

    #[test]
    fn format_time_unix_epoch() {
        assert_eq!(format_time(std::time::UNIX_EPOCH), "1970-01-01");
    }

    #[test]
    fn is_digit_works() {
        assert!(is_digit(b'0'));
        assert!(is_digit(b'9'));
        assert!(!is_digit(b'a'));
    }
}
