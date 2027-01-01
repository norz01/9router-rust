//! The Rust port of `internal/changelogfrag/`: `Result`, `Fragment`,
//! `Assemble`, `Merge` and `ApplyMerge`.

use std::cmp::Ordering;
use std::fs;
use std::path::Path;
use std::result::Result as StdResult;
use std::time::SystemTime;

pub const DIR: &str = ".changes";
pub const MAIN_FILE: &str = "CHANGELOG.md";
pub const FILE_SUFFIX: &str = ".md";
pub const UNRELEASED_HEADING: &str = "## [Unreleased]";

// Result is the assembled changelog plus the fragments that went into it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Result {
    // Markdown is CHANGELOG.md with the fragments spliced into the
    // `[Unreleased]` section, ready to hand to the dashboard.
    pub markdown: String,
    // Fragments lists the fragment file names, in the order they were spliced.
    pub fragments: Vec<String>,
    // Err is set only when nothing could be read at all, so a caller can fall
    // back to the remote copy. A partial read is not an error: a changelog
    // missing one pending entry still beats failing the whole modal.
    pub err: Option<String>,
}

impl Result {
    pub fn is_err(&self) -> bool {
        self.err.is_some()
    }
}

// Fragment is one pending changelog entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fragment {
    pub name: String,
    pub body: String,
}

/// Assembles the released changelog and the pending fragments under `root`,
/// returning whatever could be read.
pub fn assemble(root: &str) -> Result {
    let frags = read_fragments(root);
    let names: Vec<String> = frags.iter().map(|f| f.name.clone()).collect();
    let bodies: Vec<String> = frags.iter().map(|f| f.body.clone()).collect();

    let main = fs::read_to_string(Path::new(root).join(MAIN_FILE)).unwrap_or_default();
    if !main.trim().is_empty() {
        return Result {
            markdown: splice(&main, &bodies),
            fragments: names,
            err: None,
        };
    }
    if !bodies.is_empty() {
        return Result {
            markdown: splice("", &bodies),
            fragments: names,
            err: None,
        };
    }
    Result {
        markdown: String::new(),
        fragments: names,
        err: Some("changelogfrag: no changelog or fragments found".to_string()),
    }
}

pub fn read_fragments(root: &str) -> Vec<Fragment> {
    let dir = match fs::read_dir(Path::new(root).join(DIR)) {
        Ok(rd) => rd,
        Err(_) => return Vec::new(),
    };

    let mut collected: Vec<Fragment> = Vec::new();
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !is_fragment(&name) {
            continue;
        }
        let path = Path::new(root).join(DIR).join(&name);
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let body = String::from_utf8_lossy(&data).trim().to_string();
        if body.is_empty() {
            continue;
        }
        collected.push(Fragment { name, body });
    }

    // Descending, because a higher PR number was written later and the
    // changelog has always been read newest-first: 219 goes above 217.
    collected.sort_by(|a, b| natural_ord(&b.name, &a.name));
    collected
}

pub fn is_fragment(name: &str) -> bool {
    if !name.ends_with(FILE_SUFFIX) {
        return false;
    }
    let stem = &name[..name.len() - FILE_SUFFIX.len()];
    !stem.eq_ignore_ascii_case("README")
}

fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

// natural_ord orders fragment names by their embedded PR number numerically,
// so "1000-big.md" sorts above "88-small.md" ('1' < '8' lexicographically
// would silently reorder shipped work).
fn natural_ord(a: &str, b: &str) -> Ordering {
    let mut ai = 0;
    let mut bi = 0;
    let a_bytes = a.as_bytes();
    let b_bytes = b.as_bytes();
    while ai < a.len() && bi < b.len() {
        let a_digit = is_digit(a_bytes[ai]);
        let b_digit = is_digit(b_bytes[bi]);
        if a_digit && b_digit {
            let a_start = ai;
            let b_start = bi;
            while ai < a.len() && is_digit(a_bytes[ai]) {
                ai += 1;
            }
            while bi < b.len() && is_digit(b_bytes[bi]) {
                bi += 1;
            }
            let mut a_num = &a[a_start..ai];
            let mut b_num = &b[b_start..bi];
            a_num = a_num.trim_start_matches('0');
            b_num = b_num.trim_start_matches('0');
            if a_num.len() != b_num.len() {
                return a_num.len().cmp(&b_num.len());
            }
            if a_num != b_num {
                return a_num.cmp(b_num);
            }
            continue;
        }
        if a_bytes[ai] != b_bytes[bi] {
            return a_bytes[ai].cmp(&b_bytes[bi]);
        }
        ai += 1;
        bi += 1;
    }
    (a.len() - ai).cmp(&(b.len() - bi))
}

/// splice inserts `frags` (blank-line separated) into `changelog`'s
/// `[Unreleased]` section, or prepends a new section when the heading is
/// absent.
fn splice(changelog: &str, frags: &[String]) -> String {
    if frags.is_empty() {
        return changelog.to_string();
    }
    let join = frags.join("\n\n");

    match changelog.find(UNRELEASED_HEADING) {
        Some(at) => {
            let insert = at + UNRELEASED_HEADING.len();
            let mut rest = changelog[insert..].to_string();
            if !rest.starts_with('\n') {
                rest.insert(0, '\n');
            }
            format!(
                "{changelog_prefix}\n\n{join}\n{rest}",
                changelog_prefix = &changelog[..insert]
            )
        }
        None => {
            let block = format!("{UNRELEASED_HEADING}\n\n{join}\n");
            format!("{block}\n{}", changelog.trim_start_matches('\n'))
        }
    }
}

/// Merge returns CHANGELOG.md with every pending fragment filed under a new
/// `## [<tag>] - <date>` heading.
pub fn merge(root: &str, tag: &str, now: SystemTime) -> std::result::Result<String, String> {
    if tag.trim().is_empty() {
        return Err("changelogfrag: tag is required".to_string());
    }
    if tag.contains('[') || tag.contains(']') {
        return Err(format!("changelogfrag: tag {tag:?} contains a bracket"));
    }

    let frags = read_fragments(root);
    if frags.is_empty() {
        return Err("changelogfrag: no fragments to merge".to_string());
    }

    let current = fs::read_to_string(Path::new(root).join(MAIN_FILE));

    let mut bodies: Vec<String> = Vec::with_capacity(frags.len() + 1);
    // Fragments first: they are the newer work. The pre-split `[Unreleased]`
    // body is older, so it lands underneath.
    for f in &frags {
        bodies.push(f.body.clone());
    }
    if let Some(unreleased) = current
        .as_ref()
        .ok()
        .and_then(|c| unreleased_body(c.as_str()))
    {
        bodies.push(unreleased);
    }

    let dt: chrono::DateTime<chrono::Utc> = now.into();
    let release = format!(
        "## [{tag}] - {}\n\n{}",
        dt.format("%Y-%m-%d"),
        bodies.join("\n\n")
    );

    let current = match current {
        Ok(c) => c,
        Err(_) => return Ok(format!("# Changelog\n\n{release}\n")),
    };
    Ok(insert_release(&current, &release))
}

/// ApplyMerge writes the merged changelog and removes the fragments it
/// consumed.
pub fn apply_merge(root: &str, tag: &str, now: SystemTime) -> StdResult<(), String> {
    let merged = merge(root, tag, now)?;

    let main = Path::new(root).join(MAIN_FILE);
    fs::write(&main, merged.as_bytes())
        .map_err(|e| format!("changelogfrag.ApplyMerge: write {}: {e}", main.display()))?;

    for f in read_fragments(root) {
        let path = Path::new(root).join(DIR).join(&f.name);
        fs::remove_file(&path)
            .map_err(|e| format!("changelogfrag.ApplyMerge: remove {path:?}: {e}"))?;
    }
    Ok(())
}

fn insert_release(changelog: &str, release: &str) -> String {
    let Some(at) = unreleased_heading_index(changelog) else {
        if let Some(end) = title_end(changelog) {
            let head = changelog[..end].trim_end_matches(['\n', '\r', ' ', '\t']);
            let tail = changelog[end..].trim_start_matches('\n');
            return format!("{head}\n\n{release}\n\n{tail}");
        }
        return format!("{release}\n\n{}", changelog.trim_start_matches('\n'));
    };

    let rest = &changelog[at..];
    let tail = &rest[UNRELEASED_HEADING.len()..];
    if let Some(next) = tail.find("\n## ") {
        let boundary = at + UNRELEASED_HEADING.len() + next + 1;
        return format!(
            "{}{release}\n\n{}",
            &changelog[..at],
            &changelog[boundary..]
        );
    }
    let head = changelog[..at].trim_end_matches(['\n', '\r', ' ', '\t']);
    format!("{head}\n\n{release}\n")
}

fn unreleased_body(changelog: &str) -> Option<String> {
    let at = unreleased_heading_index(changelog)?;

    let mut rest = &changelog[at + UNRELEASED_HEADING.len()..];
    if let Some(next) = rest.find("\n## ") {
        rest = &rest[..next];
    }
    let body = rest.trim();
    (!body.is_empty()).then_some(body.to_string())
}

fn unreleased_heading_index(changelog: &str) -> Option<usize> {
    let mut offset = 0;
    for line in changelog.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n', ' ', '\t']) == UNRELEASED_HEADING {
            return Some(offset);
        }
        offset += line.len();
    }
    None
}

fn title_end(changelog: &str) -> Option<usize> {
    let rest = changelog.trim_start_matches('\n');
    let (line, offset) = match rest.find('\n') {
        Some(at) => (&rest[..at], changelog.len() - rest.len() + at + 1),
        None => (rest, changelog.len()),
    };
    if !line.starts_with("# ") {
        return None;
    }
    Some(offset)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::UNIX_EPOCH;

    use super::*;

    const RELEASED: &str =
        "# Changelog\n\n## [Unreleased]\n\n## [v1.9.9] - 2026-10-01\n\n- initial\n";

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn new_repo(files: &[(&str, &str)]) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("changelogfrag-rs-test-{n}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create test root");
        for (path, body) in files {
            let full = root.join(Path::new(path));
            if path.ends_with('/') && body.is_empty() {
                // A trailing slash with an empty body means "create this
                // directory" (mirrors the upstream fixture intent of an
                // unreadable fragments directory).
                fs::create_dir_all(&full).expect("mkdir fixture dir");
                continue;
            }
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("mkdir parent");
            }
            fs::write(full, body).expect("write fixture");
        }
        root
    }

    fn merge_time() -> SystemTime {
        // 2026-10-09T00:00:00Z
        UNIX_EPOCH + std::time::Duration::from_secs(1_791_504_000)
    }

    fn assert_order(got: &str, want: &[&str]) {
        let mut at: isize = -1;
        for part in want {
            let next = got[at.max(0) as usize..].find(*part);
            let Some(next) = next else {
                panic!("missing {part:?} after offset {at} in:\n{got}");
            };
            at = at.max(0) + next as isize + 1;
        }
    }

    #[test]
    fn assemble_test() {
        let cases = [
            (
                "fragments appear newest-first inside [Unreleased]",
                &[
                    ("CHANGELOG.md", RELEASED),
                    (".changes/217-policy.md", "### policy fix"),
                    (".changes/219-chat.md", "### chat fix"),
                ] as &[(&str, &str)],
                &[
                    "### chat fix",
                    "### policy fix",
                    "## [v1.9.9] - 2026-10-01",
                    "- initial",
                ] as &[&str],
                &[] as &[&str],
                false,
            ),
            (
                "PR numbers order numerically, not lexicographically",
                &[
                    ("CHANGELOG.md", RELEASED),
                    (".changes/88-small.md", "### entry 88"),
                    (".changes/1000-big.md", "### entry 1000"),
                    (".changes/219-mid.md", "### entry 219"),
                ],
                &["### entry 1000", "### entry 219", "### entry 88"],
                &[],
                false,
            ),
            (
                "a changelog with no fragments is served unchanged",
                &[("CHANGELOG.md", RELEASED)],
                &["## [Unreleased]", "## [v1.9.9] - 2026-10-01", "- initial"],
                &[],
                false,
            ),
            (
                "a changelog with no [Unreleased] section still shows fragments",
                &[
                    (
                        "CHANGELOG.md",
                        "# Changelog\n\n## [v1.9.9] - 2026-10-01\n\n- initial\n",
                    ),
                    (".changes/219-chat.md", "### chat fix"),
                ],
                &[
                    "## [Unreleased]",
                    "### chat fix",
                    "## [v1.9.9] - 2026-10-01",
                ],
                &[],
                false,
            ),
            (
                "fragments alone are enough to serve the dashboard",
                &[(".changes/219-chat.md", "### chat fix")],
                &["## [Unreleased]", "### chat fix"],
                &[],
                false,
            ),
            (
                "non-markdown files and empty fragments are ignored",
                &[
                    ("CHANGELOG.md", RELEASED),
                    (".changes/219-chat.md", "### chat fix"),
                    (".changes/NOTES.txt", "scratch note, not a changelog entry"),
                    (".changes/220-blank.md", "\n\n   \n"),
                    (".changes/archive/old.md", "### archived draft"),
                ],
                &["### chat fix"],
                &[],
                false,
            ),
            (
                "the directory README is not rendered as an entry",
                &[
                    ("CHANGELOG.md", RELEASED),
                    (
                        ".changes/README.md",
                        "# Changelog fragments\n\nHow to write one.",
                    ),
                    (".changes/219-chat.md", "### chat fix"),
                ],
                &["### chat fix"],
                &["How to write one."],
                false,
            ),
            (
                "nothing at all reports an error so the caller falls back to remote",
                &[],
                &[],
                &[],
                true,
            ),
            (
                "a missing changelog with unreadable fragments still errors",
                &[(".changes/", "")],
                &[],
                &[],
                true,
            ),
        ];

        for (name, files, want_parts, absent, want_err) in cases {
            let got = assemble(new_repo(files).to_str().unwrap());
            if got.is_err() != want_err {
                panic!(
                    "Assemble {name:?}: err = {:?}, want_err {want_err}",
                    got.err
                );
            }
            if want_err {
                continue;
            }
            // Order is the contract, so assert on position, not on presence.
            let mut at: isize = -1;
            for part in want_parts {
                let next = got.markdown[at.max(0) as usize..].find(*part);
                let Some(next) = next else {
                    panic!("missing {part:?} after offset {at} in:\n{}", got.markdown);
                };
                at += (next + 1) as isize;
            }
            for unwanted in absent
                .iter()
                .copied()
                .chain(std::iter::once("scratch note"))
            {
                if got.markdown.contains(unwanted) {
                    panic!("{unwanted:?} was rendered into the changelog");
                }
            }
        }
    }

    #[test]
    fn assemble_reports_fragment_names() {
        let root = new_repo(&[
            ("CHANGELOG.md", RELEASED),
            (".changes/217-policy.md", "### policy fix"),
            (".changes/219-chat.md", "### chat fix"),
        ]);
        let got = assemble(root.to_str().unwrap());

        let want = ["219-chat.md", "217-policy.md"];
        assert_eq!(
            got.fragments.len(),
            want.len(),
            "Fragments = {:?}, want {:?}",
            got.fragments,
            want
        );
        for (i, want_name) in want.iter().enumerate() {
            assert_eq!(
                got.fragments[i], *want_name,
                "Fragments[{i}] = {:?}, want {:?}",
                got.fragments[i], want_name
            );
        }
    }

    #[test]
    fn assemble_keeps_released_section_heading_intact() {
        let root = new_repo(&[
            ("CHANGELOG.md", RELEASED),
            (".changes/219-chat.md", "### chat fix"),
        ]);
        let got = assemble(root.to_str().unwrap());

        let count = got.markdown.matches("## [v1.9.9] - 2026-10-01").count();
        assert_eq!(
            count, 1,
            "released heading is not intact once, got:\n{}",
            got.markdown
        );
        let chat = got.markdown.find("### chat fix").expect("chat fix present");
        let released = got
            .markdown
            .find("## [v1.9.9]")
            .expect("released heading present");
        assert!(
            chat < released,
            "fragment was placed after the released section, got:\n{}",
            got.markdown
        );
    }

    #[test]
    fn assemble_separates_fragments_with_blank_line() {
        let root = new_repo(&[
            ("CHANGELOG.md", RELEASED),
            (".changes/219-chat.md", "### chat fix\n\n- detail\n"),
            (".changes/217-x.md", "### policy fix\n\n- detail\n"),
        ]);
        let got = assemble(root.to_str().unwrap());

        assert!(
            !got.markdown.contains("- detail\n### "),
            "fragments are not blank-line separated, a heading would be parsed as list continuation:\n{}",
            got.markdown
        );
        for body in ["### chat fix", "### policy fix"] {
            let at = got.markdown.find(body).expect("missing body in markdown");
            assert!(
                got.markdown.as_bytes()[at - 1] == b'\n'
                    && (at == 1 || got.markdown.as_bytes()[at - 2] == b'\n'),
                "{} is not preceded by a blank line:\n{}",
                body,
                got.markdown
            );
        }
    }

    #[test]
    fn repo_fragments_are_not_duplicated() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.changes");
        let entries = fs::read_dir(&root).expect("read {root:?}");
        let mut seen: HashMap<String, String> = HashMap::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !is_fragment(&name) {
                continue;
            }
            let data = fs::read(root.join(&name)).expect("read {name}");
            let body = String::from_utf8_lossy(&data).trim().to_string();
            if body.is_empty() {
                continue;
            }
            if let Some(first) = seen.get(&body) {
                panic!(
                    "duplicate changelog fragment: {first} and {name} carry the same entry; the dashboard renders it twice and the release notes repeat it. Keep the one named after its own PR number and delete the other."
                );
            }
            seen.insert(body, name);
        }
    }

    #[test]
    fn merge_rejects_unusable_tag() {
        let tags = ["   ", "v1.9.11[1]", "v1.9.11]"];
        for tag in tags {
            let root = new_repo(&[
                ("CHANGELOG.md", RELEASED),
                (".changes/219-chat.md", "### chat fix"),
            ]);
            assert!(
                merge(root.to_str().unwrap(), tag, merge_time()).is_err(),
                "Merge({tag:?}) succeeded, want error"
            );
        }
    }

    #[test]
    fn merge_test() {
        let frags = &[
            ("CHANGELOG.md", RELEASED),
            (".changes/219-chat.md", "### chat fix"),
            (".changes/217-x.md", "### policy fix"),
        ];

        // files the fragments under the tag, newest first
        {
            let got = merge(new_repo(frags).to_str().unwrap(), "v1.9.11", merge_time()).unwrap();
            assert_order(
                &got,
                &[
                    "## [v1.9.11] - 2026-10-09",
                    "### chat fix",
                    "### policy fix",
                    "## [v1.9.9] - 2026-10-01",
                ],
            );
        }

        // drops the emptied [Unreleased] section
        {
            let got = merge(new_repo(frags).to_str().unwrap(), "v1.9.11", merge_time()).unwrap();
            assert!(
                !got.contains("## [Unreleased]"),
                "[Unreleased] survived the merge, leaving a section that is always empty:\n{got}"
            );
        }

        // creates the file when there is no changelog yet
        {
            let root = new_repo(&[(".changes/219-chat.md", "### chat fix")]);
            let got = merge(root.to_str().unwrap(), "v1.9.11", merge_time()).unwrap();
            assert!(
                got.starts_with("# Changelog\n"),
                "a first release must still produce a titled file, got:\n{got}"
            );
            assert_order(&got, &["## [v1.9.11] - 2026-10-09", "### chat fix"]);
        }

        // refuses to run with nothing pending
        {
            let root = new_repo(&[("CHANGELOG.md", RELEASED)]);
            assert!(
                merge(root.to_str().unwrap(), "v1.9.11", merge_time()).is_err(),
                "Merge with no fragments succeeded, want error"
            );
        }

        // two releases in a row keep the title and stay in order
        {
            let root = new_repo(frags);
            let first = merge(root.to_str().unwrap(), "v1.9.11", merge_time()).unwrap();
            fs::write(root.join(MAIN_FILE), &first).expect("write changelog");
            fs::remove_file(root.join(DIR).join("219-chat.md")).expect("remove fragment");

            let second = merge(root.to_str().unwrap(), "v1.9.12", merge_time()).unwrap();
            assert!(
                second.starts_with("# Changelog\n"),
                "the second release dropped the file title:\n{second}"
            );
            assert_order(
                &second,
                &[
                    "# Changelog",
                    "## [v1.9.12] - 2026-10-09",
                    "## [v1.9.11] - 2026-10-09",
                    "### policy fix",
                    "## [v1.9.9] - 2026-10-01",
                ],
            );
        }

        // entries already under [Unreleased] ship with the release
        {
            let root = new_repo(&[
                (
                    "CHANGELOG.md",
                    "# Changelog\n\n## [Unreleased]\n\n### pre-split fix\n\n- detail\n\n## [v1.9.9] - 2026-10-01\n\n- initial\n",
                ),
                (".changes/219-chat.md", "### chat fix"),
            ]);
            let got = merge(root.to_str().unwrap(), "v1.9.11", merge_time()).unwrap();
            assert_order(
                &got,
                &[
                    "## [v1.9.11] - 2026-10-09",
                    "### chat fix",
                    "### pre-split fix",
                    "## [v1.9.9] - 2026-10-01",
                ],
            );
        }

        // a quoted [Unreleased] mention is not a section
        {
            let root = new_repo(&[
                (
                    "CHANGELOG.md",
                    "# Changelog\n\n## [v1.9.9] - 2026-10-01\n\nEvery PR wrote under `## [Unreleased]` back then.\n",
                ),
                (".changes/219-chat.md", "### chat fix"),
            ]);
            let got = merge(root.to_str().unwrap(), "v1.9.11", merge_time()).unwrap();
            assert_order(
                &got,
                &[
                    "# Changelog",
                    "## [v1.9.11] - 2026-10-09",
                    "### chat fix",
                    "## [v1.9.9] - 2026-10-01",
                    "Every PR wrote under `## [Unreleased]` back then.",
                ],
            );
        }
    }

    #[test]
    fn apply_merge_writes_and_consumes() {
        // consumes the fragments it inlined
        {
            let root = new_repo(&[
                ("CHANGELOG.md", RELEASED),
                (".changes/219-chat.md", "### chat fix"),
            ]);
            apply_merge(root.to_str().unwrap(), "v1.9.11", merge_time()).expect("ApplyMerge");

            let entries = fs::read_dir(root.join(DIR)).expect("read .changes");
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !entry.file_type().expect("file type").is_dir() && name.ends_with(FILE_SUFFIX) {
                    panic!("fragment {name} survived the merge");
                }
            }

            let on_disk = fs::read_to_string(root.join(MAIN_FILE)).expect("read changelog");
            assert!(
                on_disk.contains("### chat fix"),
                "entry was not written to the changelog:\n{on_disk}"
            );
        }

        // leaves the changelog untouched when there is nothing to merge
        {
            let root = new_repo(&[("CHANGELOG.md", RELEASED)]);
            let before = fs::read_to_string(root.join(MAIN_FILE)).expect("read changelog");
            assert!(
                apply_merge(root.to_str().unwrap(), "v1.9.11", merge_time()).is_err(),
                "ApplyMerge with no fragments succeeded, want error"
            );
            let after = fs::read_to_string(root.join(MAIN_FILE)).expect("read changelog");
            assert_eq!(after, before, "a failed merge rewrote the changelog");
        }
    }
}
