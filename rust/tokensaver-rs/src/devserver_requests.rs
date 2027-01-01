//! Devserver access-log compression.
//! Port of `internal/tokensaver/devserver_requests.go`.

use crate::config::devserver_collapse_run_min;
use crate::config::devserver_min_stream_lines;

crate::lazy_re! {
    re_devserver_request: &str = r#"(?i)\b(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\s+"?(/[^"\s]*|\S+?)"?(?:\s+HTTP/[\d.]+)?[^"\d]*(\d{3})\b"#,
    re_rails_started: &str = r#"^Started (GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS) "([^"]*)""#,
    re_rails_completed: &str = r#"^Completed (\d{3})"#,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DevserverRequest {
    method: String,
    path: String,
}

fn devserver_request_of(
    line: &str,
    rails: &mut DevserverRequest,
) -> (DevserverRequest, String, bool) {
    if let Some(m) = re_rails_started().captures(line) {
        *rails = DevserverRequest {
            method: m.get(1).map_or("", |m| m.as_str()).to_string(),
            path: m.get(2).map_or("", |m| m.as_str()).to_string(),
        };
        return (
            DevserverRequest {
                method: String::new(),
                path: String::new(),
            },
            String::new(),
            false,
        );
    }
    if let Some(m) = re_rails_completed().captures(line) {
        if !rails.method.is_empty() {
            let req = rails.clone();
            *rails = DevserverRequest {
                method: String::new(),
                path: String::new(),
            };
            return (req, m.get(1).map_or("", |m| m.as_str()).to_string(), true);
        }
    }
    if let Some(m) = re_devserver_request().captures(line) {
        *rails = DevserverRequest {
            method: String::new(),
            path: String::new(),
        };
        return (
            DevserverRequest {
                method: m.get(1).map_or("", |m| m.as_str()).to_uppercase(),
                path: m.get(2).map_or("", |m| m.as_str()).to_string(),
            },
            m.get(3).map_or("", |m| m.as_str()).to_string(),
            true,
        );
    }
    (
        DevserverRequest {
            method: String::new(),
            path: String::new(),
        },
        String::new(),
        false,
    )
}

fn devserver_status_collapsible(status: &str) -> bool {
    status.len() == 3 && status.as_bytes()[0] >= b'2' && status.as_bytes()[0] <= b'3'
}

/// collapseDevserverRequests collapses repeated healthy devserver requests.
pub fn collapse_devserver_requests(s: &str) -> Option<String> {
    let lines: Vec<&str> = s.split('\n').collect();
    if lines.len() < devserver_min_stream_lines {
        return None;
    }
    let mut seen: std::collections::HashSet<DevserverRequest> = std::collections::HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut run: Vec<&str> = Vec::new();
    let mut changed = false;
    let mut rails = DevserverRequest {
        method: String::new(),
        path: String::new(),
    };

    let flush = |out: &mut Vec<String>, run: &mut Vec<&str>, changed: &mut bool| {
        if run.len() > devserver_collapse_run_min {
            out.push(format!(
                "… ({} more requests; last: {})",
                run.len(),
                run.last().unwrap_or(&"")
            ));
            *changed = true;
        } else {
            for l in &*run {
                out.push(l.to_string());
            }
        }
        run.clear();
    };

    for line in &lines {
        let (req, status, ok) = devserver_request_of(line, &mut rails);
        if !ok || !devserver_status_collapsible(&status) {
            flush(&mut out, &mut run, &mut changed);
            out.push(line.to_string());
            continue;
        }
        if !seen.contains(&req) {
            seen.insert(req.clone());
            flush(&mut out, &mut run, &mut changed);
            out.push(line.to_string());
            continue;
        }
        run.push(line);
    }
    flush(&mut out, &mut run, &mut changed);
    if !changed {
        return None;
    }
    let joined = out.join("\n");
    if joined.len() >= s.len() {
        return None;
    }
    Some(joined)
}
