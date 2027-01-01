//! The Rust port of `internal/log/`: structured leveled logging, in-memory
//! console capture, and rotating file output.
//!
//! Mirrors the Go package `internal/log/`:
//!   - `Level`, `SetLevel`/`GetLevel`, `ParseLevel`, `LevelString`, `SetJSONFormat`.
//!   - `Debug`/`Info`/`Warn`/`Error` and `*Ctx` variants (request ID from context).
//!   - `MaskSecret` / `redactSecrets` — credential redaction in log lines.
//!   - `ConsoleEntry` / `ConsoleEntries` / `ClearConsoleLogs` / `SubscribeConsole`.
//!   - `OpenAppLogFile` / `CloseAppLogFile` / `TailFileLines` — rotating file sink.

#![forbid(unsafe_code)]

pub mod port;

pub use port::{
    app_log_file_path, close_app_log_file, console_entries, debug, debug_ctx, error, error_ctx,
    info, info_ctx, info_enabled, level_string, mask_secret, open_app_log_file, parse_level,
    redact_secrets, set_json_format, set_level, subscribe_console, tail_file_lines, warn, warn_ctx,
};

pub use port::{
    ConsoleEntry, LEVEL_DEBUG, LEVEL_ERROR, LEVEL_INFO, LEVEL_WARN, Level, RequestIDContextKey,
    RequestIDKey,
};
