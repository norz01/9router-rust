//! The Rust port of `internal/log/`: structured leveled logging, in-memory
//! console capture, and rotating file output.

use std::io::Write as IoWrite;
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::Map;
use serde_json::Value;
use std::os::unix::fs::FileExt;

// ---------------------------------------------------------------------------
// constants
// ---------------------------------------------------------------------------

pub const CONSOLE_MAX_LINES: usize = 200;
pub const CONSOLE_BUF_SIZE: usize = 256;

pub const DEFAULT_APP_LOG_MAX_FILE_SIZE: i64 = 50 << 20;
pub const DEFAULT_APP_LOG_RETENTION: i32 = 7;
pub const DEFAULT_APP_LOG_MAX_FILES: i32 = 20;
pub const DEFAULT_APP_LOG_CHECK_MILLIS: i64 = 60_000;
pub const TAIL_INITIAL_WINDOW_BYTES: i64 = 256 << 10;
pub const TAIL_MAX_SCAN_BYTES: i64 = 8 << 20;

// ---------------------------------------------------------------------------
// ConsoleEntry / ConsoleEvent
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ConsoleEntry {
    pub time: SystemTime,
    pub level: Level,
    pub line: String,
}

#[derive(Clone, Debug)]
pub struct ConsoleEvent {
    pub kind: String, // "line" | "clear"
    pub entry: ConsoleEntry,
}

// ---------------------------------------------------------------------------
// console state (in-memory ring + live subscribers)
// ---------------------------------------------------------------------------

static CONSOLE_STATE: OnceLock<Mutex<ConsoleState>> = OnceLock::new();

fn console_state() -> &'static Mutex<ConsoleState> {
    CONSOLE_STATE.get_or_init(|| Mutex::new(ConsoleState::new()))
}

struct ConsoleState {
    logs: Vec<ConsoleEntry>,
    subs: HashMap<i32, std::sync::mpsc::Sender<ConsoleEvent>>,
    next: i32,
}

use std::collections::HashMap;

impl ConsoleState {
    fn new() -> Self {
        ConsoleState {
            logs: Vec::new(),
            subs: HashMap::new(),
            next: 0,
        }
    }
}

fn capture_console(level: Level, raw: &str) {
    let entry = ConsoleEntry {
        time: SystemTime::now(),
        level,
        line: strip_ansi(raw),
    };
    let subs: Vec<std::sync::mpsc::Sender<ConsoleEvent>> = {
        let mut st = console_state()
            .lock()
            .expect("console lock is never poisoned");
        st.logs.push(entry.clone());
        if st.logs.len() > CONSOLE_MAX_LINES {
            let drop = st.logs.len() - CONSOLE_MAX_LINES;
            st.logs.drain(..drop);
        }
        st.subs.values().cloned().collect()
    };
    for ch in subs {
        let _ = ch.send(ConsoleEvent {
            kind: "line".to_string(),
            entry: entry.clone(),
        });
    }
}

pub fn console_entries() -> Vec<ConsoleEntry> {
    let st = console_state()
        .lock()
        .expect("console lock is never poisoned");
    st.logs.clone()
}

pub fn clear_console_logs() {
    let subs: Vec<std::sync::mpsc::Sender<ConsoleEvent>> = {
        let mut st = console_state()
            .lock()
            .expect("console lock is never poisoned");
        st.logs.clear();
        st.subs.values().cloned().collect()
    };
    for ch in subs {
        let _ = ch.send(ConsoleEvent {
            kind: "clear".to_string(),
            entry: ConsoleEntry {
                time: SystemTime::now(),
                level: Level::Info,
                line: String::new(),
            },
        });
    }
}

pub fn subscribe_console() -> (
    std::sync::mpsc::Receiver<ConsoleEvent>,
    Box<dyn Fn() + Send>,
) {
    let mut st = console_state()
        .lock()
        .expect("console lock is never poisoned");
    let id = st.next;
    st.next += 1;
    let (tx, rx) = std::sync::mpsc::channel();
    st.subs.insert(id, tx);
    let cancel = move || {
        let mut st = console_state()
            .lock()
            .expect("console lock is never poisoned");
        st.subs.remove(&id);
    };
    (rx, Box::new(cancel))
}

// ---------------------------------------------------------------------------
// Level
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

pub const LEVEL_DEBUG: Level = Level::Debug;
pub const LEVEL_INFO: Level = Level::Info;
pub const LEVEL_WARN: Level = Level::Warn;
pub const LEVEL_ERROR: Level = Level::Error;

pub struct RequestIDContextKey;

#[expect(non_upper_case_globals, reason = "mirrors Go's RequestIDKey")]
pub const RequestIDKey: RequestIDContextKey = RequestIDContextKey;

impl Level {
    pub fn as_str(&self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

static LEVEL_STATE: OnceLock<RwLock<LevelState>> = OnceLock::new();

fn level_state() -> &'static RwLock<LevelState> {
    LEVEL_STATE.get_or_init(|| RwLock::new(LevelState::new()))
}

struct LevelState {
    current_level: Level,
    is_json_format: bool,
    color_enabled: bool,
}

impl LevelState {
    fn new() -> Self {
        let mut current_level = Level::Info;
        if let Ok(lvl) = std::env::var("LOG_LEVEL") {
            if let (l, true) = parse_level_raw(&lvl) {
                current_level = l;
            }
        }
        let is_json_format = std::env::var("LOG_FORMAT")
            .map(|v| v.to_lowercase() == "json")
            .unwrap_or(false);
        let no_color = std::env::var("NO_COLOR")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        let color_enabled = !no_color && !is_json_format;
        LevelState {
            current_level,
            is_json_format,
            color_enabled,
        }
    }
}

pub fn set_level(l: Level) {
    let mut st = level_state().write().expect("level lock is never poisoned");
    st.current_level = l;
}

pub fn get_level() -> Level {
    let st = level_state().read().expect("level lock is never poisoned");
    st.current_level
}

pub fn level_string() -> String {
    let st = level_state().read().expect("level lock is never poisoned");
    st.current_level.as_str().to_string()
}

pub fn parse_level(s: &str) -> (Level, bool) {
    parse_level_raw(s)
}

fn parse_level_raw(s: &str) -> (Level, bool) {
    match s.trim().to_lowercase().as_str() {
        "debug" => (Level::Debug, true),
        "info" => (Level::Info, true),
        "warn" => (Level::Warn, true),
        "error" => (Level::Error, true),
        _ => (Level::Info, false),
    }
}

pub fn set_json_format(enable: bool) {
    let mut st = level_state().write().expect("level lock is never poisoned");
    st.is_json_format = enable;
}

fn should_log(l: Level) -> bool {
    let st = level_state().read().expect("level lock is never poisoned");
    l as i32 >= st.current_level as i32
}

fn color_enabled() -> bool {
    let st = level_state().read().expect("level lock is never poisoned");
    st.color_enabled
}

fn level_prefix(l: Level) -> &'static str {
    match l {
        Level::Debug => "DBG",
        Level::Info => "INF",
        Level::Warn => "WRN",
        Level::Error => "ERR",
    }
}

fn level_color(l: Level) -> &'static str {
    match l {
        Level::Debug => "\u{1b}[36m", // cyan
        Level::Info => "\u{1b}[32m",  // green
        Level::Warn => "\u{1b}[33m",  // yellow
        Level::Error => "\u{1b}[31m", // red
    }
}

const COLOR_RESET: &str = "\u{1b}[0m";

// ---------------------------------------------------------------------------
// MaskSecret / redactSecrets
// ---------------------------------------------------------------------------

pub fn mask_secret(secret: &str) -> String {
    if secret.len() <= 8 {
        return "***".to_string();
    }
    let end = secret.len() - 4;
    format!("{}...{}", &secret[..4], &secret[end..])
}

static SECRET_VALUE_PATTERN: OnceLock<Regex> = OnceLock::new();

fn secret_pattern() -> &'static Regex {
    SECRET_VALUE_PATTERN.get_or_init(|| {
        Regex::new(r#"(?i)((?:api[_-]?key|access[_-]?token|refresh[_-]?token|token|secret|password|authorization)["']?\s*[:=]\s*"?(?:bearer\s+)?)([A-Za-z0-9._~+/=-]{8,})"#)
            .expect("secret pattern is valid")
    })
}

pub fn redact_secrets(line: &str) -> String {
    secret_pattern().replace_all(line, "$1***").to_string()
}

fn strip_ansi(line: &str) -> String {
    if !line.contains("\u{1b}[") {
        return line.to_string();
    }
    static ANSI_SGR: OnceLock<Regex> = OnceLock::new();
    let re = ANSI_SGR.get_or_init(|| Regex::new(r"\u{1b}\[[0-9;]*m").expect("ansi regex valid"));
    re.replace_all(line, "").to_string()
}

// ---------------------------------------------------------------------------
// output sink (mirrors Go's log package output)
// ---------------------------------------------------------------------------

static OUTPUT: OnceLock<Mutex<Box<dyn IoWrite + Send>>> = OnceLock::new();

fn output_sink() -> &'static Mutex<Box<dyn IoWrite + Send>> {
    OUTPUT.get_or_init(|| Mutex::new(Box::new(std::io::stderr())))
}

pub fn set_output(w: Box<dyn IoWrite + Send>) {
    if let Ok(mut sink) = output_sink().lock() {
        *sink = w;
    }
}

fn println_to_sink(line: &str) {
    if let Ok(mut sink) = output_sink().lock() {
        let _ = sink.write_all(line.as_bytes());
        let _ = sink.write_all(b"\n");
    }
}

// ---------------------------------------------------------------------------
// leveled output
// ---------------------------------------------------------------------------

pub fn debug(tag: &str, msg: &str, kv: &[Value]) {
    if !should_log(Level::Debug) {
        return;
    }
    output(Level::Debug, tag, msg, kv);
}

pub fn info(tag: &str, msg: &str, kv: &[Value]) {
    if !should_log(Level::Info) {
        return;
    }
    output(Level::Info, tag, msg, kv);
}

pub fn warn(tag: &str, msg: &str, kv: &[Value]) {
    if !should_log(Level::Warn) {
        return;
    }
    output(Level::Warn, tag, msg, kv);
}

pub fn error(tag: &str, msg: &str, kv: &[Value]) {
    if !should_log(Level::Error) {
        return;
    }
    output(Level::Error, tag, msg, kv);
}

pub fn info_enabled() -> bool {
    should_log(Level::Info)
}

pub fn debug_ctx(ctx: Option<&dyn std::any::Any>, tag: &str, msg: &str, kv: &[Value]) {
    if !should_log(Level::Debug) {
        return;
    }
    output_ctx(ctx, Level::Debug, tag, msg, kv);
}

pub fn info_ctx(ctx: Option<&dyn std::any::Any>, tag: &str, msg: &str, kv: &[Value]) {
    if !should_log(Level::Info) {
        return;
    }
    output_ctx(ctx, Level::Info, tag, msg, kv);
}

pub fn warn_ctx(ctx: Option<&dyn std::any::Any>, tag: &str, msg: &str, kv: &[Value]) {
    if !should_log(Level::Warn) {
        return;
    }
    output_ctx(ctx, Level::Warn, tag, msg, kv);
}

pub fn error_ctx(ctx: Option<&dyn std::any::Any>, tag: &str, msg: &str, kv: &[Value]) {
    if !should_log(Level::Error) {
        return;
    }
    output_ctx(ctx, Level::Error, tag, msg, kv);
}

fn output_ctx(ctx: Option<&dyn std::any::Any>, l: Level, tag: &str, msg: &str, kv: &[Value]) {
    if let Some(c) = ctx {
        if let Some(req_id) = c.downcast_ref::<String>() {
            if !req_id.is_empty() {
                let mut new_kv: Vec<Value> = Vec::with_capacity(kv.len() + 2);
                new_kv.push(Value::String("req_id".to_string()));
                new_kv.push(Value::String(req_id.clone()));
                new_kv.extend_from_slice(kv);
                output(l, tag, msg, &new_kv);
                return;
            }
        }
    }
    output(l, tag, msg, kv);
}

fn output(l: Level, tag: &str, msg: &str, kv: &[Value]) {
    let st = level_state().read().expect("level lock is never poisoned");
    let json_mode = st.is_json_format;
    drop(st);

    if json_mode {
        let mut map: Map<String, Value> = Map::new();
        map.insert(
            "time".to_string(),
            Value::String(format_rfc3339_nano(SystemTime::now())),
        );
        map.insert(
            "level".to_string(),
            Value::String(level_prefix(l).to_string()),
        );
        map.insert("tag".to_string(), Value::String(tag.to_string()));
        map.insert("msg".to_string(), Value::String(msg.to_string()));
        if !kv.is_empty() {
            for i in (0..kv.len()).step_by(2) {
                let key: String = kv[i]
                    .as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{}", kv[i]));
                let val = kv.get(i + 1).cloned().unwrap_or(Value::Null);
                map.insert(key, val);
            }
        }
        if let Ok(b) = serde_json::to_string(&map) {
            let line = redact_secrets(&b);
            capture_console(l, &line);
            println_to_sink(&line);
            return;
        }
    }

    let prefix = level_prefix(l);
    let mut b = String::with_capacity(prefix.len() + tag.len() + msg.len() + 80);
    if color_enabled() {
        b.push_str(level_color(l));
    }
    b.push_str(prefix);
    if color_enabled() {
        b.push_str(COLOR_RESET);
    }
    b.push_str(" [");
    b.push_str(tag);
    b.push_str("] ");
    b.push_str(msg);

    if !kv.is_empty() {
        for i in (0..kv.len()).step_by(2) {
            b.push(' ');
            let key: &str = kv[i].as_str().unwrap_or("");
            b.push_str(key);
            b.push('=');
            b.push_str(&format!(
                "{}",
                kv.get(i + 1).cloned().unwrap_or(Value::Null)
            ));
        }
    }

    let line = redact_secrets(&b);
    capture_console(l, &line);
    println_to_sink(&line);
}

// ---------------------------------------------------------------------------
// time formatting
// ---------------------------------------------------------------------------

fn format_rfc3339_nano(t: SystemTime) -> String {
    let dur = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let dt = unix_secs_to_utc(dur.as_secs());
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}Z",
        dt.year,
        dt.month,
        dt.day,
        dt.hour,
        dt.minute,
        dt.second,
        dur.subsec_nanos()
    )
}

struct UtcTime {
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
}

fn unix_secs_to_utc(secs: u64) -> UtcTime {
    let mut days = secs / 86400;
    let secs_of_day = secs % 86400;
    let mut year = 1970;
    loop {
        let days_in_year = if is_leap(year) { 366 } else { 365 };
        if days < days_in_year {
            break;
        }
        days -= days_in_year;
        year += 1;
    }
    let leap = is_leap(year);
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 0;
    for &md in &month_days {
        if days < md {
            break;
        }
        days -= md;
        month += 1;
    }
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    UtcTime {
        year,
        month: month + 1,
        day: (days + 1) as u32,
        hour: hour as u32,
        minute: minute as u32,
        second: second as u32,
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

// ---------------------------------------------------------------------------
// rotating file output
// ---------------------------------------------------------------------------

pub struct AppLogWriter {
    file: Mutex<std::fs::File>,
    path: String,
    reopen: Mutex<bool>,
}

impl AppLogWriter {
    pub fn write(&self, p: &[u8]) -> std::io::Result<usize> {
        let mut f = self
            .file
            .lock()
            .expect("app log writer lock is never poisoned");
        f.write(p)
    }

    pub fn rotate_once(&self, max_size: i64, retention_days: i32, max_files: i32, now: SystemTime) {
        let _m = file_mu().lock().expect("fileMu is never poisoned");
        let _ = self.rotate(max_size, now);
        cleanup_old_rotated_files(&self.path, retention_days, now);
        cleanup_overflow_rotated_files(&self.path, max_files);
    }

    fn rotate(&self, max_size: i64, now: SystemTime) -> bool {
        let mut reopen = self.reopen.lock().expect("reopen lock is never poisoned");
        if !*reopen && rotate_if_needed(&self.path, max_size, now).is_empty() {
            return true;
        }
        match open_app_log_writer(&self.path) {
            Ok(f) => {
                *reopen = false;
                *self.file.lock().expect("file lock is never poisoned") = f;
                true
            }
            Err(_) => {
                *reopen = true;
                false
            }
        }
    }
}

static FILE_MU: Mutex<()> = Mutex::new(());
static APP_LOG_FILE: OnceLock<Mutex<Option<AppLogWriter>>> = OnceLock::new();

fn file_mu() -> &'static Mutex<()> {
    &FILE_MU
}

pub fn open_app_log_file(path: &str) -> std::io::Result<()> {
    let _m = file_mu().lock().expect("fileMu is never poisoned");
    if APP_LOG_FILE
        .get()
        .map(|g| g.lock().expect("lock").is_some())
        .unwrap_or(false)
    {
        return Ok(());
    }
    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(std::io::Error::other)?;
        }
    }
    let max_size =
        parse_app_log_file_size(&std::env::var("APP_LOG_MAX_FILE_SIZE").unwrap_or_default());
    let retention_days = parse_positive_int_env(
        &std::env::var("APP_LOG_RETENTION_DAYS").unwrap_or_default(),
        DEFAULT_APP_LOG_RETENTION,
    );
    let max_files = parse_positive_int_env(
        &std::env::var("APP_LOG_MAX_FILES").unwrap_or_default(),
        DEFAULT_APP_LOG_MAX_FILES,
    );
    let interval = std::time::Duration::from_millis(parse_positive_int_env(
        &std::env::var("APP_LOG_ROTATION_CHECK_INTERVAL_MS").unwrap_or_default(),
        DEFAULT_APP_LOG_CHECK_MILLIS as i32,
    ) as u64);

    let now = SystemTime::now();
    let _ = rotate_if_needed(path, max_size, now);
    cleanup_old_rotated_files(path, retention_days, now);
    cleanup_overflow_rotated_files(path, max_files);

    let f = open_app_log_writer(path)?;
    let w = AppLogWriter {
        file: Mutex::new(f),
        path: path.to_string(),
        reopen: Mutex::new(false),
    };
    APP_LOG_FILE.set(Mutex::new(Some(w))).ok();
    set_output(Box::new(SinkWriter));

    let path_owned = path.to_string();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(interval);
            if let Some(slot) = APP_LOG_FILE.get() {
                if let Ok(w) = slot.lock() {
                    if let Some(w) = w.as_ref() {
                        w.rotate_once(max_size, retention_days, max_files, SystemTime::now());
                    }
                }
            }
        }
    });
    let _ = path_owned;
    Ok(())
}

pub fn close_app_log_file() {
    let _m = file_mu().lock().expect("fileMu is never poisoned");
    if let Some(slot) = APP_LOG_FILE.get() {
        if let Ok(mut w) = slot.lock() {
            *w = None;
        }
    }
    set_output(Box::new(std::io::stderr()));
}

pub fn app_log_file_path() -> String {
    APP_LOG_FILE
        .get()
        .and_then(|g| g.lock().ok())
        .and_then(|slot| slot.as_ref().map(|w| w.path.clone()))
        .unwrap_or_default()
}

pub fn tail_file_lines(path: &str, limit: i32) -> Vec<String> {
    if limit <= 0 {
        return Vec::new();
    }
    let Ok(f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(info) = f.metadata() else {
        return Vec::new();
    };
    let size = info.len();
    if size == 0 {
        return Vec::new();
    }
    let mut window: u64 = TAIL_INITIAL_WINDOW_BYTES as u64;
    if window > size {
        window = size;
    }
    loop {
        let start = size - window;
        let read_len = size - start;
        let mut buf = vec![0u8; read_len as usize];
        match f.read_at(&mut buf, start) {
            Ok(n) => buf.truncate(n),
            Err(_) => return Vec::new(),
        }
        let mut text = String::from_utf8_lossy(&buf).to_string();
        if start > 0 {
            if let Some(idx) = text.find('\n') {
                text = text[idx + 1..].to_string();
            } else {
                return Vec::new();
            }
        }
        let mut lines: Vec<String> = text
            .split('\n')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        if lines.len() >= limit as usize || start == 0 || read_len >= TAIL_MAX_SCAN_BYTES as u64 {
            if lines.len() > limit as usize {
                lines = lines[lines.len() - limit as usize..].to_vec();
            }
            return lines;
        }
        window = (window * 2).min(size);
    }
}

pub fn rotate_if_needed(path: &str, max_size: i64, now: SystemTime) -> String {
    let Ok(info) = std::fs::metadata(path) else {
        return String::new();
    };
    if info.len() < max_size as u64 {
        return String::new();
    }
    let rotated = rotated_path(path, now);
    if rename_app_log(path, &rotated) {
        rotated
    } else {
        String::new()
    }
}

pub fn rotated_path(path: &str, now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let dt = unix_secs_to_utc(dur.as_secs());
    let ext = std::path::Path::new(path)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let base = std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    std::path::Path::new(
        std::path::Path::new(path)
            .parent()
            .unwrap_or(std::path::Path::new("")),
    )
    .join(format!(
        "{}.{:04}{:02}{:02}_{:02}{:02}{:02}{}",
        base, dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second, ext
    ))
    .to_string_lossy()
    .to_string()
}

fn cleanup_old_rotated_files(path: &str, retention_days: i32, now: SystemTime) {
    if retention_days <= 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(
        std::path::Path::new(path)
            .parent()
            .unwrap_or(std::path::Path::new("")),
    ) else {
        return;
    };
    let base = std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default()
        .to_string();
    let ext = std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy())
        .unwrap_or_default();
    let active_name = std::path::Path::new(path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let cutoff = now - std::time::Duration::from_secs(retention_days as u64 * 24 * 3600);
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == active_name {
            continue;
        }
        if !name.starts_with(&format!("{base}.")) || !name.ends_with(&format!(".{ext}")) {
            continue;
        }
        let Ok(info) = entry.metadata() else {
            continue;
        };
        let Ok(mod_time) = info.modified() else {
            continue;
        };
        if mod_time < cutoff {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn cleanup_overflow_rotated_files(path: &str, max_files: i32) {
    if max_files <= 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(
        std::path::Path::new(path)
            .parent()
            .unwrap_or(std::path::Path::new("")),
    ) else {
        return;
    };
    let base = std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default()
        .to_string();
    let ext = std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy())
        .unwrap_or_default();
    let mut files: Vec<(String, SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with(&format!("{base}.")) || !name.ends_with(&format!(".{ext}")) {
            continue;
        }
        let Ok(info) = entry.metadata() else {
            continue;
        };
        let Ok(mod_time) = info.modified() else {
            continue;
        };
        files.push((entry.path().to_string_lossy().to_string(), mod_time));
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (name, _) in files.iter().skip(max_files as usize) {
        let _ = std::fs::remove_file(name);
    }
}

fn parse_app_log_file_size(raw: &str) -> i64 {
    let raw = raw.trim();
    if raw.is_empty() {
        return DEFAULT_APP_LOG_MAX_FILE_SIZE;
    }
    let lower = raw.to_lowercase();
    let mut mult: i64 = 1;
    let s = if let Some(s) = lower.strip_suffix("kb") {
        mult = 1024;
        s
    } else if let Some(s) = lower.strip_suffix("mb") {
        mult = 1024 * 1024;
        s
    } else if let Some(s) = lower.strip_suffix("gb") {
        mult = 1024 * 1024 * 1024;
        s
    } else if let Some(s) = lower.strip_suffix("k") {
        mult = 1024;
        s
    } else if let Some(s) = lower.strip_suffix("m") {
        mult = 1024 * 1024;
        s
    } else if let Some(s) = lower.strip_suffix("g") {
        mult = 1024 * 1024 * 1024;
        s
    } else {
        lower.as_str()
    };
    let n: i64 = match s.trim().parse() {
        Ok(n) if n > 0 => n,
        _ => return DEFAULT_APP_LOG_MAX_FILE_SIZE,
    };
    n * mult
}

fn parse_positive_int_env(raw: &str, fallback: i32) -> i32 {
    match raw.trim().parse::<i32>() {
        Ok(n) if n > 0 => n,
        _ => fallback,
    }
}

fn open_app_log_writer(path: &str) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn rename_app_log(path: &str, archive: &str) -> bool {
    match std::fs::symlink_metadata(archive) {
        Ok(_) => false,
        Err(_) => std::fs::rename(path, archive).is_ok(),
    }
}

struct SinkWriter;

impl IoWrite for SinkWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        std::io::stdout().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stdout().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn lock_tests() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn reset_state() {
        set_level(LEVEL_INFO);
        set_json_format(false);
        clear_console_logs();
        set_output(Box::new(std::io::stderr()));
    }

    #[test]
    fn test_mask_secret() {
        let _g = lock_tests();
        let cases = [
            ("short", "***"),
            ("sk-proj-1234567890", "sk-p...7890"),
            ("12345678", "***"),
            ("123456789", "1234...6789"),
        ];
        for (input, want) in cases {
            assert_eq!(mask_secret(input), want, "mask_secret({input:?})");
        }
    }

    #[test]
    fn test_redact_secrets() {
        let _g = lock_tests();
        let cases = [
            (r#"{"msg":"ok"}"#, r#"{"msg":"ok"}"#),
            (
                r#"{"apiKey":"abcdef123456","model":"x"}"#,
                r#"{"apiKey":"***","model":"x"}"#,
            ),
            (
                "authorization=Bearer abcdef1234567890",
                "authorization=Bearer ***",
            ),
            (r#"password: "hunter2hunter2""#, "password: \"***\""),
        ];
        for (input, want) in cases {
            assert_eq!(redact_secrets(input), want, "redact_secrets({input:?})");
        }
    }

    #[test]
    fn test_console_entries_buffer_and_clear() {
        let _g = lock_tests();
        reset_state();
        clear_console_logs();
        info("test", "first line", &[]);
        info("test", "second line", &[]);

        let entries = console_entries();
        assert!(entries.iter().any(|e| e.line.contains("first line")));
        assert!(entries.iter().any(|e| e.line.contains("second line")));

        clear_console_logs();
        assert_eq!(
            console_entries().len(),
            0,
            "expected empty buffer after clear"
        );
    }

    #[test]
    fn test_console_entries_ring_bounded() {
        let _g = lock_tests();
        reset_state();
        clear_console_logs();
        for _ in 0..CONSOLE_MAX_LINES + 50 {
            info("test", "line", &[]);
        }
        let entries = console_entries();
        assert!(
            entries.len() <= CONSOLE_MAX_LINES,
            "ring buffer exceeded cap: {} > {}",
            entries.len(),
            CONSOLE_MAX_LINES
        );
    }

    #[test]
    fn test_console_entries_records_emitter_level() {
        let _g = lock_tests();
        reset_state();
        clear_console_logs();
        set_level(LEVEL_DEBUG);
        debug("test", "a debug line", &[]);
        info("test", "an info line", &[]);
        warn("test", "a warn line", &[]);
        error("test", "an error line", &[]);
        set_level(LEVEL_INFO);

        let entries = console_entries();
        let mut levels: Vec<Level> = entries.iter().map(|e| e.level).collect();
        levels.sort();
        let mut want = vec![LEVEL_DEBUG, LEVEL_INFO, LEVEL_WARN, LEVEL_ERROR];
        want.sort();
        assert_eq!(levels, want, "expected all four levels to be recorded");
    }

    struct TestSink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl IoWrite for TestSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn test_json_log_output() {
        let _g = lock_tests();
        reset_state();
        set_json_format(true);
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        set_output(Box::new(TestSink(buf.clone())));

        let req_id = "req_test123".to_string();
        info_ctx(
            Some(&req_id as &dyn std::any::Any),
            "test",
            "hello JSON log",
            &[
                Value::String("key".to_string()),
                Value::String("value".to_string()),
            ],
        );
        set_json_format(false);

        let output = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
        assert!(
            output.contains(r#"tag":"test"#),
            "expected tag JSON in output, got: {output}"
        );
        assert!(
            output.contains(r#"req_id":"req_test123"#),
            "expected req_id JSON in output, got: {output}"
        );
    }

    #[test]
    fn test_level_string_and_parse() {
        let _g = lock_tests();
        reset_state();
        assert_eq!(level_string(), "info");
        assert_eq!(parse_level("debug").0, LEVEL_DEBUG);
        assert_eq!(parse_level("WARN").0, LEVEL_WARN);
        assert!(!parse_level("bogus").1);
        assert!(parse_level("debug").1);
    }

    #[test]
    fn test_info_enabled_follows_level() {
        let _g = lock_tests();
        reset_state();
        set_level(LEVEL_WARN);
        assert!(!info_enabled());
        set_level(LEVEL_INFO);
        assert!(info_enabled());
    }
}
