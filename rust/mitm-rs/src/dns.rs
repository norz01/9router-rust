//! The Rust port of `internal/mitm/dns.go`.
//!
//! DNS interception for MITM proxy: intercepted domain lists, /etc/hosts
//! management, and DNS status checking.

use std::collections::HashMap;
use std::io::Write;
use std::net::{IpAddr, ToSocketAddrs};

/// InterceptedDomains maps tool names to their domains for DNS interception.
pub const INTERCEPTED_DOMAINS: &[(&str, &[&str])] = &[
    (
        "antigravity",
        &["cloudcode-pa.googleapis.com", "daily-cloudcode-pa.googleapis.com"],
    ),
    ("codex", &["chatgpt.com", "api.chatgpt.com"]),
    ("kiro", &["runtime.us-east-1.kiro.dev"]),
    ("copilot", &["api.githubcopilot.com"]),
    ("cursor", &["api.cursor.com", "api2.cursor.com"]),
];

/// AllDomains returns all intercepted domains across all tools.
pub fn all_domains() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_tool, domains) in INTERCEPTED_DOMAINS.iter() {
        for domain in domains.iter() {
            out.push(domain.to_string());
        }
    }
    out
}

/// AddHostsEntries adds /etc/hosts entries redirecting intercepted domains to localhost.
pub fn add_hosts_entries() -> Result<(), String> {
    if cfg!(target_os = "windows") {
        return Err("Windows MITM not yet supported".to_string());
    }
    let entries = hosts_entries();
    let mut child = std::process::Command::new("sudo")
        .args(["tee", "-a", "/etc/hosts"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn sudo tee: {e}"))?;
    {
        let stdin = child.stdin.as_mut().ok_or("failed to open stdin")?;
        stdin.write_all(entries.as_bytes()).map_err(|e| format!("write hosts entries: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("wait sudo tee: {e}"))?;
    if !status.success() {
        return Err(format!("sudo tee failed with status: {status}"));
    }
    Ok(())
}

/// RemoveHostsEntries removes /etc/hosts entries added by 9router.
pub fn remove_hosts_entries() -> Result<(), String> {
    if cfg!(target_os = "windows") {
        return Err("Windows MITM not yet supported".to_string());
    }
    let args = if cfg!(target_os = "macos") {
        vec!["sed", "-i", "", "-e", "/# 9router-mitm/d", "/etc/hosts"]
    } else {
        vec!["sed", "-i", "-e", "/# 9router-mitm/d", "/etc/hosts"]
    };
    let status = std::process::Command::new("sudo")
        .args(&args)
        .status()
        .map_err(|e| format!("spawn sudo sed: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("sudo sed failed with status: {status}"))
    }
}

/// CheckDNSStatus verifies that all domains resolve to 127.0.0.1.
pub fn check_dns_status() -> Result<HashMap<String, bool>, String> {
    let mut results = HashMap::new();
    for domain in all_domains() {
        let ok = match domain.to_socket_addrs() {
            Ok(mut addrs) => {
                if let Some(addr) = addrs.next() {
                    match addr.ip() {
                        IpAddr::V4(ip) => ip.is_loopback(),
                        _ => false,
                    }
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        results.insert(domain, ok);
    }
    Ok(results)
}

fn hosts_entries() -> String {
    let mut b = String::new();
    b.push_str("\n# 9router-mitm\n");
    for domain in all_domains() {
        b.push_str(&format!("127.0.0.1 {domain}\n"));
    }
    b.push_str("# end 9router-mitm\n");
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_domains() {
        let domains = all_domains();
        assert!(!domains.is_empty());
        assert!(domains.contains(&"cloudcode-pa.googleapis.com".to_string()));
        assert!(domains.contains(&"chatgpt.com".to_string()));
    }

    #[test]
    fn test_hosts_entries() {
        let entries = hosts_entries();
        assert!(entries.contains("cloudcode-pa.googleapis.com"));
        assert!(entries.contains("chatgpt.com"));
        assert!(entries.contains("# 9router-mitm"));
        assert!(entries.contains("# end 9router-mitm"));
    }
}
