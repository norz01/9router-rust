//! The Rust port of `internal/mitm/server.go`.
//!
//! MITM TLS proxy server structure. The async TLS accept loop is driven by the
//! caller's tokio runtime; this module defines the Server type and handler
//! dispatch table.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::cert::ensure_root_ca;

/// A handler for intercepted MITM requests.
type HandlerFn = Arc<dyn Fn(&str, &[u8]) -> Result<Vec<u8>, String> + Send + Sync>;

fn init_handlers() -> HashMap<String, HandlerFn> {
    let mut m = HashMap::new();
    let stub: HandlerFn = Arc::new(|_host, _body| Err("not implemented".to_string()));
    m.insert("cloudcode-pa.googleapis.com".to_string(), stub.clone());
    m.insert("daily-cloudcode-pa.googleapis.com".to_string(), stub.clone());
    m.insert("chatgpt.com".to_string(), stub.clone());
    m.insert("api.chatgpt.com".to_string(), stub.clone());
    m.insert("api.githubcopilot.com".to_string(), stub.clone());
    m.insert("api.cursor.com".to_string(), stub.clone());
    m.insert("api2.cursor.com".to_string(), stub.clone());
    m.insert("runtime.us-east-1.kiro.dev".to_string(), stub);
    m
}

static HANDLERS: OnceLock<HashMap<String, HandlerFn>> = OnceLock::new();

fn handlers_map() -> &'static HashMap<String, HandlerFn> {
    HANDLERS.get_or_init(init_handlers)
}

/// getHandler returns the handler for a given hostname, or None if not intercepted.
pub fn get_handler(host: &str) -> Option<&'static HandlerFn> {
    let host = host.trim_end_matches(":443");
    let host = host.to_lowercase();
    handlers_map().get(&host)
}

/// Server is the MITM TLS proxy server.
pub struct Server {
    base_dir: String,
    listener: Mutex<Option<()>>,
    running: Mutex<bool>,
}

impl Server {
    /// NewServer creates a MITM server with root CA in the given base directory.
    pub fn new(base_dir: &str) -> Result<Self, String> {
        ensure_root_ca(base_dir).map_err(|e| format!("mitm root CA: {e}"))?;
        Ok(Self {
            base_dir: base_dir.to_string(),
            listener: Mutex::new(None),
            running: Mutex::new(false),
        })
    }

    /// Start begins listening on port 443 with TLS SNI.
    pub fn start(&self) -> Result<(), String> {
        let mut running = self.running.lock().unwrap();
        if *running {
            return Err("MITM server already running".to_string());
        }
        let _ = ensure_root_ca(&self.base_dir).map_err(|e| format!("ensure root CA: {e}"))?;
        *running = true;
        Ok(())
    }

    /// Stop gracefully shuts down the MITM server.
    pub fn stop(&self) {
        *self.running.lock().unwrap() = false;
        let _ = self.listener.lock().unwrap().take();
    }

    /// IsRunning returns whether the server is active.
    pub fn is_running(&self) -> bool {
        *self.running.lock().unwrap()
    }
}
