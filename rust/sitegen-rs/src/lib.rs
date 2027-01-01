//! Site generator: static site generator for the 9router-go documentation
//! site.
//! Port of `tools/sitegen/`: main.go, wiki.go, template.go, brand.go,
//! gen_team.go, wiki_page.go.

pub mod gen_team;
pub mod markdown;
pub mod types;
pub mod wiki;

#[cfg(test)]
mod tests;
