//! The Rust port of `internal/log`.
//!
//! Console log capture, level management, and secret masking for the 9router proxy.

pub mod port;

pub use port::{
    clear_console_logs, console_entries, get_level, level_string, mask_secret,
    parse_level, set_json_format, set_level,
};
