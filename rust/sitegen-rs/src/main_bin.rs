//! Site generator binary entry point.
//! Port of `tools/sitegen/main.go`.

use sitegen_rs::markdown::{copy_file, render_markdown, write_file};
use sitegen_rs::types::{BRAND_MARK, PAGE_TEMPLATE};
use sitegen_rs::wiki::generate_wiki;
use std::env;
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut readme_path = "README.md".to_string();
    let mut assets_dir = "site".to_string();
    let mut out_dir = "_site".to_string();
    let mut repo = "luqman-v1/9router-go".to_string();
    let mut version = "".to_string();
    let mut stable = "".to_string();
    let mut gen_team = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--readme" => {
                i += 1;
                if i < args.len() {
                    readme_path = args[i].clone();
                }
            }
            "--assets" => {
                i += 1;
                if i < args.len() {
                    assets_dir = args[i].clone();
                }
            }
            "--out" => {
                i += 1;
                if i < args.len() {
                    out_dir = args[i].clone();
                }
            }
            "--repo" => {
                i += 1;
                if i < args.len() {
                    repo = args[i].clone();
                }
            }
            "--version" => {
                i += 1;
                if i < args.len() {
                    version = args[i].clone();
                }
            }
            "--stable-version" => {
                i += 1;
                if i < args.len() {
                    stable = args[i].clone();
                }
            }
            "--gen-team" => {
                gen_team = true;
            }
            _ => {
                eprintln!("unknown argument: {}", args[i]);
                std::process::exit(2);
            }
        }
        i += 1;
    }

    if gen_team {
        if let Err(e) = sitegen_rs::gen_team::generate_team(&repo) {
            eprintln!("sitegen: {}", e);
            std::process::exit(1);
        }
        return;
    }

    if let Err(e) = generate(&readme_path, &assets_dir, &out_dir, &repo) {
        eprintln!("sitegen: {}", e);
        std::process::exit(1);
    }

    let wiki_dir = PathBuf::from(&wiki_dir_flag_value(&args));
    if wiki_dir.exists() && wiki_dir.is_dir() {
        let wiki_version = if !stable.is_empty() {
            stable.clone()
        } else {
            version.clone()
        };
        if let Err(e) = generate_wiki(wiki_dir.to_str().unwrap(), &out_dir, &repo, &wiki_version) {
            eprintln!("sitegen: {}", e);
            std::process::exit(1);
        }
    }
}

fn wiki_dir_flag_value(args: &[String]) -> String {
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--wiki" && i + 1 < args.len() {
            return args[i + 1].clone();
        }
        i += 1;
    }
    "wiki".to_string()
}

fn generate(
    readme_path: &str,
    assets_dir: &str,
    out_dir: &str,
    repo: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("create output directory: {}", e))?;

    let body = String::from_utf8(render_markdown(readme_path, out_dir, repo)?)
        .map_err(|e| format!("render {}: {}", readme_path, e))?;

    let src_css = PathBuf::from(assets_dir).join("style.css");
    let dst_css = PathBuf::from(out_dir).join("style.css");
    copy_file(src_css.to_str().unwrap(), dst_css.to_str().unwrap())
        .map_err(|e| format!("copy style.css: {}", e))?;

    for dest in &["tg.html", "tg/index.html"] {
        let src = PathBuf::from(assets_dir).join("tg.html");
        let dst = PathBuf::from(out_dir).join(PathBuf::from(dest));
        copy_file(src.to_str().unwrap(), dst.to_str().unwrap())
            .map_err(|e| format!("copy {}: {}", dest, e))?;
    }

    // Render the page template with simple string replacement
    let mut rendered = PAGE_TEMPLATE.to_string();
    rendered = rendered.replace("{{BODY}}", &body);
    rendered = rendered.replace("{{REPO}}", repo);
    rendered = rendered.replace("{{BRAND_MARK}}", BRAND_MARK);
    rendered = rendered.replace(
        "{{BLOB_README}}",
        &format!("https://github.com/{}/blob/main/README.md", repo),
    );
    rendered = rendered.replace(
        "{{BLOB_LICENSE}}",
        &format!("https://github.com/{}/blob/main/LICENSE", repo),
    );

    write_file(
        PathBuf::from(out_dir).join("index.html").to_str().unwrap(),
        rendered.as_bytes(),
    )?;

    Ok(())
}
