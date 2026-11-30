//! The Rust port of `internal/daemon`.
//!
//! Daemon lifecycle management: start/stop/restart the 9router gateway as a
//! background process, manage PID files, and check runtime status.

pub mod port;

pub use port::{
    dir, is_background_process, log_path, log_tail, pid_file, register_pid,
    restart, running_pid, start, stop, unregister_pid,
};
