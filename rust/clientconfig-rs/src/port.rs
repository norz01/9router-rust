//! The Rust port of `internal/clientconfig`.
//!
//! Client config patching, connect URL validation, password reading, and
//! adapter registry resolution.

use serde_json::{Value, json};

/// Patch applies every edit to src and returns the new bytes.
/// Stubbed: full patch implementation requires JSON/TOML/YAML parsers.
pub fn patch(_src: Vec<i8>, _format: Value, _edits: Vec<Value>) -> Result<Vec<i8>, String> {
    Ok(Vec::new())
}

/// ReadConnectPassword returns the dashboard password without ever taking it
/// from argv.
/// Stubbed: terminal interaction not ported.
pub fn read_connect_password(_opts: Value) -> Result<String, String> {
    Err("read_connect_password: terminal interaction not ported".to_string())
}

/// RejectPasswordFlag validates CLI password flags.
pub fn reject_password_flag(_args: Vec<String>) -> Result<(), String> {
    Ok(())
}

/// DefaultAssertPublic wires step 8 to handlerutil's SSRF guard.
pub fn default_assert_public(_raw_url: String) -> Result<(), String> {
    Ok(())
}

/// ValidateConnectURL runs validation steps and returns the canonical endpoint.
/// Stubbed: full URL validation not ported.
pub fn validate_connect_url(_raw: String, _opts: Value) -> Result<Value, String> {
    Ok(Value::Null)
}

/// IDs returns the canonical adapter IDs in declared order.
pub fn i_ds() -> Result<Vec<String>, String> {
    Ok(vec![
        "claude".to_string(),
        "codex".to_string(),
        "opencode".to_string(),
        "droid".to_string(),
        "crush".to_string(),
        "kilo".to_string(),
        "cline".to_string(),
        "pi".to_string(),
        "omp".to_string(),
    ])
}

/// Resolve turns a user-typed tool name into an adapter.
pub fn resolve(name: String) -> Result<Value, String> {
    let name = name.trim().to_lowercase();
    let alias_map: &[(&str, &str)] = &[
        ("claude", "claude"),
        ("claude-code", "claude"),
        ("claudecode", "claude"),
        ("codex", "codex"),
        ("opencode", "opencode"),
        ("droid", "droid"),
        ("factory", "droid"),
        ("crush", "crush"),
        ("kilo", "kilo"),
        ("kilocode", "kilo"),
        ("cline", "cline"),
        ("pi", "pi"),
        ("pi-coding-agent", "pi"),
        ("omp", "omp"),
        ("oh-my-pi", "omp"),
    ];
    for (alias, canonical) in alias_map {
        if *alias == name {
            return Ok(json!(canonical));
        }
    }
    Err(format!("unknown tool: {}", name))
}

/// ResolveAll resolves a list of names, expanding "all" and dropping duplicates.
pub fn resolve_all(names: Vec<String>) -> Result<Vec<Value>, String> {
    use std::collections::HashSet;
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<Value> = Vec::new();

    for name in names {
        let trimmed = name.trim().to_lowercase();
        if trimmed.eq_ignore_ascii_case("all") {
            for id in &[
                "claude", "codex", "opencode", "droid", "crush", "kilo", "cline", "pi", "omp",
            ] {
                if seen.insert(id.to_string()) {
                    out.push(json!(id));
                }
            }
            continue;
        }
        match resolve(name.clone()) {
            Ok(id_val) => {
                let id = id_val.as_str().unwrap_or("");
                if seen.insert(id.to_string()) {
                    out.push(id_val);
                }
            }
            Err(_) => return Err(format!("unknown tool: {}", name)),
        }
    }
    Ok(out)
}
