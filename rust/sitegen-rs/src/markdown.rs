//! Markdown rendering and link rewriting.
//! Port of `tools/sitegen/main.go` markdown handling and `tools/sitegen/wiki_page.go`.

use pulldown_cmark::{Options, Parser, html};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// render_markdown renders a README file to HTML, rewriting relative links
/// and copying referenced images into out_dir.
pub fn render_markdown(
    readme_path: &str,
    out_dir: &str,
    repo: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    let src =
        std::fs::read_to_string(readme_path).map_err(|e| format!("read {}: {}", readme_path, e))?;

    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_SMART_PUNCTUATION);

    let parser = Parser::new_ext(&src, options);

    let mut images: HashMap<String, ()> = HashMap::new();
    let mut events: Vec<pulldown_cmark::Event<'_>> = Vec::new();

    for event in parser {
        match &event {
            pulldown_cmark::Event::Start(tag) => match tag {
                pulldown_cmark::Tag::Link(_, dest, _) => {
                    let dest_str = dest.to_string();
                    if !has_scheme(&dest_str)
                        && !dest_str.starts_with('/')
                        && !dest_str.starts_with('#')
                    {
                        events.push(pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link(
                            pulldown_cmark::LinkType::Inline,
                            pulldown_cmark::CowStr::from(blob_url(repo, &dest_str)),
                            pulldown_cmark::CowStr::from(""),
                        )));
                        continue;
                    }
                    events.push(event);
                }
                pulldown_cmark::Tag::Image(_, dest, _) => {
                    let dest_str = dest.to_string();
                    if !has_scheme(&dest_str) && !dest_str.starts_with('/') {
                        images.insert(dest_str.clone(), ());
                    }
                    events.push(event);
                }
                _ => events.push(event),
            },
            _ => events.push(event),
        }
    }

    let readme_dir = Path::new(readme_path).parent().unwrap_or(Path::new(""));
    for rel in images.keys() {
        let src_path = readme_dir.join(PathBuf::from(rel));
        let dst_path = PathBuf::from(out_dir).join(PathBuf::from(rel));
        copy_file(src_path.to_str().unwrap(), dst_path.to_str().unwrap())?;
    }

    let mut buf = String::new();
    html::push_html(&mut buf, events.into_iter());
    Ok(buf.into_bytes())
}

pub fn has_scheme(s: &str) -> bool {
    let idx = s.find(':');
    match idx {
        Some(i) if i > 0 => {
            let scheme = &s[..i];
            let mut chars = scheme.chars();
            match chars.next() {
                Some(c) if c.is_ascii_alphabetic() => {
                    for c in chars {
                        if !(c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') {
                            return false;
                        }
                    }
                    true
                }
                _ => false,
            }
        }
        _ => false,
    }
}

pub fn blob_url(repo: &str, dest: &str) -> String {
    let raw = dest;
    if raw.is_empty() || raw.starts_with('#') || raw.starts_with('/') || has_scheme(raw) {
        return raw.to_string();
    }
    if raw.starts_with("..") {
        return raw.to_string();
    }
    let (file, fragment, has_fragment) = split_fragment(raw);
    if file.is_empty() {
        return raw.to_string();
    }
    let mut url = format!("https://github.com/{}/blob/main/{}", repo, file);
    if has_fragment {
        url.push('#');
        url.push_str(fragment);
    }
    url
}

pub fn split_fragment(s: &str) -> (&str, &str, bool) {
    match s.find('#') {
        Some(i) => (&s[..i], &s[i + 1..], true),
        None => (s, "", false),
    }
}

pub fn is_asset(dest: &str) -> bool {
    let (file, _, _) = split_fragment(dest);
    let ext = Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" | "ico"
    )
}

pub fn copy_file(src: &str, dst: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let data = std::fs::read(src).map_err(|e| format!("read {}: {}", src, e))?;
    write_file(dst, &data)
}

pub fn write_file(dest: &str, data: &[u8]) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if let Some(parent) = Path::new(dest).parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create directory for {}: {}", dest, e))?;
    }
    std::fs::write(dest, data).map_err(|e| format!("write {}: {}", dest, e))?;
    Ok(())
}
