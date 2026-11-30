//! The Rust port of `internal/mitm/manager.go`.
//!
//! MITM proxy lifecycle: Enable starts DNS entries + CA + server, Disable stops
//! server + removes DNS entries, Status reports current state.

use std::collections::HashMap;

use crate::cert::mitm_dir;
use crate::dns::{add_hosts_entries, remove_hosts_entries};
use crate::server::Server;

/// Manager handles MITM proxy lifecycle.
pub struct Manager {
    server: Option<Server>,
    base_dir: String,
}

impl Manager {
    /// NewManager creates a new MITM manager.
    pub fn new(base_dir: &str) -> Self {
        Self {
            server: None,
            base_dir: base_dir.to_string(),
        }
    }

    /// Enable starts the MITM proxy: installs DNS entries, ensures CA, starts server.
    pub fn enable(&mut self) -> Result<(), String> {
        let mitm_dir = mitm_dir(&self.base_dir);
        std::fs::create_dir_all(&mitm_dir)
            .map_err(|e| format!("create mitm dir: {e}"))?;

        // 1. Install DNS entries (redirect domains to localhost)
        add_hosts_entries().map_err(|e| format!("DNS entries: {e}"))?;

        // 2. Ensure CA cert exists + start server
        let server = Server::new(&self.base_dir).map_err(|e| format!("CA setup: {e}"))?;
        server.start().map_err(|e| format!("server start: {e}"))?;

        self.server = Some(server);
        Ok(())
    }

    /// Disable stops the MITM proxy: stops server, removes DNS entries.
    pub fn disable(&mut self) -> Result<(), String> {
        if let Some(server) = self.server.take() {
            server.stop();
        }
        remove_hosts_entries().map_err(|e| format!("remove DNS entries: {e}"))?;
        Ok(())
    }

    /// Status returns the current MITM status.
    pub fn status(&self) -> HashMap<String, String> {
        let mut status = HashMap::new();
        status.insert("running".to_string(), "false".to_string());

        if let Some(server) = &self.server {
            if server.is_running() {
                status.insert("running".to_string(), "true".to_string());
            }
        }

        status.insert("mitm_dir".to_string(), mitm_dir(&self.base_dir).to_string_lossy().to_string());
        status.insert("cert_dir".to_string(), crate::cert::cert_dir(&self.base_dir).to_string_lossy().to_string());

        status
    }
}

impl Default for Manager {
    fn default() -> Self {
        Self::new(".")
    }
}
