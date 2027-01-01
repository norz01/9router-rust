//! The Rust port of `internal/proc/`: process lifecycle primitives for Linux.
//!
//! Mirrors the Go package `internal/proc/`:
//!   - `Alive(pid)` — reports whether pid belongs to a live process.
//!   - `Terminate(pid, wait_ms)` — graceful stop (SIGTERM) with a wait, then
//!     forced kill (SIGKILL) on overrun; reports whether the process is gone.
//!   - `ForceKill(pid)` — terminates pid immediately.
//!   - `SelfExecutable()` — this binary's path with symlinks resolved.
//!   - `Executable(pid)` — the image path of the process owning pid (Linux
//!     `/proc/<pid>/exe`), symlinks resolved.
//!   - `Detached()` — process attributes that let a child outlive its terminal
//!     (a new session on POSIX).
//!   - `same_executable(a, b)` / `resolve_image_path(path)` / `wait_exit(...)`.
//!
//! `kill` syscalls have no safe Rust equivalent, so they are isolated in
//! minimal `unsafe` blocks, each with a `SAFETY` comment.

pub mod port;

pub use port::{
    Detached, alive, detached, executable, force_kill, same_executable, self_executable, terminate,
};
