//! Shared types for the site generator.

use serde::Serialize;

/// page is one rendered page: slug, title, order, section, body, text.
#[derive(Clone, Debug, Serialize)]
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

/// frontmatter parsed from the top of a markdown file.
#[derive(Debug, Default)]
pub struct Frontmatter {
    pub title: String,
    pub order: i32,
    pub section: String,
    pub since: String,
}

/// pageGroup groups pages by section for the sidebar.
#[derive(Debug, Clone, Serialize)]
pub struct PageGroup {
    pub label: String,
    pub pages: Vec<Page>,
}

/// wikiData is the template data for a wiki page.
#[derive(Debug, Clone, Serialize)]
pub struct WikiData {
    pub page: Page,
    pub pages: Vec<Page>,
    pub groups: Vec<PageGroup>,
    pub repo: String,
    pub stable_version: String,
}

/// pageTemplateData is the template data for the project page.
#[derive(Debug, Clone, Serialize)]
pub struct PageTemplateData {
    pub body: String,
    pub repo: String,
}

pub const PAGE_TEMPLATE: &str = include_str!("../../../tools/sitegen/page.html");

pub const WIKI_TEMPLATE: &str = include_str!("../../../tools/sitegen/wiki_template.html");

pub const BRAND_MARK: &str = include_str!("../../../tools/sitegen/brand_mark.txt");
