//! The Rust port of `internal/daemon`.
//!
//! Daemon lifecycle management: start/stop/restart the 9router gateway as a
//! background process, manage PID files, and check runtime status.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use config_rs::load_config;
use proc_rs::self_executable;

/// Startup timeout: how long Start waits for the daemon to answer /health.
const STARTUP_TIMEOUT_SECS: u64 = 20;
/// Stop timeout: how long Stop waits for the daemon to exit before killing.
const STOP_GRACE_SECS: u64 = 5;
/// Default port when none is configured.
const DEFAULT_PORT: u16 = 20130;
/// Shutdown API endpoint.
const SHUTDOWN_API: &str = "/api/version/shutdown";

/// Dir returns the directory holding the pid file and the daemon log.
pub fn dir() -> Result<String, String> {
    let data_dir = std::env::var("DATA_DIR").unwrap_or_else(|_| {
        std::env::var("HOME").unwrap_or_else(|_| ".".to_string()) + "/.9router"
    });
    Ok(format!("{}/run", data_dir))
}

/// PIDFile returns the path of the pid file for the running daemon.
pub fn pid_file() -> Result<String, String> {
    let d = dir()?;
    Ok(format!("{}/gateway.pid", d))
}

/// LogPath returns the path of the background run log.
pub fn log_path() -> Result<String, String> {
    let d = dir()?;
    Ok(format!("{}/gateway.log", d))
}

/// RegisterPID records this process as the running daemon.
pub fn register_pid() -> Result<(), String> {
    let pid = std::process::id();
    let path = pid_file()?;
    if let Some(parent) = PathBuf::from(&path).parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&path, format!("{}", pid)).map_err(|e| e.to_string())?;
    Ok(())
}

/// UnregisterPID removes the pid file, but only when it still names this process.
pub fn unregister_pid() -> Result<(), String> {
    let path = pid_file()?;
    let c = read_pid()?;
    if c == 0 || c == std::process::id() as i64 {
        let _ = fs::remove_file(&path);
    }
    Ok(())
}

/// RunningPID returns the PID of the daemon running right now, or 0.
pub fn running_pid() -> Result<i64, String> {
    let c = read_pid()?;
    if c == 0 {
        return Ok(0);
    }
    if process_alive(c as u32) {
        Ok(c)
    } else {
        let _ = fs::remove_file(pid_file()?);
        Ok(0)
    }
}

/// Start spawns a detached daemon, records its PID, and waits for it to become healthy.
pub fn start(url: String, extra_args: Vec<String>) -> Result<Value, String> {
    if port_busy(&url)? {
        if let Ok(pid) = running_pid() {
            if pid > 0 {
                return Ok(json!({
                    "pid": pid,
                    "url": url,
                    "existing": true,
                }));
            }
        }
        return Err(format!("port {} is already in use", url));
    }

    let exe = self_executable()?;
    let mut args: Vec<String> = Vec::new();
    for a in &extra_args {
        if a == "--background" || a == "--background=true" || a == "background" {
            continue;
        }
        args.push(a.clone());
    }

    let run_dir = PathBuf::from(dir()?);
    fs::create_dir_all(&run_dir).map_err(|e| e.to_string())?;

    let log_path = log_path()?;
    let log_file = fs::File::create(&log_path).map_err(|e| e.to_string())?;

    let mut cmd = Command::new(&exe);
    cmd.args(&args);
    cmd.current_dir(&run_dir);
    cmd.stdout(Stdio::from(log_file.try_clone().map_err(|e| e.to_string())?));
    cmd.stderr(Stdio::from(log_file));
    cmd.stdin(Stdio::null());

    let child = cmd.spawn().map_err(|e| format!("daemon start: spawn: {}", e))?;
    let pid = child.id() as i64;

    let _ = fs::write(pid_file()?, format!("{}", pid));

    // Child process continues running independently after we drop it.
    drop(child);

    let deadline = Instant::now() + Duration::from_secs(STARTUP_TIMEOUT_SECS);
    loop {
        if port_busy(&url)? {
            return Ok(json!({
                "pid": pid,
                "url": url,
                "existing": false,
            }));
        }
        if Instant::now() > deadline {
            let _ = fs::remove_file(pid_file()?);
            return Err(format!("daemon start: timeout waiting for health at {}", url));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Stop terminates the daemon via its shutdown endpoint, escalating to kill.
pub fn stop() -> Result<Value, String> {
    let pid = running_pid()?;
    if pid == 0 {
        return Ok(json!({
            "stopped": false,
            "pid": 0,
            "reason": "not_running",
        }));
    }

    let cfg = load_config();
    let port = if cfg.port > 0 { cfg.port } else { DEFAULT_PORT as i32 };
    let target = format!("http://127.0.0.1:{}{}", port, SHUTDOWN_API);

    let mut stopped = false;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    if let Ok(resp) = client.post(&target).header("Content-Type", "application/json").body("{}").send() {
        if resp.status().is_success() {
            stopped = true;
        }
    }

    if stopped {
        let deadline = Instant::now() + Duration::from_secs(STOP_GRACE_SECS);
        loop {
            if !process_alive(pid as u32) {
                break;
            }
            if Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    if process_alive(pid as u32) && kill_process(pid as u32).is_err() {
        return Err(format!("daemon stop: pid {} could not be killed", pid));
    }

    let _ = fs::remove_file(pid_file()?);

    Ok(json!({
        "stopped": true,
        "pid": pid,
        "reason": "",
    }))
}

/// Restart replaces the daemon with a fresh one.
pub fn restart(url: String, extra_args: Vec<String>) -> Result<Value, String> {
    let pid = running_pid()?;
    if pid > 0 {
        let _ = stop()?;
        let deadline = Instant::now() + Duration::from_secs(STOP_GRACE_SECS);
        loop {
            if !port_busy(&url)? {
                break;
            }
            if Instant::now() > deadline {
                return Err(format!("daemon restart: port {} still in use", url));
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    start(url, extra_args)
}

/// IsBackgroundProcess reports whether the current process is running as a daemon.
pub fn is_background_process() -> Result<bool, String> {
    match std::env::var("BACKGROUND") {
        Ok(v) if v == "1" => Ok(true),
        _ => Ok(false),
    }
}

/// LogTail returns the tail of the daemon log file.
pub fn log_tail(max_lines: i64) -> Result<String, String> {
    let path = log_path()?;
    let content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let lines: Vec<&str> = content.lines().collect();
    let start = if lines.len() > max_lines as usize {
        lines.len() - max_lines as usize
    } else {
        0
    };
    Ok(lines[start..].join("\n"))
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn read_pid() -> Result<i64, String> {
    let path = pid_file()?;
    match fs::read_to_string(&path) {
        Ok(content) => {
            let trimmed = content.trim();
            if trimmed.is_empty() {
                Ok(0)
            } else {
                trimmed.parse::<i64>().map_err(|e| e.to_string())
            }
        }
        Err(_) => Ok(0),
    }
}

fn port_busy(url: &str) -> Result<bool, String> {
    let target = url.trim_start_matches("http://").trim_start_matches("https://");
    let host_port = target.split('/').next().unwrap_or(target);
    let parts: Vec<&str> = host_port.split(':').collect();
    if parts.len() != 2 {
        return Ok(false);
    }
    let host = parts[0];
    let port: u16 = match parts[1].parse() {
        Ok(p) => p,
        Err(_) => return Ok(false),
    };
    match std::net::TcpStream::connect((host, port)) {
        Ok(_) => Ok(true),
        Err(_) => Ok(false),
    }
}

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(windows)]
    {
        false
    }
}

fn kill_process(pid: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        Ok(())
    }
    #[cfg(windows)]
    {
        Ok(())
    }
}

#[cfg(unix)]
extern crate libc;
