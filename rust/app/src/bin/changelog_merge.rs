//! The Rust port of `cmd/changelog-merge/main.go`.
//!
//! Folds pending per-PR fragments in `.changes/` into `CHANGELOG.md` under a
//! new version heading, then empties the folder. Runs at release time, not per
//! PR — it is the only step that writes `CHANGELOG.md`.

use std::env;
use std::process;

use changelogfrag_rs::{apply_merge, merge, MAIN_FILE};

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut tag = String::new();
    let mut dry_run = false;
    let mut root = ".".to_string();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--tag" => {
                i += 1;
                if i < args.len() {
                    tag = args[i].clone();
                }
            }
            "--dry-run" => dry_run = true,
            "--root" => {
                i += 1;
                if i < args.len() {
                    root = args[i].clone();
                }
            }
            _ => {
                eprintln!("changelog-merge: unknown argument: {}", args[i]);
                process::exit(1);
            }
        }
        i += 1;
    }

    let tag = tag.trim();
    if tag.is_empty() {
        eprintln!("changelog-merge: --tag is required, e.g. --tag v1.9.11");
        process::exit(1);
    }

    let now = std::time::SystemTime::now();

    if dry_run {
        match merge(&root, tag, now) {
            Ok(merged) => {
                print!("{merged}");
            }
            Err(err) => {
                eprintln!("changelog-merge: {err}");
                process::exit(1);
            }
        }
        return;
    }

    match apply_merge(&root, tag, now) {
        Ok(()) => {
            println!(
                "merged .changes/ into {} under ## [{}]",
                MAIN_FILE, tag
            );
        }
        Err(err) => {
            eprintln!("changelog-merge: {err}");
            process::exit(1);
        }
    }
}
