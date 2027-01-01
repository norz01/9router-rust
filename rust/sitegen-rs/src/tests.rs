//! Parity tests for the site generator, mirroring `tools/sitegen/main_test.go`
//! and `tools/sitegen/wiki_test.go`.
//!
//! `tools/sitegen/wiki_drift_test.go` is a cross-repo ratchet: it reads the Go
//! `internal/providers/provider_registry.go`, `wiki/api.md` and
//! `wiki/providers.md` and asserts registry/wiki consistency. It does not test
//! behaviour of this crate, so it has no Rust equivalent here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::markdown::{blob_url, has_scheme, is_asset, render_markdown};
use crate::wiki::{
    anchor_id, generate_wiki, group_by_section, headings, image_size, release_newer,
    render_wiki_page, searchable_text, split_frontmatter, wrap_tables,
};

fn tmp_dir(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join("sitegen-rs-tests");
    let _ = std::fs::create_dir_all(&base);
    let dir = base.join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
}

fn write_fixture(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, content).expect("write fixture");
}

fn read_file(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read file")
}

#[test]
fn test_blob_url() {
    let repo = "luqman-v1/9router-go";
    let cases = [
        (
            "DATABASE.md",
            "https://github.com/luqman-v1/9router-go/blob/main/DATABASE.md",
        ),
        (
            "docs/TELEGRAM_RELEASE_NOTIFICATIONS.md",
            "https://github.com/luqman-v1/9router-go/blob/main/docs/TELEGRAM_RELEASE_NOTIFICATIONS.md",
        ),
        (
            "docs/DATABASE.md#migration",
            "https://github.com/luqman-v1/9router-go/blob/main/docs/DATABASE.md#migration",
        ),
        ("#-quick-start", "#-quick-start"),
        (
            "https://github.com/decolua/9router",
            "https://github.com/decolua/9router",
        ),
        ("//example.com/x", "//example.com/x"),
        ("/tg", "/tg"),
        ("mailto:someone@example.com", "mailto:someone@example.com"),
        ("../elsewhere/FILE.md", "../elsewhere/FILE.md"),
        ("", ""),
        ("#", "#"),
    ];
    for (dest, want) in cases {
        assert_eq!(blob_url(repo, dest), want, "blob_url({dest:?})");
    }
}

#[test]
fn test_is_asset() {
    let cases = [
        ("docs/screenshots/providers.png", true),
        ("docs/icon.svg", true),
        ("shot.WEBP", true),
        ("DATABASE.md", false),
        ("", false),
    ];
    for (dest, want) in cases {
        assert_eq!(is_asset(dest), want, "is_asset({dest:?})");
    }
}

#[test]
fn test_has_scheme() {
    let cases = [
        ("https://img.shields.io/badge/x", true),
        ("mailto:a@b.c", true),
        ("//example.com", false),
        ("docs/a.md", false),
        ("3d:model", false),
    ];
    for (raw, want) in cases {
        assert_eq!(has_scheme(raw), want, "has_scheme({raw:?})");
    }
}

#[test]
fn test_render_markdown_rewrites_links_and_copies_images() {
    let root = tmp_dir("render-markdown");
    let readme = root.join("README.md");
    write_fixture(
        &readme,
        "# Title\n\nSee [the database notes](docs/DATABASE.md) and [upstream](https://example.com).\n\n![Providers](docs/screenshots/providers.png)\n\n![Build](https://img.shields.io/badge/build-passing-green)\n",
    );
    let assets = root.join("site");
    std::fs::create_dir_all(&assets).unwrap();
    let shot = root.join("docs/screenshots/providers.png");
    std::fs::create_dir_all(shot.parent().unwrap()).unwrap();
    std::fs::write(&shot, b"png-bytes").unwrap();

    let out = root.join("_site");
    let html = render_markdown(
        readme.to_str().unwrap(),
        out.to_str().unwrap(),
        "luqman-v1/9router-go",
    )
    .expect("render");
    let page = String::from_utf8(html).unwrap();

    for want in [
        r#"href="https://github.com/luqman-v1/9router-go/blob/main/docs/DATABASE.md""#,
        r#"src="docs/screenshots/providers.png""#,
        r#"src="https://img.shields.io/badge/build-passing-green""#,
        "<h1>Title</h1>",
    ] {
        assert!(
            page.contains(want),
            "rendered markdown is missing {want:?}\n{page}"
        );
    }
    // Absolute links are left untouched.
    assert!(
        !page.contains("https://github.com/decolua"),
        "absolute link was rewritten"
    );

    // The referenced image was copied into the output dir.
    assert!(
        root.join("_site/docs/screenshots/providers.png").exists(),
        "image was not copied"
    );
}

#[test]
fn test_render_markdown_fails_on_missing_image() {
    let root = tmp_dir("render-missing-image");
    let readme = root.join("README.md");
    write_fixture(&readme, "![gone](docs/screenshots/gone.png)\n");
    let assets = root.join("site");
    std::fs::create_dir_all(&assets).unwrap();
    let out = root.join("_site");
    let err = render_markdown(
        readme.to_str().unwrap(),
        out.to_str().unwrap(),
        "luqman-v1/9router-go",
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("gone.png"),
        "error does not name the missing file: {err}"
    );
}

#[test]
fn test_split_frontmatter() {
    let cases = [
        (
            "---\ntitle: Installation\norder: 2\n---\n\n# Body\n",
            "Installation",
            2,
            "\n# Body\n",
        ),
        ("# Heading\n\nBody\n", "", 0, "# Heading\n\nBody\n"),
        ("---\ntitle: Rusak\n", "", 0, "---\ntitle: Rusak\n"),
        (
            "---\ntitle: API\nlayout: page\n---\n\nBody\n",
            "API",
            0,
            "\nBody\n",
        ),
    ];
    for (src, want_title, want_order, want_body) in cases {
        let (fm, body) = split_frontmatter(src);
        assert_eq!(fm.title, want_title, "title for {src:?}");
        assert_eq!(fm.order, want_order, "order for {src:?}");
        assert_eq!(body, want_body, "body for {src:?}");
    }
}

#[test]
fn test_render_wiki_page_links() {
    let root = tmp_dir("render-wiki-links");
    let page = root.join("wiki/index.md");
    std::fs::create_dir_all(page.parent().unwrap()).unwrap();
    write_fixture(
        &page,
        "---\ntitle: Home\norder: 1\n---\n\n# Home\n\nLihat [instalasi](installation.md) dan [API](api.md#api-surface).\n",
    );
    let out = root.join("_site");
    std::fs::create_dir_all(&out).unwrap();
    let mut known = HashMap::new();
    known.insert("installation".to_string(), ());
    known.insert("api".to_string(), ());
    let p =
        render_wiki_page(page.to_str().unwrap(), out.to_str().unwrap(), &known).expect("render");
    assert_eq!(p.title, "Home");
    assert_eq!(p.order, 1);
    for want in [
        r#"href="installation.html""#,
        r#"href="api.html#api-surface""#,
    ] {
        assert!(
            p.body.contains(want),
            "body is missing {want:?}\n{}",
            p.body
        );
    }
}

#[test]
fn test_render_wiki_page_fails_on_missing_image() {
    let root = tmp_dir("render-wiki-missing-image");
    let page = root.join("wiki/galeri.md");
    std::fs::create_dir_all(page.parent().unwrap()).unwrap();
    write_fixture(&page, "![hilang](../docs/gone.png)\n");
    let out = root.join("_site");
    std::fs::create_dir_all(&out).unwrap();
    let err = render_wiki_page(
        page.to_str().unwrap(),
        out.to_str().unwrap(),
        &HashMap::new(),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("gone.png"),
        "error does not name the missing file: {err}"
    );
}

#[test]
fn test_render_wiki_page_keeps_intra_wiki_html_links_relative() {
    let root = tmp_dir("render-wiki-html-links");
    let page = root.join("wiki/security.md");
    std::fs::create_dir_all(page.parent().unwrap()).unwrap();
    write_fixture(
        &page,
        "---\ntitle: Security\n---\n\nMirror image of [guardrails](security.html), see [advanced features](advanced-features.html#model-breakers).\n\nA [vendored page](NOTES.html) is not a wiki page.\n",
    );
    let out = root.join("_site");
    std::fs::create_dir_all(&out).unwrap();
    let mut known = HashMap::new();
    known.insert("security".to_string(), ());
    known.insert("advanced-features".to_string(), ());
    let p =
        render_wiki_page(page.to_str().unwrap(), out.to_str().unwrap(), &known).expect("render");
    for want in [
        r#"href="security.html""#,
        r#"href="advanced-features.html#model-breakers""#,
    ] {
        assert!(
            p.body.contains(want),
            "body is missing {want:?}\n{}",
            p.body
        );
    }
    assert!(
        !p.body.contains("blob/main/security.html")
            && !p.body.contains("blob/main/advanced-features.html"),
        "a wiki cross-reference was sent to github.com:\n{}",
        p.body
    );
    assert!(
        p.body
            .contains(r#"href="https://github.com/luqman-v1/9router-go/blob/main/NOTES.html""#),
        "a non-wiki .html link should still resolve against the repository:\n{}",
        p.body
    );
}

#[test]
fn test_headings_anchor() {
    let got = headings("# RTK Token Saver\n\nBody text.\n\n## A section\n");
    assert_eq!(
        got.len(),
        2,
        "headings() returned {} entries, want 2",
        got.len()
    );
    assert_eq!(got[0].text, "RTK Token Saver");
    assert_eq!(got[0].anchor, "rtk-token-saver");
    assert_eq!(got[1].text, "A section");
    assert_eq!(got[1].anchor, "a-section");
}

#[test]
fn test_generate_wiki() {
    let root = tmp_dir("generate-wiki");
    let wiki = root.join("wiki");
    std::fs::create_dir_all(&wiki).unwrap();
    write_fixture(
        &wiki.join("index.md"),
        "---\ntitle: Home\norder: 1\n---\n\n# Home\n",
    );
    write_fixture(
        &wiki.join("api.md"),
        "---\ntitle: API\norder: 4\n---\n\n# API\n\n## API surface\n",
    );
    let out = root.join("_site");
    std::fs::create_dir_all(&out).unwrap();
    generate_wiki(
        wiki.to_str().unwrap(),
        out.to_str().unwrap(),
        "luqman-v1/9router-go",
        "9.9.9",
    )
    .expect("generate");
    for rel in ["index.html", "api.html", "search-index.json"] {
        assert!(out.join(rel).exists(), "expected {rel} in the output");
    }
    let page = read_file(&out.join("index.html"));
    for want in [
        r#"href="api.html""#,
        r#"href="index.html""#,
        r#"aria-current="page""#,
    ] {
        assert!(page.contains(want), "index.html is missing {want:?}");
    }
    let index = read_file(&out.join("search-index.json"));
    for want in [
        r#""slug":"api""#,
        r#""anchor":"api-surface""#,
        r#""title":"Home""#,
    ] {
        assert!(index.contains(want), "search index is missing {want:?}");
    }
}

#[test]
fn test_group_by_section_keeps_every_page() {
    let pages = vec![
        crate::wiki::Page {
            slug: "home".into(),
            title: "Home".into(),
            order: 0,
            section: "Getting Started".into(),
            body: String::new(),
            text: String::new(),
            since: String::new(),
            unreleased: false,
        },
        crate::wiki::Page {
            slug: "api".into(),
            title: "API".into(),
            order: 0,
            section: "Getting Started".into(),
            body: String::new(),
            text: String::new(),
            since: String::new(),
            unreleased: false,
        },
        crate::wiki::Page {
            slug: "arch".into(),
            title: "Arch".into(),
            order: 0,
            section: "Under the Hood".into(),
            body: String::new(),
            text: String::new(),
            since: String::new(),
            unreleased: false,
        },
        crate::wiki::Page {
            slug: "orphan".into(),
            title: "Orphan".into(),
            order: 0,
            section: String::new(),
            body: String::new(),
            text: String::new(),
            since: String::new(),
            unreleased: false,
        },
    ];
    let groups = group_by_section(&pages);
    let mut seen: HashMap<String, i32> = HashMap::new();
    for g in &groups {
        for p in &g.pages {
            *seen.entry(p.slug.clone()).or_insert(0) += 1;
        }
    }
    for p in &pages {
        assert_eq!(
            seen.get(&p.slug).copied().unwrap_or(0),
            1,
            "page {} appears not exactly once",
            p.slug
        );
    }
    assert_eq!(groups.len(), 2, "got {} groups, want 2", groups.len());
    assert_eq!(groups[0].label, "Getting Started");
    assert_eq!(groups[1].label, "Under the Hood");
    let orphan_in = groups[0].pages.iter().any(|p| p.slug == "orphan");
    assert!(
        orphan_in,
        "a page with no section did not join the first group"
    );
}

#[test]
fn test_group_by_section_all_unsectioned() {
    let pages = vec![
        crate::wiki::Page {
            slug: "a".into(),
            title: String::new(),
            order: 0,
            section: String::new(),
            body: String::new(),
            text: String::new(),
            since: String::new(),
            unreleased: false,
        },
        crate::wiki::Page {
            slug: "b".into(),
            title: String::new(),
            order: 0,
            section: String::new(),
            body: String::new(),
            text: String::new(),
            since: String::new(),
            unreleased: false,
        },
    ];
    let groups = group_by_section(&pages);
    assert_eq!(groups.len(), 1, "got {} groups, want 1", groups.len());
    assert_eq!(
        groups[0].label, "",
        "label = {:?}, want empty",
        groups[0].label
    );
    assert_eq!(
        groups[0].pages.len(),
        2,
        "got {} pages, want 2",
        groups[0].pages.len()
    );
}

#[test]
fn test_wrap_tables_is_idempotent_and_complete() {
    let in_html =
        "<p>a</p><table><tr><td>x</td></tr></table><p>b</p><table><tr><td>y</td></tr></table>";
    let once = wrap_tables(in_html);
    let twice = wrap_tables(&once);
    assert!(
        once.contains("<div data-table-scroll><table>"),
        "table was not wrapped: {once:?}"
    );
    assert_eq!(
        once.matches("data-table-scroll").count(),
        2,
        "got {} wrappers for 2 tables, want 2",
        once.matches("data-table-scroll").count()
    );
    assert_eq!(
        once, twice,
        "second pass changed the output, so wrappers nest:\n once: {once:?}\ntwice: {twice:?}"
    );
    assert!(
        once.contains("<p>a</p>") && once.contains("<p>b</p>"),
        "surrounding content was lost: {once:?}"
    );
    let plain = "<p>no tables here</p>";
    assert_eq!(
        wrap_tables(plain),
        plain,
        "plain page changed: {:?}",
        wrap_tables(plain)
    );
}

#[test]
fn test_wrap_tables_survives_unclosed_table() {
    let in_html = "<table><tr><td>x</td></tr><p>tail</p>";
    let got = wrap_tables(in_html);
    assert!(got.contains("tail"), "tail was dropped: {got:?}");
    assert!(
        got.contains("data-table-scroll"),
        "unclosed table was not wrapped: {got:?}"
    );
}

#[test]
fn test_image_size_reads_real_headers() {
    let dir = tmp_dir("image-size");

    // PNG with an IHDR chunk declaring 800x600.
    let png = dir.join("dot.png");
    std::fs::write(
        &png,
        [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, // signature
            0, 0, 0, 13, b'I', b'H', b'D', b'R', // chunk length + type
            0, 0, 0x03, 0x20, // width 800
            0, 0, 0x02, 0x58, // height 600
            8, 6, 0, 0, 0, // bit depth, colour type, compression, filter, interlace
        ],
    )
    .unwrap();
    let (w, h) = image_size(Path::new(&png)).expect("png header");
    assert_eq!((w, h), (800, 600));

    // WebP in the VP8X form the wiki's .webp screenshots use.
    let webp = dir.join("shot.webp");
    let mut buf = vec![0u8; 32];
    buf[0..4].copy_from_slice(b"RIFF");
    buf[8..12].copy_from_slice(b"WEBP");
    buf[12..16].copy_from_slice(b"VP8X");
    for (i, v) in [1023u32, 3, 0, 767u32, 2, 0].iter().enumerate() {
        buf[20 + i] = *v as u8;
    }
    std::fs::write(&webp, &buf).unwrap();
    let (w, h) = image_size(Path::new(&webp)).expect("webp header");
    assert_eq!((w, h), (1024, 768));

    assert!(
        image_size(Path::new(&dir.join("absent.png"))).is_none(),
        "imageSize() read a file that does not exist"
    );

    let jpg = dir.join("photo.jpg");
    std::fs::write(&jpg, [0xFF, 0xD8, 0xFF, 0xE0]).unwrap();
    assert!(
        image_size(Path::new(&jpg)).is_none(),
        "imageSize() decoded a JPEG, which it does not support"
    );
}

#[test]
fn test_generate_wiki_fails_without_pages() {
    let root = tmp_dir("generate-wiki-empty");
    let wiki = root.join("wiki");
    std::fs::create_dir_all(&wiki).unwrap();
    let out = root.join("_site");
    let err = generate_wiki(
        wiki.to_str().unwrap(),
        out.to_str().unwrap(),
        "luqman-v1/9router-go",
        "",
    )
    .unwrap_err();
    let _ = err;
}

#[test]
fn test_searchable_text_carries_body_text() {
    let body = "The auto-ping scheduler keeps quota current without traffic.\n";
    let got = searchable_text(body);
    for want in ["auto-ping", "scheduler", "quota"] {
        assert!(
            got.contains(want),
            "searchableText() dropped {want:?}: {got:?}"
        );
    }
    assert!(
        !searchable_text("# A heading\n\nBody.\n").contains("a heading"),
        "searchableText() included a heading line"
    );
}

#[test]
fn test_headings_ignores_fenced_code() {
    let got = headings(
        &[
            "# Real Heading",
            "",
            "```bash",
            "# a comment inside a sample script",
            "PORT=20129 ./9router-go",
            "```",
            "",
            "## Another Real Heading",
            "",
            "~~~",
            "# tilde-fenced comment",
            "~~~",
        ]
        .join("\n"),
    );
    assert_eq!(
        got.len(),
        2,
        "headings() returned {} entries, want 2",
        got.len()
    );
    assert_eq!(got[0].text, "Real Heading");
    assert_eq!(got[0].anchor, "real-heading");
    assert_eq!(got[1].text, "Another Real Heading");
    assert_eq!(got[1].anchor, "another-real-heading");
}

#[test]
fn test_release_newer() {
    let cases = [
        ("1.9.14", "1.9.13", true),
        ("1.9.14", "1.9.14", false),
        ("1.9.14", "1.9.15", false),
        ("1.9.15-exp.16", "1.9.14", true),
        ("1.9.15-exp.16", "1.9.15", false),
        ("2.0.0", "1.9.15", true),
        ("1.10.0", "1.9.0", true),
        ("1.9.0", "1.10.0", false),
        ("notaversion", "1.9.14", false),
        ("", "1.9.14", false),
    ];
    for (page, built, want) in cases {
        assert_eq!(
            release_newer(page, built),
            want,
            "release_newer({page:?}, {built:?})"
        );
    }
}

#[test]
fn test_anchor_id() {
    assert_eq!(anchor_id("RTK Token Saver"), "rtk-token-saver");
    assert_eq!(anchor_id("Usage & Analytics"), "usage--analytics");
    assert_eq!(anchor_id("A section"), "a-section");
}
