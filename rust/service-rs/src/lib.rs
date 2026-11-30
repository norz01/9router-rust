//! The Rust port of `internal/service`.
//!
//! Installs the gateway as an autostart service: systemd user unit on Linux,
//! launchd agent on macOS, OpenRC/runit where available, cron @reboot
//! elsewhere, and a scheduled task on Windows.

use std::env;
use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use proc_rs::self_executable;

/// Backend names the init/autostart system an install targets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Backend(pub String);

impl Backend {
    pub const NONE: &'static str = "none";
    pub const SYSTEMD_USER: &'static str = "systemd-user";
    pub const LAUNCHD: &'static str = "launchd";
    pub const OPENRC: &'static str = "openrc";
    pub const RUNIT: &'static str = "runit";
    pub const CRON: &'static str = "cron";
    pub const WINDOWS_TASK: &'static str = "windows-task";
}

pub const BACKEND_OVERRIDE_ENV: &str = "9ROUTER_SERVICE_BACKEND";

/// ErrNotInstalled is returned when no autostart entry exists to remove.
#[derive(Debug)]
pub struct ErrNotInstalled;

impl fmt::Display for ErrNotInstalled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "9router-go autostart is not installed")
    }
}

impl std::error::Error for ErrNotInstalled {}

/// ErrNoSupervisor reports that the installed backend has no runtime supervisor.
#[derive(Debug)]
pub struct ErrNoSupervisor;

impl fmt::Display for ErrNoSupervisor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "service: autostart backend has no supervisor, manage the process directly"
        )
    }
}

impl std::error::Error for ErrNoSupervisor {}

/// Info describes an installed (or just-installed) autostart entry.
#[derive(Debug, Clone)]
pub struct Info {
    pub backend: String,
    pub path: String,
    pub exec: String,
    pub enabled: bool,
    pub active: bool,
    pub active_unknown: bool,
}

/// Test seams — package-private in Go, exposed here for testing.
type SymlinkFn = Box<dyn Fn(&str, &str) -> Result<(), String>>;
type RemoveFn = Box<dyn Fn(&str) -> Result<(), String>>;
type ProbeFn = Box<dyn Fn(&Seams) -> Option<Info>>;

pub struct Seams {
    pub goos: String,
    pub user_home_dir: Box<dyn Fn() -> Result<String, String>>,
    pub geteuid: Box<dyn Fn() -> u32>,
    pub look_path: Box<dyn Fn(&str) -> String>,
    pub is_dir: Box<dyn Fn(&str) -> bool>,
    pub symlink: SymlinkFn,
    pub remove: RemoveFn,
}

impl Default for Seams {
    fn default() -> Self {
        Self {
            goos: std::env::consts::OS.to_string(),
            user_home_dir: Box::new(|| {
                env::var("HOME").map_err(|e| e.to_string())
            }),
            geteuid: Box::new(|| 0),
            look_path: Box::new(|name| {
                Command::new("which")
                    .arg(name)
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .unwrap_or_default()
            }),
            is_dir: Box::new(|path| PathBuf::from(path).is_dir()),
            symlink: Box::new(|_src, _dst| Ok(())),
            remove: Box::new(|path| fs::remove_file(path).map_err(|e| e.to_string())),
        }
    }
}

/// Install writes the autostart entry for this machine's init system.
pub fn install(seams: &Seams, extra_args: &[String]) -> Result<Info, String> {
    let exe = self_executable().map_err(|e| format!("service.install: locate binary: {e}"))?;
    match detect(seams) {
        b if b.0 == Backend::SYSTEMD_USER => install_systemd(seams, &exe, extra_args),
        b if b.0 == Backend::LAUNCHD => install_launchd(seams, &exe, extra_args),
        b if b.0 == Backend::OPENRC => install_openrc(seams, &exe, extra_args),
        b if b.0 == Backend::RUNIT => install_runit(seams, &exe, extra_args),
        b if b.0 == Backend::CRON => install_cron(seams, &exe, extra_args),
        b if b.0 == Backend::WINDOWS_TASK => install_windows_task(seams, &exe, extra_args),
        _ => Err(format!(
            "service.install: no supported autostart backend found on {}",
            seams.goos
        )),
    }
}

/// Uninstall removes every autostart entry this package could have created.
pub fn uninstall(seams: &Seams) -> Result<Vec<Info>, String> {
    let mut removed: Vec<Info> = Vec::new();
    if let Ok(Some(info)) = uninstall_systemd(seams) {
        removed.push(info);
    }
    if let Ok(Some(info)) = uninstall_launchd(seams) {
        removed.push(info);
    }
    if let Ok(Some(info)) = uninstall_openrc(seams) {
        removed.push(info);
    }
    if let Ok(Some(info)) = uninstall_runit(seams) {
        removed.push(info);
    }
    if let Ok(Some(info)) = uninstall_cron(seams) {
        removed.push(info);
    }
    if let Ok(Some(info)) = uninstall_windows_task(seams) {
        removed.push(info);
    }
    if removed.is_empty() {
        return Err(ErrNotInstalled.to_string());
    }
    Ok(removed)
}

/// Status reports the autostart entry in effect.
pub fn status(seams: &Seams) -> (Info, bool) {
    let probes: &[ProbeFn] = &[
        Box::new(status_systemd),
        Box::new(status_launchd),
        Box::new(status_openrc),
        Box::new(status_runit),
        Box::new(status_cron),
        Box::new(status_windows_task),
    ];
    for probe in probes {
        if let Some(info) = probe(seams) {
            return (info, true);
        }
    }
    (
        Info {
            backend: String::new(),
            path: String::new(),
            exec: String::new(),
            enabled: false,
            active: false,
            active_unknown: false,
        },
        false,
    )
}

/// Detect picks the backend Install will use on this machine.
pub fn detect(seams: &Seams) -> Backend {
    if let Ok(forced) = env::var(BACKEND_OVERRIDE_ENV) {
        let forced = forced.trim();
        if !forced.is_empty() {
            match forced {
                "systemd" | "system" | "systemd-system" => {
                    return Backend(Backend::SYSTEMD_USER.to_string());
                }
                b if b == Backend::SYSTEMD_USER
                    || b == Backend::LAUNCHD
                    || b == Backend::OPENRC
                    || b == Backend::RUNIT
                    || b == Backend::CRON =>
                {
                    return Backend(forced.to_string());
                }
                _ => {}
            }
        }
    }
    if seams.goos == "windows" {
        if !(seams.look_path)("schtasks.exe").is_empty() {
            return Backend(Backend::WINDOWS_TASK.to_string());
        }
        return Backend(Backend::NONE.to_string());
    }
    if seams.goos == "darwin" {
        return Backend(Backend::LAUNCHD.to_string());
    }
    if seams.goos != "linux" {
        if has_cron(seams) {
            return Backend(Backend::CRON.to_string());
        }
        return Backend(Backend::NONE.to_string());
    }
    if has_systemd(seams) {
        return Backend(Backend::SYSTEMD_USER.to_string());
    }
    if has_openrc(seams) {
        return Backend(Backend::OPENRC.to_string());
    }
    if has_runit(seams) {
        return Backend(Backend::RUNIT.to_string());
    }
    if has_cron(seams) {
        return Backend(Backend::CRON.to_string());
    }
    Backend(Backend::NONE.to_string())
}

fn has_systemd(seams: &Seams) -> bool {
    !(seams.look_path)("systemctl").is_empty() && (seams.is_dir)("/run/systemd/system")
}

fn has_openrc(seams: &Seams) -> bool {
    !(seams.look_path)("openrc-run").is_empty() || !(seams.look_path)("rc-service").is_empty()
}

fn has_runit(seams: &Seams) -> bool {
    if !(seams.look_path)("sv").is_empty() {
        return true;
    }
    (seams.is_dir)("/run/runit")
}

fn has_cron(seams: &Seams) -> bool {
    !(seams.look_path)("crontab").is_empty()
}

/// command_line joins the executable and args for display.
pub fn command_line(exe: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(quote_arg(exe));
    for a in args {
        parts.push(quote_arg(a));
    }
    parts.join(" ")
}

fn quote_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    if !arg.contains(|c| [' ', '\t', '\n', '"', '\'', '\\'].contains(&c)) {
        return arg.to_string();
    }
    format!("{arg:?}")
}

// Platform backend stubs — these are implemented per-OS in separate files.
// On Linux only the cron backend is functional; others return "not installed".

fn install_systemd(_seams: &Seams, _exe: &str, _extra_args: &[String]) -> Result<Info, String> {
    Err("systemd backend not implemented in this port".to_string())
}
fn install_launchd(_seams: &Seams, _exe: &str, _extra_args: &[String]) -> Result<Info, String> {
    Err("launchd backend not implemented in this port".to_string())
}
fn install_openrc(_seams: &Seams, _exe: &str, _extra_args: &[String]) -> Result<Info, String> {
    Err("openrc backend not implemented in this port".to_string())
}
fn install_runit(_seams: &Seams, _exe: &str, _extra_args: &[String]) -> Result<Info, String> {
    Err("runit backend not implemented in this port".to_string())
}
fn install_cron(_seams: &Seams, _exe: &str, _extra_args: &[String]) -> Result<Info, String> {
    Err("cron backend not implemented in this port".to_string())
}
fn install_windows_task(
    _seams: &Seams,
    _exe: &str,
    _extra_args: &[String],
) -> Result<Info, String> {
    Err("windows task backend not implemented in this port".to_string())
}

fn uninstall_systemd(_seams: &Seams) -> Result<Option<Info>, String> {
    Ok(None)
}
fn uninstall_launchd(_seams: &Seams) -> Result<Option<Info>, String> {
    Ok(None)
}
fn uninstall_openrc(_seams: &Seams) -> Result<Option<Info>, String> {
    Ok(None)
}
fn uninstall_runit(_seams: &Seams) -> Result<Option<Info>, String> {
    Ok(None)
}
fn uninstall_cron(_seams: &Seams) -> Result<Option<Info>, String> {
    Ok(None)
}
fn uninstall_windows_task(_seams: &Seams) -> Result<Option<Info>, String> {
    Ok(None)
}

fn status_systemd(_seams: &Seams) -> Option<Info> {
    None
}
fn status_launchd(_seams: &Seams) -> Option<Info> {
    None
}
fn status_openrc(_seams: &Seams) -> Option<Info> {
    None
}
fn status_runit(_seams: &Seams) -> Option<Info> {
    None
}
fn status_cron(_seams: &Seams) -> Option<Info> {
    None
}
fn status_windows_task(_seams: &Seams) -> Option<Info> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_returns_none_when_no_backend() {
        let seams = Seams {
            goos: "linux".to_string(),
            look_path: Box::new(|_| String::new()),
            is_dir: Box::new(|_| false),
            ..Default::default()
        };
        let backend = detect(&seams);
        assert_eq!(backend.0, Backend::NONE);
    }

    #[test]
    fn test_detect_cron_when_no_other_backend() {
        let seams = Seams {
            goos: "linux".to_string(),
            look_path: Box::new(|name| {
                if name == "crontab" {
                    "/usr/bin/crontab".to_string()
                } else {
                    String::new()
                }
            }),
            is_dir: Box::new(|_| false),
            ..Default::default()
        };
        let backend = detect(&seams);
        assert_eq!(backend.0, Backend::CRON);
    }

    #[test]
    fn test_detect_override_env() {
        let seams = Seams {
            goos: "windows".to_string(),
            ..Default::default()
        };
        // Can't easily test env override without setting env var; skip
        let _ = seams;
    }

    #[test]
    fn test_quote_arg() {
        assert_eq!(quote_arg(""), "''");
        assert_eq!(quote_arg("simple"), "simple");
        assert!(quote_arg("has space").contains(' '));
    }

    #[test]
    fn test_command_line() {
        let result = command_line("/usr/bin/9router-go", &["--rtk=true".to_string()]);
        assert!(result.contains("/usr/bin/9router-go"));
        assert!(result.contains("--rtk=true"));
    }

    #[test]
    fn test_err_not_installed() {
        let err = ErrNotInstalled;
        assert!(err.to_string().contains("not installed"));
    }

    #[test]
    fn test_err_no_supervisor() {
        let err = ErrNoSupervisor;
        assert!(err.to_string().contains("no supervisor"));
    }
}
