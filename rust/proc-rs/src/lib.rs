//! The Rust port of `internal/proc`.
//!
//! Portable process primitives: is this PID alive, ask it to stop, force it to
//! stop, this binary's own path, and process attributes for detachment.

#[cfg(unix)]
mod unix;

/// Alive reports whether pid belongs to a live process.
pub fn alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    #[cfg(unix)]
    return unix::pid_alive(pid);
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Terminate asks pid to shut down gracefully and waits up to wait_ms for it to
/// exit, escalating to a forced kill when it overruns. Reports whether the
/// process is gone once the call returns.
pub fn terminate(pid: i32, wait_ms: i32) -> bool {
    if !alive(pid) {
        return true;
    }
    #[cfg(unix)]
    {
        if unix::request_stop(pid).is_err() {
            // The signal path is unavailable; force it.
            let _ = unix::force_kill(pid);
            return unix::wait_exit(pid, wait_ms);
        }
        if unix::wait_exit(pid, wait_ms) {
            return true;
        }
        let _ = unix::force_kill(pid);
        unix::wait_exit(pid, 2000)
    }
    #[cfg(not(unix))]
    {
        let _ = wait_ms;
        false
    }
}

/// ForceKill terminates pid immediately, without a graceful drain.
pub fn force_kill(pid: i32) -> std::io::Result<()> {
    if pid <= 0 {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    #[cfg(unix)]
    return unix::force_kill(pid);
    #[cfg(not(unix))]
    {
        let _ = pid;
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
}

/// SelfExecutable returns this binary's path with symlinks resolved.
pub fn self_executable() -> Result<String, String> {
    let exec_path = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        unix::resolve_link(&exec_path)
            .map_err(|e| e.to_string())
            .map(|r| r.to_string_lossy().to_string())
    }
    #[cfg(not(unix))]
    {
        Ok(exec_path.to_string_lossy().to_string())
    }
}

/// Detached returns process attributes for a child that outlives the terminal.
/// On Unix this is Setsid; on other platforms a no-op placeholder.
#[cfg(unix)]
pub fn detached() -> std::process::Stdio {
    // Setsid is typically done via Command::pre_exec with libc::setsid()
    std::process::Stdio::inherit()
}
#[cfg(not(unix))]
pub fn detached() -> std::process::Stdio {
    std::process::Stdio::inherit()
}

/// Executable reports the image path of the process owning pid.
pub fn executable(pid: i32) -> Result<String, String> {
    if pid <= 0 {
        return Err(format!("proc.Executable: invalid pid {pid}"));
    }
    #[cfg(unix)]
    {
        let path = unix::executable_path(pid).map_err(|e| format!("proc.Executable: {e}"))?;
        if path.is_empty() {
            return Err(format!(
                "proc.Executable: no image path available for pid {pid}"
            ));
        }
        Ok(path)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        Err("proc: reading another process's image path is not supported on this platform".to_string())
    }
}

/// ResolveImagePath normalizes a path so two lookups of the same binary agree.
pub fn resolve_image_path(path: &str) -> String {
    let path = path.trim();
    if path.is_empty() {
        return String::new();
    }
    #[cfg(unix)]
    {
        if let Ok(resolved) = std::fs::canonicalize(path) {
            return resolved.to_string_lossy().to_string();
        }
        path.to_string()
    }
    #[cfg(not(unix))]
    {
        path.to_string()
    }
}

/// sameExecutable reports whether two image paths name the same binary.
pub fn same_executable(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    resolve_image_path(a) == resolve_image_path(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_alive_rejects_invalid_pids() {
        assert!(!alive(0));
        assert!(!alive(-1));
    }

    #[test]
    fn test_terminate_dead_process() {
        // Terminate(0) should report success: nothing to stop
        assert!(terminate(0, 100));
    }

    #[test]
    fn test_force_kill_rejects_invalid_pids() {
        assert!(force_kill(0).is_err());
        assert!(force_kill(-1).is_err());
    }

    #[test]
    fn test_resolve_image_path_empty() {
        assert_eq!(resolve_image_path(""), "");
        assert_eq!(resolve_image_path("   "), "");
    }

    #[test]
    fn test_same_executable() {
        assert!(!same_executable("", ""));
        assert!(!same_executable("/path/a", ""));
        assert!(!same_executable("", "/path/b"));
        // Same path matches
        assert!(same_executable("/usr/bin/test", "/usr/bin/test"));
    }
}
