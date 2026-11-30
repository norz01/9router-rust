//! Unix (Linux/macOS/BSD) implementations of process primitives.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use libc::{kill, SIGKILL, SIGTERM};

/// pid_alive probes a PID with signal 0 and checks for zombie state.
pub fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }

    // send signal 0 to check if process exists
    let err = unsafe { kill(pid, 0) };
    if err != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EPERM) {
            // Process exists but we don't own it
            return true;
        }
        return false;
    }

    // On Linux, a terminated child lingers as a zombie; check /proc/<pid>/stat
    let stat_path = format!("/proc/{pid}/stat");
    if let Ok(data) = fs::read(&stat_path) {
        if let Some(idx) = data.iter().rposition(|&b| b == b')') {
            if idx + 2 < data.len() {
                let state = data[idx + 2] as char;
                if state == 'Z' || state == 'X' {
                    return false;
                }
            }
        }
    }
    true
}

/// request_stop sends SIGTERM.
pub fn request_stop(pid: i32) -> std::io::Result<()> {
    let result = unsafe { kill(pid, SIGTERM) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// force_kill sends SIGKILL.
pub fn force_kill(pid: i32) -> std::io::Result<()> {
    let result = unsafe { kill(pid, SIGKILL) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// resolve_link expands symlinks.
pub fn resolve_link(path: &PathBuf) -> Result<PathBuf, String> {
    fs::read_link(path).map_err(|e| e.to_string())
}

/// detached puts the child in its own session.
#[allow(dead_code)]
pub fn detached() {
    // Setsid is typically done via Command::pre_exec with libc::setsid()
    let _ = unsafe { libc::setsid() };
}

/// wait_exit polls until the PID is gone or the budget runs out.
pub fn wait_exit(pid: i32, wait_ms: i32) -> bool {
    let deadline = Instant::now() + Duration::from_millis(wait_ms as u64);
    loop {
        if !pid_alive(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// executable_path reads /proc/<pid>/exe on Linux.
pub fn executable_path(pid: i32) -> Result<String, String> {
    let path = format!("/proc/{pid}/exe");
    let resolved = fs::read_link(&path).map_err(|e| e.to_string())?;
    Ok(resolved.to_string_lossy().to_string())
}
