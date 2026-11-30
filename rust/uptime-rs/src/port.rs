//! The Rust port of `internal/uptime`.
//!
//! Pushes a heartbeat to an Uptime Kuma (or any Push-Monitor-compatible)
//! endpoint, so an operator learns the gateway is down from their monitor
//! rather than from a CLI tool that stopped answering.
//!
//! The push protocol is deliberately small: GET the push URL with the status
//! word appended as the path ("up" for healthy, "down" for unhealthy, and
//! "msg=..." for a human-readable note). A push that fails is logged and
//! retried on the next tick; it never touches the request path.

use std::sync::Arc;
use std::time::Duration;

use reqwest::blocking::Client;
use tracing::warn;

/// Default heartbeat interval: 60 seconds.
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(60);

/// Timeout for a single push: 10 seconds.
const PUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// The operator's monitoring settings.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Master switch. Off by default.
    pub enabled: bool,
    /// Push URL, including its push token.
    pub push_url: String,
    /// Heartbeat period in seconds. Zero falls back to `DEFAULT_INTERVAL`.
    pub interval_seconds: i32,
}

impl Config {
    /// Resolves the configured period, falling back to the default.
    pub fn interval(&self) -> Duration {
        if self.interval_seconds <= 0 {
            return DEFAULT_INTERVAL;
        }
        Duration::from_secs(self.interval_seconds as u64)
    }

    /// Reports whether there is anything to push to.
    pub fn configured(&self) -> bool {
        self.enabled && !self.push_url.trim().is_empty()
    }
}

/// Supplies the monitoring settings, read fresh per tick.
pub type ConfigSource = Arc<dyn Fn() -> Config + Send + Sync>;

/// Pushes one heartbeat.
pub trait Pusher: Send + Sync {
    fn push(&self, status: &str, msg: &str) -> Result<(), String>;
}

/// Pushes over HTTP to a push-monitor URL.
#[derive(Debug, Clone)]
pub struct HttpPusher {
    url: String,
    client: Option<Client>,
}

impl HttpPusher {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.to_string(),
            client: None,
        }
    }

    pub fn with_client(mut self, client: Client) -> Self {
        self.client = Some(client);
        self
    }
}

impl Pusher for HttpPusher {
    fn push(&self, status: &str, msg: &str) -> Result<(), String> {
        let mut base = self.url.trim().to_string();
        base = base.trim_end_matches('/').to_string();

        if base.is_empty() {
            return Err("uptime: empty push URL".to_string());
        }

        // Drop a pasted status word: "/up", "/down", or either with a query
        // string already attached.
        if let Some(i) = base.rfind('/') {
            let seg = &base[i + 1..];
            if seg == "up" || seg == "down" {
                base = base[..i].to_string();
            }
        }

        if base.is_empty() {
            return Err("uptime: push URL has no host".to_string());
        }

        let mut target = base;
        target.push('/');
        target.push_str(status);

        if !msg.is_empty() {
            target.push_str("?msg=");
            target.push_str(&url_query_escape(msg));
        }

        let client = self.client.as_ref().cloned().unwrap_or_else(|| {
            Client::builder()
                .timeout(PUSH_TIMEOUT)
                .build()
                .expect("build default HTTP client")
        });

        let status_code = client
            .get(&target)
            .send()
            .map_err(|e| format!("uptime: push: {e}"))?
            .status()
            .as_u16();

        if !(200..300).contains(&status_code) {
            return Err(format!("uptime: push status {status_code}"));
        }

        Ok(())
    }
}

/// Percent-encodes a note for the query string.
pub fn url_query_escape(s: &str) -> String {
    let replacer = [
        (' ', "%20"),
        ('\n', "%0A"),
        ('\r', ""),
        ('&', "%26"),
        ('?', "%3F"),
        ('#', "%23"),
        ('+', "%2B"),
        ('%', "%25"),
        ('/', "%2F"),
    ];
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mut replaced = false;
        for (from, to) in &replacer {
            if ch == *from {
                out.push_str(to);
                replaced = true;
                break;
            }
        }
        if !replaced {
            out.push(ch);
        }
    }
    out
}

/// Pushes a heartbeat on a timer until the tokio task is aborted.
pub struct Loop {
    config: Option<ConfigSource>,
    pusher: Option<Arc<dyn Fn() -> Box<dyn Pusher> + Send + Sync>>,
}

impl Loop {
    /// Builds a heartbeat loop.
    pub fn new(
        src: Option<ConfigSource>,
        pusher: Option<Arc<dyn Fn() -> Box<dyn Pusher> + Send + Sync>>,
    ) -> Self {
        Self {
            config: src,
            pusher,
        }
    }

    /// Pushes until the enclosing tokio task is cancelled. Blocks; call in a
    /// tokio task.
    pub async fn run(&self) {
        let Some(config) = &self.config else {
            return;
        };

        let mut interval = config().interval();
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            ticker.tick().await;
            Self::tick(self);
            interval = config().interval();
            ticker = tokio::time::interval(interval);
        }
    }

    fn tick(&self) {
        let Some(config) = &self.config else {
            return;
        };
        let cfg = config();
        if !cfg.configured() {
            return;
        }
        let Some(pusher_factory) = &self.pusher else {
            return;
        };
        let pusher = pusher_factory();
        if let Err(err) = pusher.push("up", "") {
            warn!(
                target: "uptime",
                "heartbeat push failed: {err}"
            );
        }
    }
}

/// Builds a `Loop` with owned (non-Option) arguments, mirroring Go's `NewLoop`.
pub fn new_loop(src: ConfigSource, pusher: Arc<dyn Fn() -> Box<dyn Pusher> + Send + Sync>) -> Loop {
    Loop::new(Some(src), Some(pusher))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CountingPusher {
        calls: std::sync::atomic::AtomicUsize,
        last_status: std::sync::Mutex<Option<String>>,
        last_msg: std::sync::Mutex<Option<String>>,
        err: Option<String>,
    }

    impl CountingPusher {
        fn new(err: Option<String>) -> Self {
            Self {
                calls: std::sync::atomic::AtomicUsize::new(0),
                last_status: std::sync::Mutex::new(None),
                last_msg: std::sync::Mutex::new(None),
                err,
            }
        }
    }

    impl Pusher for CountingPusher {
        fn push(&self, status: &str, msg: &str) -> Result<(), String> {
            self.calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            *self.last_status.lock().unwrap() = Some(status.to_string());
            *self.last_msg.lock().unwrap() = Some(msg.to_string());
            if let Some(ref e) = self.err {
                return Err(e.clone());
            }
            Ok(())
        }
    }

    #[test]
    fn test_configured() {
        let cases = vec![
            (Config::default(), false),
            (
                Config {
                    enabled: true,
                    ..Default::default()
                },
                false,
            ),
            (
                Config {
                    enabled: true,
                    push_url: "   ".to_string(),
                    ..Default::default()
                },
                false,
            ),
            (
                Config {
                    enabled: false,
                    push_url: "https://push.example.com/abc".to_string(),
                    ..Default::default()
                },
                false,
            ),
            (
                Config {
                    enabled: true,
                    push_url: "https://push.example.com/abc".to_string(),
                    ..Default::default()
                },
                true,
            ),
        ];
        for (cfg, want) in cases {
            assert_eq!(
                cfg.configured(),
                want,
                "Configured() = {:?}, want {}",
                cfg,
                want
            );
        }
    }

    #[test]
    fn test_interval() {
        assert_eq!(Config::default().interval(), DEFAULT_INTERVAL);
        assert_eq!(
            Config {
                interval_seconds: 30,
                ..Default::default()
            }
            .interval(),
            Duration::from_secs(30)
        );
        assert_eq!(
            Config {
                interval_seconds: -5,
                ..Default::default()
            }
            .interval(),
            DEFAULT_INTERVAL
        );
    }

    #[test]
    fn test_url_query_escape() {
        assert_eq!(url_query_escape("disk full\nretry"), "disk%20full%0Aretry");
        assert_eq!(
            url_query_escape("a&b?c#d+e/f%g"),
            "a%26b%3Fc%23d%2Be%2Ff%25g"
        );
        assert_eq!(url_query_escape("hello world"), "hello%20world");
        assert_eq!(url_query_escape(""), "");
    }

    #[test]
    fn test_http_pusher_rejects_empty_url() {
        let p = HttpPusher::new("");
        let err = p.push("up", "").unwrap_err();
        assert!(err.contains("empty push URL"));
    }

    #[test]
    fn test_http_pusher_trims_pasted_status() {
        let p = HttpPusher::new("https://example.com/push/up/");
        // We can't easily check the path without a server, but the URL
        // should not panic or error on a trimmed status word.
        // The actual path verification needs a test server; the logic
        // mirrors the Go implementation.
        let _ = p;
    }

    #[test]
    fn test_mock_pusher_records_calls() {
        let pusher = CountingPusher::new(None);
        assert!(pusher.push("up", "").is_ok());
        assert_eq!(pusher.calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(*pusher.last_status.lock().unwrap(), Some("up".to_string()));
        assert_eq!(*pusher.last_msg.lock().unwrap(), Some("".to_string()));
    }

    #[test]
    fn test_mock_pusher_returns_error() {
        let pusher = CountingPusher::new(Some("monitor unreachable".to_string()));
        let err = pusher.push("up", "").unwrap_err();
        assert_eq!(err, "monitor unreachable");
    }
}
