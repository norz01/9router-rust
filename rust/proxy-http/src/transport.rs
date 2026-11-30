//! The Rust port of `internal/proxy/transport.go`.
//! ShouldBypassNoProxy and BuildEdgeRelayHeaders.

use url::Url;

/// ShouldBypassNoProxy checks whether target_url matches any pattern in no_proxy.
pub fn should_bypass_no_proxy(target_url: &str, no_proxy: &str) -> bool {
    let no_proxy = no_proxy.trim();
    if no_proxy.is_empty() {
        return false;
    }
    if no_proxy == "*" {
        return true;
    }

    let parsed = Url::parse(target_url);
    let host = parsed
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
        .unwrap_or_else(|| target_url.to_lowercase());

    let patterns = no_proxy.split(',');
    for p in patterns {
        let p = p.trim().to_lowercase();
        if p.is_empty() {
            continue;
        }
        if p == "*" {
            return true;
        }
        if p.starts_with('.') {
            if host.ends_with(&p[1..]) || host == p[1..] {
                return true;
            }
        }
        if host == p || host.ends_with(&format!(".{p}")) {
            return true;
        }
    }
    false
}

/// BuildEdgeRelayHeaders formats headers for Vercel, Cloudflare, and Deno edge relays.
pub fn build_edge_relay_headers(
    target_url: &str,
    existing_headers: &[(&str, &str)],
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = existing_headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

    if let Ok(parsed) = Url::parse(target_url) {
        headers.push((
            "x-relay-target".to_string(),
            format!("{}://{}", parsed.scheme(), parsed.host_str().unwrap_or("")),
        ));
        let path = if parsed.path().is_empty() {
            "/"
        } else {
            parsed.path()
        };
        let path = if parsed.query().is_none() {
            path.to_string()
        } else {
            format!("{}?{}", path, parsed.query().unwrap())
        };
        headers.push(("x-relay-path".to_string(), path));
    }

    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_bypass_no_proxy_empty() {
        assert!(!should_bypass_no_proxy("https://example.com", ""));
    }

    #[test]
    fn test_should_bypass_no_proxy_star() {
        assert!(should_bypass_no_proxy("https://example.com", "*"));
    }

    #[test]
    fn test_should_bypass_no_proxy_exact_match() {
        assert!(should_bypass_no_proxy("https://example.com", "example.com"));
    }

    #[test]
    fn test_should_bypass_no_proxy_suffix_match() {
        assert!(should_bypass_no_proxy(
            "https://api.example.com",
            ".example.com"
        ));
    }

    #[test]
    fn test_should_bypass_no_proxy_no_match() {
        assert!(!should_bypass_no_proxy("https://example.com", "other.com"));
    }

    #[test]
    fn test_build_edge_relay_headers() {
        let headers = build_edge_relay_headers("https://api.example.com/v1/chat?model=gpt", &[]);
        let target: Vec<_> = headers
            .iter()
            .filter(|(k, _)| k == "x-relay-target")
            .collect();
        assert_eq!(target.len(), 1);
        assert_eq!(target[0].1, "https://api.example.com");

        let path: Vec<_> = headers
            .iter()
            .filter(|(k, _)| k == "x-relay-path")
            .collect();
        assert_eq!(path.len(), 1);
        assert_eq!(path[0].1, "/v1/chat?model=gpt");
    }
}
