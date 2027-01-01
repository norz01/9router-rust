//! Wiki page generation.
//! Port of `tools/sitegen/wiki.go`, `tools/sitegen/wiki_page.go`.

use pulldown_cmark::{LinkType, Options, Parser, Tag, html};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Page {
    pub slug: String,
    pub title: String,
    pub order: i32,
    pub section: String,
    pub body: String,
    pub text: String,
    pub since: String,
    pub unreleased: bool,
}

#[derive(Debug, Default)]
pub struct Frontmatter {
    pub title: String,
    pub order: i32,
    pub section: String,
    pub since: String,
}

pub struct PageGroup {
    pub label: String,
    pub pages: Vec<Page>,
}

pub fn generate_wiki(
    wiki_dir: &str,
    out_dir: &str,
    repo: &str,
    version: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let entries: Vec<String> = std::fs::read_dir(wiki_dir)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension() == Some(OsStr::new("md")))
        .map(|e| e.path().to_string_lossy().to_string())
        .collect();

    if entries.is_empty() {
        return Err(format!("no wiki pages in {}", wiki_dir).into());
    }

    let mut known: HashMap<String, ()> = HashMap::new();
    for entry in &entries {
        let base = Path::new(entry)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let slug = base.trim_end_matches(".md");
        known.insert(slug.to_string(), ());
    }

    let mut pages: Vec<Page> = Vec::new();
    for entry in &entries {
        let p = render_wiki_page(entry, out_dir, &known)?;
        pages.push(p);
    }

    pages.sort_by(|a, b| {
        if a.order != b.order {
            a.order.cmp(&b.order)
        } else {
            a.slug.cmp(&b.slug)
        }
    });

    // Mark unreleased pages
    let unreleased: HashMap<String, bool> = pages
        .iter()
        .filter(|p| !p.since.is_empty() && !version.is_empty() && release_newer(&p.since, version))
        .map(|p| (p.slug.clone(), true))
        .collect();

    // Build groups
    let groups = group_by_section(&pages);

    // Render each page with the template
    let template = crate::types::WIKI_TEMPLATE;
    for p in &pages {
        let _is_unreleased = unreleased.contains_key(&p.slug);
        let stable_version_html = if version.is_empty() {
            String::new()
        } else {
            format!(
                "<p class=\"wiki-version\">Documents release {}</p>",
                version
            )
        };

        let mut sidebar_html = String::new();
        for group in &groups {
            if !group.label.is_empty() {
                sidebar_html.push_str(&format!(
                    "<h2 class=\"wiki-group-title\">{}</h2>\n",
                    group.label
                ));
            }
            sidebar_html.push_str("<ol>\n");
            for page in &group.pages {
                let active = if page.slug == p.slug {
                    " aria-current=\"page\""
                } else {
                    ""
                };
                let since_badge = if unreleased.contains_key(&page.slug) {
                    format!(
                        " <span class=\"wiki-since\" title=\"Documents {}\">new</span>",
                        page.since
                    )
                } else {
                    String::new()
                };
                sidebar_html.push_str(&format!(
                    "  <li><a href=\"{}.html\"{}>{}</a>{}</li>\n",
                    page.slug, active, page.title, since_badge
                ));
            }
            sidebar_html.push_str("</ol>\n");
        }

        let rendered = template
            .replace("{{PAGE_TITLE}}", &p.title)
            .replace("{{PAGE_BODY}}", &p.body)
            .replace("{{REPO}}", repo)
            .replace("{{BRAND_MARK}}", crate::types::BRAND_MARK)
            .replace("{{SIDEBAR_HTML}}", &sidebar_html)
            .replace("{{STABLE_VERSION_HTML}}", &stable_version_html);

        let out_path = PathBuf::from(out_dir).join(format!("{}.html", p.slug));
        crate::markdown::write_file(out_path.to_str().unwrap(), rendered.as_bytes())?;
    }

    let index = render_search_index(&pages)?;
    crate::markdown::write_file(
        PathBuf::from(out_dir)
            .join("search-index.json")
            .to_str()
            .unwrap(),
        &index,
    )?;

    Ok(())
}

pub fn render_wiki_page(
    path: &str,
    out_dir: &str,
    known: &HashMap<String, ()>,
) -> Result<Page, Box<dyn std::error::Error + Send + Sync>> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("read {}: {}", path, e))?;

    let (fm, body) = split_frontmatter(&src);
    let slug = Path::new(path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .trim_end_matches(".md")
        .to_string();

    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_SMART_PUNCTUATION);

    let parser = Parser::new_ext(&body, options);

    let mut images: HashMap<String, ()> = HashMap::new();
    let mut wiki_links: HashMap<String, ()> = HashMap::new();
    let mut events: Vec<pulldown_cmark::Event<'_>> = Vec::new();

    for event in parser {
        match &event {
            pulldown_cmark::Event::Start(tag) => match tag {
                Tag::Link(_, dest, _) => {
                    let dest_str = dest.to_string();
                    let (file, fragment, has_fragment) = crate::markdown::split_fragment(&dest_str);
                    if file.ends_with(".md")
                        && !crate::markdown::has_scheme(&dest_str)
                        && !dest_str.starts_with('/')
                    {
                        let slug = file.trim_end_matches(".md");
                        wiki_links.insert(slug.to_string(), ());
                        let mut out = format!("{}.html", slug);
                        if has_fragment {
                            out.push('#');
                            out.push_str(fragment);
                        }
                        events.push(pulldown_cmark::Event::Start(Tag::Link(
                            LinkType::Inline,
                            pulldown_cmark::CowStr::from(out),
                            pulldown_cmark::CowStr::from(""),
                        )));
                    } else if file.ends_with(".html")
                        && !crate::markdown::has_scheme(&dest_str)
                        && !dest_str.starts_with('/')
                        && is_wiki_page(file, known)
                    {
                        wiki_links.insert(file.trim_end_matches(".html").to_string(), ());
                        events.push(event);
                    } else if crate::markdown::is_asset(&dest_str) {
                        if !crate::markdown::has_scheme(&dest_str) && !dest_str.starts_with('/') {
                            images.insert(dest_str.clone(), ());
                        }
                        events.push(event);
                    } else {
                        let new_dest = crate::markdown::blob_url("luqman-v1/9router-go", &dest_str);
                        events.push(pulldown_cmark::Event::Start(Tag::Link(
                            LinkType::Inline,
                            pulldown_cmark::CowStr::from(new_dest),
                            pulldown_cmark::CowStr::from(""),
                        )));
                    }
                }
                Tag::Image(_, dest, _) => {
                    let dest_str = dest.to_string();
                    if !crate::markdown::has_scheme(&dest_str) && !dest_str.starts_with('/') {
                        images.insert(dest_str.clone(), ());
                    }
                    events.push(event);
                }
                _ => events.push(event),
            },
            _ => events.push(event),
        }
    }

    // Copy images
    let page_dir = Path::new(path).parent().unwrap_or(Path::new(""));
    for rel in images.keys() {
        let src_path = page_dir.join(PathBuf::from(rel));
        let dst_path = PathBuf::from(out_dir).join(PathBuf::from(rel));
        crate::markdown::copy_file(src_path.to_str().unwrap(), dst_path.to_str().unwrap())?;
    }

    let mut buf = String::new();
    html::push_html(&mut buf, events.into_iter());
    let rendered = wrap_tables(&buf);

    let title = if fm.title.is_empty() {
        first_heading(&body).unwrap_or_else(|| slug.clone())
    } else {
        fm.title
    };

    Ok(Page {
        slug,
        title,
        order: fm.order,
        section: fm.section,
        body: rendered,
        text: body.clone(),
        since: fm.since,
        unreleased: false,
    })
}

pub fn render_search_index(
    pages: &[Page],
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    let mut buf = String::from("[");
    for (i, p) in pages.iter().enumerate() {
        if i > 0 {
            buf.push(',');
        }
        buf.push_str(&format!(
            r#"{{"slug":{:?},"title":{:?},"text":{:?},"headings":["#,
            p.slug,
            p.title,
            searchable_text(&p.text)
        ));
        for (j, h) in headings(&p.text).iter().enumerate() {
            if j > 0 {
                buf.push(',');
            }
            buf.push_str(&format!(
                r#"{{"text":{:?},"anchor":{:?}}}"#,
                h.text, h.anchor
            ));
        }
        buf.push_str("]}");
    }
    buf.push(']');
    Ok(buf.into_bytes())
}

pub fn split_frontmatter(src: &str) -> (Frontmatter, String) {
    let mut fm = Frontmatter::default();
    if !src.starts_with("---\n") {
        return (fm, src.to_string());
    }
    let rest = &src[4..];
    let end = match rest.find("\n---\n") {
        Some(i) => i,
        None => return (fm, src.to_string()),
    };
    let block = &rest[..end];
    let body = &rest[end + 5..];
    for line in block.lines() {
        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim();
            let value = value.trim();
            match key {
                "title" => fm.title = value.to_string(),
                "order" => fm.order = value.parse().unwrap_or(0),
                "section" => fm.section = value.to_string(),
                "since" => fm.since = value.to_string(),
                _ => {}
            }
        }
    }
    (fm, body.to_string())
}

pub fn first_heading(body: &str) -> Option<String> {
    for line in body.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("# ") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

pub fn searchable_text(body: &str) -> String {
    let mut b = String::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        b.push_str(line);
        b.push(' ');
    }
    b.to_lowercase()
}

pub fn headings(body: &str) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if !trimmed.starts_with('#') {
            continue;
        }
        let mut level = 0;
        for ch in trimmed.chars() {
            if ch == '#' {
                level += 1;
            } else {
                break;
            }
        }
        if level == 0 || level >= trimmed.len() || trimmed.as_bytes()[level] != b' ' {
            continue;
        }
        let text = trimmed[level..].trim().to_string();
        if text.is_empty() {
            continue;
        }
        out.push(Heading {
            text: text.clone(),
            anchor: anchor_id(&text),
        });
    }
    out
}

pub fn anchor_id(text: &str) -> String {
    let mut b = String::new();
    for ch in text.to_lowercase().chars() {
        match ch {
            'a'..='z' | '0'..='9' => b.push(ch),
            ' ' | '-' | '_' => b.push('-'),
            _ => {}
        }
    }
    b
}

pub fn group_by_section(pages: &[Page]) -> Vec<PageGroup> {
    let mut groups: Vec<PageGroup> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for p in pages.iter() {
        let label = &p.section;
        if index.contains_key(label) {
            let i = index[label];
            groups.get_mut(i).unwrap().pages.push((*p).clone());
        } else if label.is_empty() && !groups.is_empty() {
            groups.get_mut(0).unwrap().pages.push((*p).clone());
            index.insert(label.to_string(), 0);
        } else {
            let i = groups.len();
            groups.push(PageGroup {
                label: label.clone(),
                pages: vec![(*p).clone()],
            });
            index.insert(label.to_string(), i);
        }
    }
    groups
}

pub fn is_wiki_page(file: &str, known: &HashMap<String, ()>) -> bool {
    known.contains_key(&file.trim_end_matches(".html").to_string())
}

pub fn image_size(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut hdr = [0u8; 32];
    let n = f.read(&mut hdr).unwrap_or(0);
    if n < 24 {
        return None;
    }
    let hdr = &hdr[..n];
    if hdr[0] == 0x89 && hdr[1] == b'P' && hdr[2] == b'N' && hdr[3] == b'G' {
        let w = u32::from_be_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
        let h = u32::from_be_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
        return Some((w, h));
    }
    if &hdr[0..4] == b"RIFF" && &hdr[8..12] == b"WEBP" {
        match &hdr[12..16] {
            b"VP8X" => {
                let w = (hdr[20] as u32) | ((hdr[21] as u32) << 8) | ((hdr[22] as u32) << 16);
                let h = (hdr[23] as u32) | ((hdr[24] as u32) << 8) | ((hdr[25] as u32) << 16);
                return Some((w + 1, h + 1));
            }
            b"VP8L" => {
                let b = (hdr[21] as u32)
                    | ((hdr[22] as u32) << 8)
                    | ((hdr[23] as u32) << 16)
                    | ((hdr[24] as u32) << 24);
                return Some(((b & 0x3FFF) + 1, ((b >> 14) & 0x3FFF) + 1));
            }
            b"VP8 " => {
                let w = (hdr[26] as u32) | ((hdr[27] as u32) << 8);
                let h = (hdr[28] as u32) | ((hdr[29] as u32) << 8);
                return Some((w & 0x3FFF, h & 0x3FFF));
            }
            _ => {}
        }
    }
    None
}

pub fn wrap_tables(html: &str) -> String {
    let mut b = String::new();
    let mut rest = html;
    loop {
        let i = match rest.find("<table>") {
            Some(i) => i,
            None => {
                b.push_str(rest);
                return b;
            }
        };
        let end = match rest[i..].find("</table>") {
            Some(e) => e,
            None => {
                b.push_str(&rest[..i]);
                b.push_str("<div data-table-scroll>");
                b.push_str(&rest[i..]);
                b.push_str("</div>");
                return b;
            }
        };
        let table_end = i + end + "</table>".len();
        let table = &rest[i..table_end];
        b.push_str(&rest[..i]);
        let trimmed = b.trim_end();
        if trimmed.ends_with("<div data-table-scroll>") {
            b.push_str(table);
        } else {
            b.push_str("<div data-table-scroll>");
            b.push_str(table);
            b.push_str("</div>");
        }
        rest = &rest[table_end..];
    }
}

pub fn release_newer(page: &str, built: &str) -> bool {
    let (a, ok_a) = release_parts(page);
    let (b, ok_b) = release_parts(built);
    ok_a && ok_b && a > b
}

pub fn release_parts(v: &str) -> ([i32; 3], bool) {
    let mut out = [0i32; 3];
    let core = v.split('-').next().unwrap_or(v);
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return (out, false);
    }
    for (i, p) in parts.iter().enumerate() {
        let n: i32 = match p.parse() {
            Ok(n) => n,
            Err(_) => return (out, false),
        };
        out[i] = n;
    }
    (out, true)
}

#[derive(Debug, Clone)]
pub struct Heading {
    pub text: String,
    pub anchor: String,
}
