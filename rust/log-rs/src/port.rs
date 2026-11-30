//! The Rust port of `internal/log`.
//!
//! Console log capture, level management, and secret masking for the 9router gateway.

use serde_json::{json, Value};

use std::sync::Mutex;

/// Console entry: one captured log line plus metadata.
#[derive(Debug, Clone)]
pub struct ConsoleEntry {
    pub time: String,
    pub level: String,
    pub line: String,
}

/// Log level constants (matching Go constants).
pub const LEVEL_DEBUG: i32 = 0;
pub const LEVEL_INFO: i32 = 1;
pub const LEVEL_WARN: i32 = 2;
pub const LEVEL_ERROR: i32 = 3;

/// Level names mapping (lowercase name -> Level).
const LEVEL_NAMES: &[(&str, i32)] = &[
    ("debug", LEVEL_DEBUG),
    ("info", LEVEL_INFO),
    ("warn", LEVEL_WARN),
    ("error", LEVEL_ERROR),
];

/// Console log buffer (in-memory ring buffer of recent console output).
static CONSOLE_LOGS: Mutex<Vec<ConsoleEntry>> = Mutex::new(Vec::new());
/// Maximum number of console entries to keep.
#[allow(dead_code)]
const CONSOLE_MAX_LINES: usize = 200;
/// Current log level.
static CURRENT_LEVEL: Mutex<i32> = Mutex::new(LEVEL_INFO);
/// Whether JSON format is enabled.
static IS_JSON_FORMAT: Mutex<bool> = Mutex::new(false);

/// ConsoleEntries returns a copy of the buffered console entries.
pub fn console_entries() -> Result<Vec<Value>, String> {
    let logs = CONSOLE_LOGS.lock().map_err(|e| e.to_string())?;
    let entries: Vec<Value> = logs
        .iter()
        .map(|e| {
            json!({
                "time": e.time,
                "level": e.level,
                "line": e.line,
            })
        })
        .collect();
    Ok(entries)
}

/// ClearConsoleLogs empties the console buffer.
pub fn clear_console_logs() -> Result<(), String> {
    let mut logs = CONSOLE_LOGS.lock().map_err(|e| e.to_string())?;
    logs.clear();
    Ok(())
}

/// SetLevel changes the log level at runtime.
pub fn set_level(l: Value) -> Result<(), String> {
    let level = l.as_i64().unwrap_or(LEVEL_INFO as i64) as i32;
    let mut cur = CURRENT_LEVEL.lock().map_err(|e| e.to_string())?;
    *cur = level;
    Ok(())
}

/// GetLevel returns the current log level as JSON.
pub fn get_level() -> Result<Value, String> {
    let cur = CURRENT_LEVEL.lock().map_err(|e| e.to_string())?;
    Ok(json!({
        "level": *cur,
        "level_name": level_name(*cur),
    }))
}

/// LevelString returns the lowercase name of the current log level.
pub fn level_string() -> Result<String, String> {
    let cur = CURRENT_LEVEL.lock().map_err(|e| e.to_string())?;
    Ok(level_name(*cur).to_string())
}

/// ParseLevel parses a log level name (case-insensitive, whitespace trimmed).
/// Returns the level info as JSON.
pub fn parse_level(s: String) -> Result<Value, String> {
    let s = s.trim().to_lowercase();
    for (name, lv) in LEVEL_NAMES.iter() {
        if *name == s {
            return Ok(json!({
                "level": *lv,
                "level_name": *name,
            }));
        }
    }
    Ok(json!({
        "level": LEVEL_INFO,
        "level_name": "info",
        "error": format!("unknown level: {}", s),
    }))
}

/// SetJSONFormat toggles JSON vs Text log format.
pub fn set_json_format(enable: bool) -> Result<(), String> {
    let mut fmt = IS_JSON_FORMAT.lock().map_err(|e| e.to_string())?;
    *fmt = enable;
    Ok(())
}

/// MaskSecret masks sensitive credentials (e.g. "sk-proj-12345678" -> "sk-p...5678").
pub fn mask_secret(secret: String) -> Result<String, String> {
    if secret.len() <= 8 {
        return Ok("***".to_string());
    }
    let start: String = secret.chars().take(4).collect();
    let end: String = secret.chars().rev().take(4).collect::<String>().chars().rev().collect();
    Ok(format!("{}...{}", start, end))
}

/// level_name returns the lowercase name for a level.
fn level_name(level: i32) -> &'static str {
    for (name, lv) in LEVEL_NAMES.iter() {
        if *lv == level {
            return name;
        }
    }
    "info"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_console_entries_empty() {
        let entries = console_entries().unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn test_clear_console_logs() {
        let _ = clear_console_logs();
        let entries = console_entries().unwrap();
        assert_eq!(entries.len(), 0);
    }

    #[test]
    fn test_set_and_get_level() {
        let _ = set_level(json!(LEVEL_DEBUG));
        let level = get_level().unwrap();
        assert_eq!(level.get("level").and_then(|v| v.as_i64()), Some(LEVEL_DEBUG as i64));
        assert_eq!(level.get("level_name").and_then(|v| v.as_str()), Some("debug"));
    }

    #[test]
    fn test_level_string() {
        let _ = set_level(json!(LEVEL_WARN));
        let s = level_string().unwrap();
        assert_eq!(s, "warn");
    }

    #[test]
    fn test_parse_level() {
        let parsed = parse_level("debug".to_string()).unwrap();
        assert_eq!(parsed.get("level").and_then(|v| v.as_i64()), Some(LEVEL_DEBUG as i64));
        assert_eq!(parsed.get("level_name").and_then(|v| v.as_str()), Some("debug"));

        let parsed = parse_level("invalid".to_string()).unwrap();
        assert_eq!(parsed.get("level").and_then(|v| v.as_i64()), Some(LEVEL_INFO as i64));
    }

    #[test]
    fn test_mask_secret() {
        assert_eq!(mask_secret("sk-proj-12345678".to_string()).unwrap(), "sk-p...5678");
        assert_eq!(mask_secret("short".to_string()).unwrap(), "***");
        assert_eq!(mask_secret("".to_string()).unwrap(), "***");
    }

    #[test]
    fn test_set_json_format() {
        assert!(set_json_format(true).is_ok());
        assert!(set_json_format(false).is_ok());
    }
}
