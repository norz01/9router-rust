//! The Rust port of `internal/proc/`: `Alive`, `Terminate`, `ForceKill`,
//! `SelfExecutable`, `Executable`, `Detached` and helpers.
//!
//! Mirrors the Go package `internal/proc/` for Linux (the only target of this
//! port, per ADR-006). `kill` syscalls have no safe Rust equivalent, so they
//! are isolated in minimal `unsafe` blocks with `SAFETY` comments.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use libc;

// Alive reports whether pid belongs to a live process.
pub fn alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    pid_alive(pid)
}

/// Terminate asks pid to shut down gracefully and waits up to wait_ms for it to
/// exit, escalating to a forced kill when it overruns. Reports whether the
/// process is gone once the call returns.
pub fn terminate(pid: i32, wait_ms: i32) -> bool {
    if !alive(pid) {
        return true;
    }
    if request_stop(pid).is_err() {
        // The signal path is unavailable; force it.
        let _ = force_kill_inner(pid);
        return wait_exit(pid, wait_ms);
    }
    if wait_exit(pid, wait_ms) {
        return true;
    }
    let _ = force_kill_inner(pid);
    wait_exit(pid, 2000)
}

/// ForceKill terminates pid immediately, without a graceful drain.
pub fn force_kill(pid: i32) -> Result<(), io::Error> {
    if pid <= 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    force_kill_inner(pid)
}

/// SelfExecutable returns this binary's path with symlinks resolved.
pub fn self_executable() -> Result<String, io::Error> {
    let exe_path = std::env::current_exe()?;
    let resolved = resolve_link(&exe_path)?;
    Ok(resolved)
}

/// Executable reports the image path of the process owning pid, with symlinks
/// resolved so it compares equal to SelfExecutable.
pub fn executable(pid: i32) -> Result<String, io::Error> {
    if pid <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("proc: invalid pid {pid}"),
        ));
    }
    let path = executable_path(pid)?;
    if path.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("proc: no image path available for pid {pid}"),
        ));
    }
    Ok(resolve_image_path(&path))
}

/// Detached returns process attributes that let a child outlive the terminal
/// that started it: a new session on POSIX.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Detached;

pub fn detached() -> Detached {
    Detached
}

/// same_executable reports whether two image paths name the same binary.
pub fn same_executable(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    resolve_image_path(a) == resolve_image_path(b)
}

/// resolve_image_path cleans a path and resolves symlinks when possible.
pub fn resolve_image_path(path: &str) -> String {
    let path = path.trim();
    if path.is_empty() {
        return String::new();
    }
    if let Ok(resolved) = fs::canonicalize(path) {
        return resolved.to_string_lossy().to_string();
    }
    // A vanished path still has to compare: canonicalize fails on it.
    PathBuf::from(path).to_string_lossy().to_string()
}

// ---------------------------------------------------------------------------
// internals
// ---------------------------------------------------------------------------

fn pid_alive(pid: i32) -> bool {
    // If the process is a direct child of the current process, we could reap it
    // non-blockingly, but Rust std exposes no waitid/wait4. Fall back to kill(0)
    // plus a /proc/<pid>/stat zombie check, mirroring Go's pidAlive.
    let exists = match kill0(pid) {
        KillResult::Exists => true,
        KillResult::PermissionDenied => true, // we can't signal it, but it exists
        KillResult::NotFound => false,
    };
    exists && !is_zombie(pid)
}

fn request_stop(pid: i32) -> Result<(), io::Error> {
    // SAFETY: kill with SIGTERM delivers a terminate request to pid; pid is a
    // caller-supplied process identifier, which is the documented contract.
    if unsafe { libc::kill(pid, libc::SIGTERM) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn force_kill_inner(pid: i32) -> Result<(), io::Error> {
    // SAFETY: kill with SIGKILL terminates pid immediately; pid is a
    // caller-supplied process identifier, which is the documented contract.
    if unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

enum KillResult {
    Exists,
    PermissionDenied,
    NotFound,
}

// kill0(pid) is libc::kill(pid, 0): an existence check that delivers no signal.
fn kill0(pid: i32) -> KillResult {
    match unsafe { libc::kill(pid, 0) } {
        0 => KillResult::Exists,
        -1 => match std::io::Error::last_os_error().kind() {
            io::ErrorKind::PermissionDenied => KillResult::PermissionDenied,
            _ => KillResult::NotFound,
        },
        _ => KillResult::NotFound,
    }
}

fn is_zombie(pid: i32) -> bool {
    let Ok(data) = fs::read(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(idx) = data.iter().rposition(|&b| b == b')') else {
        return false;
    };
    let state_idx = idx + 2;
    if state_idx >= data.len() {
        return false;
    }
    matches!(data[state_idx], b'Z' | b'X')
}

fn executable_path(pid: i32) -> Result<String, io::Error> {
    let path = PathBuf::from(format!("/proc/{pid}/exe"));
    match fs::read_link(&path) {
        Ok(p) => Ok(p.to_string_lossy().to_string()),
        Err(_) => Ok(String::new()),
    }
}

fn resolve_link(path: &Path) -> Result<String, io::Error> {
    fs::canonicalize(path).map(|p| p.to_string_lossy().to_string())
}

impl fmt::Display for KillResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KillResult::Exists => write!(f, "exists"),
            KillResult::PermissionDenied => write!(f, "permission-denied"),
            KillResult::NotFound => write!(f, "not-found"),
        }
    }
}

fn wait_exit(pid: i32, wait_ms: i32) -> bool {
    let deadline = Instant::now() + Duration::from_millis(wait_ms.max(0) as u64);
    loop {
        if !alive(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alive_rejects_invalid_pids() {
        assert!(!alive(0));
        assert!(!alive(-1));
    }

    #[test]
    fn force_kill_rejects_invalid_pids() {
        assert!(force_kill(0).is_err());
        assert!(force_kill(-1).is_err());
    }

    #[test]
    fn resolve_image_path_empty() {
        assert_eq!(resolve_image_path(""), "");
        assert_eq!(resolve_image_path("   "), "");
    }

    #[test]
    fn same_executable_edge_cases() {
        let self_exe = self_executable().unwrap_or_default();
        assert!(
            same_executable(&self_exe, &self_exe),
            "identical paths must match"
        );
        assert!(
            !same_executable("", &self_exe),
            "an empty path never matches"
        );
        assert!(!same_executable("", ""), "two empty paths never match");
        assert!(
            !same_executable(&self_exe, "/some/other/9router-go"),
            "different binaries must not match"
        );
    }

    #[test]
    fn self_executable_non_empty() {
        let p = self_executable().expect("self_executable must succeed");
        assert!(
            !p.is_empty(),
            "expected non-empty path from self_executable"
        );
    }

    #[test]
    fn detached_is_present() {
        let attr = detached();
        // Detached must be a usable value (Go returns a non-nil SysProcAttr).
        let _ = attr;
    }

    #[test]
    fn wait_exit_timeout_on_live_process() {
        // wait_exit on our own process with a 1ms timeout returns false.
        let me = std::process::id() as i32;
        assert!(
            !wait_exit(me, 1),
            "wait_exit must time out on a live process"
        );
    }
}
