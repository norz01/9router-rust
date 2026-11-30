//! The Rust port of `internal/db/proxyPools.go`.
//! Proxy pool management methods on Repo.

use crate::{GraphValue, JsonValue, Repo};
use rand::RngCore;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::Error;

/// ProxyPool represents a pool of proxy URLs for routing requests.
#[derive(Debug)]
pub struct ProxyPool {
    pub id: String,
    pub name: String,
    pub is_active: bool,
    pub urls: Vec<String>,
    pub strategy: String, // "round-robin" or "random"
    pub r#type: String,   // "http", "vercel", "cloudflare", "deno", "netlify"
    pub no_proxy: String,
    pub strict_proxy: bool,
    pub index: AtomicU64, // atomic counter for round-robin
}

/// IsEdgeRelay reports whether a pool is an edge relay (vercel/cloudflare/deno/
/// netlify) rather than a dialable HTTP proxy.
impl ProxyPool {
    pub fn is_edge_relay(&self) -> bool {
        match self.r#type.as_str() {
            "vercel" | "cloudflare" | "deno" | "netlify" => true,
            "" | "http" => self.urls.iter().any(|u| is_edge_relay_url(u)),
            _ => false,
        }
    }

    /// NextURL returns the next proxy URL using round-robin selection.
    pub fn next_url(&self) -> String {
        if self.urls.is_empty() {
            return String::new();
        }
        let idx = self.index.fetch_add(1, Ordering::Relaxed);
        self.urls[idx as usize % self.urls.len()].clone()
    }

    pub fn clone_without_index(&self) -> ProxyPool {
        ProxyPool {
            id: self.id.clone(),
            name: self.name.clone(),
            is_active: self.is_active,
            urls: self.urls.clone(),
            strategy: self.strategy.clone(),
            r#type: self.r#type.clone(),
            no_proxy: self.no_proxy.clone(),
            strict_proxy: self.strict_proxy,
            index: AtomicU64::new(0),
        }
    }
}

/// IsEdgeRelayURL reports whether a URL is hosted on a platform that serves edge
/// relays rather than CONNECT proxies.
pub fn is_edge_relay_url(raw_url: &str) -> bool {
    let Ok(u) = url::Url::parse(raw_url.trim()) else {
        return false;
    };
    let host = u.host_str().unwrap_or("").to_lowercase();
    for suffix in ["vercel.app", "workers.dev", "deno.dev", "netlify.app"] {
        if host == suffix || host.starts_with(&format!(".{suffix}")) {
            return true;
        }
    }
    u.path()
        .to_lowercase()
        .ends_with("/.netlify/functions/relay")
}

/// Package-level cache of proxy pools by ID.
static PROXY_POOL_CACHE: OnceLock<Mutex<HashMap<String, ProxyPool>>> = OnceLock::new();

fn proxy_pool_cache() -> &'static Mutex<HashMap<String, ProxyPool>> {
    PROXY_POOL_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// ProxyPoolData is the JSON payload stored in the proxyPools.data column for
/// deploy-type pools.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProxyPoolData {
    pub name: String,
    pub proxy_url: String,
    pub no_proxy: String,
    pub r#type: String,
    pub strict_proxy: bool,
    pub last_tested_at: Option<String>,
    pub last_error: Option<String>,
}

impl Default for ProxyPoolData {
    fn default() -> Self {
        Self {
            name: String::new(),
            proxy_url: String::new(),
            no_proxy: String::new(),
            r#type: "http".to_string(),
            strict_proxy: false,
            last_tested_at: None,
            last_error: None,
        }
    }
}

impl Repo {
    /// GetProxyPool reads a proxy pool from the proxyPools table.
    pub fn get_proxy_pool(&self, pool_id: &str) -> crate::Result<Option<ProxyPool>> {
        // Check cache first
        {
            let cache = proxy_pool_cache().lock().unwrap();
            if let Some(pool) = cache.get(pool_id) {
                return Ok(Some(pool.clone_without_index()));
            }
        }

        let result = self.db().query_params(
            "SELECT data, is_active FROM proxyPools WHERE id = ?",
            &[JsonValue::String(pool_id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        let data = match &row[0] {
            GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        let is_active = match &row[1] {
            GraphValue::Integer(n) => *n == 1,
            _ => false,
        };

        let raw: serde_json::Value = serde_json::from_str(&data).unwrap_or(serde_json::Value::Null);

        let mut pool = ProxyPool {
            id: pool_id.to_string(),
            name: get_string_from_value(&raw, "name"),
            is_active,
            urls: extract_urls(&raw),
            strategy: get_string_from_value(&raw, "strategy"),
            r#type: get_string_from_value(&raw, "type"),
            no_proxy: get_string_from_value(&raw, "no_proxy"),
            strict_proxy: get_bool_from_value(&raw, "strict_proxy"),
            index: AtomicU64::new(0),
        };

        if pool.urls.is_empty()
            && let Some(single_url) = raw.get("proxyUrl").and_then(|v| v.as_str())
            && !single_url.is_empty()
        {
            pool.urls.push(single_url.to_string());
        }

        if pool.strategy.is_empty() {
            pool.strategy = "round-robin".to_string();
        }
        if pool.r#type.is_empty() {
            pool.r#type = "http".to_string();
        }

        // Store in cache
        let mut cache = proxy_pool_cache().lock().unwrap();
        if let Some(cached) = cache.get(pool_id) {
            return Ok(Some(cached.clone_without_index()));
        }
        cache.insert(pool_id.to_string(), pool.clone_without_index());
        Ok(Some(pool))
    }

    /// InsertProxyPool inserts a new proxy pool row and returns the pool object.
    pub fn insert_proxy_pool(
        &self,
        d: &ProxyPoolData,
    ) -> crate::Result<HashMap<String, JsonValue>> {
        let id = random_id();
        let now = crate::repos::now_utc();
        let data_bytes = serde_json::to_string(d)
            .map_err(|e| crate::Error::Db(format!("marshal pool data: {e}")))?;
        self.db().execute_params(
            "INSERT INTO proxyPools (id, is_active, test_status, data, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                JsonValue::String(id.clone()),
                JsonValue::from(1),
                JsonValue::String("unknown".to_string()),
                JsonValue::String(data_bytes),
                JsonValue::String(now.clone()),
                JsonValue::String(now.clone()),
            ],
        )?;
        self.invalidate_active_pool_ids();

        let mut result = HashMap::new();
        result.insert("id".to_string(), JsonValue::String(id));
        result.insert("name".to_string(), JsonValue::String(d.name.clone()));
        result.insert(
            "proxyUrl".to_string(),
            JsonValue::String(d.proxy_url.clone()),
        );
        result.insert("noProxy".to_string(), JsonValue::String(d.no_proxy.clone()));
        result.insert("type".to_string(), JsonValue::String(d.r#type.clone()));
        result.insert("strictProxy".to_string(), JsonValue::from(d.strict_proxy));
        result.insert("isActive".to_string(), JsonValue::from(true));
        result.insert(
            "testStatus".to_string(),
            JsonValue::String("unknown".to_string()),
        );
        result.insert("lastTestedAt".to_string(), JsonValue::Null);
        result.insert("lastError".to_string(), JsonValue::Null);
        result.insert("createdAt".to_string(), JsonValue::String(now.clone()));
        result.insert("updatedAt".to_string(), JsonValue::String(now));
        Ok(result)
    }

    /// ListProxyPools returns all proxy pools with their data unpacked.
    pub fn list_proxy_pools(&self) -> crate::Result<Vec<HashMap<String, JsonValue>>> {
        let result = self.db().query(
            "SELECT id, is_active, test_status, data, created_at, updated_at FROM proxyPools ORDER BY created_at DESC",
        )?;
        let mut list = Vec::new();
        for row in result.rows() {
            let id = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let is_active_int = match &row[1] {
                GraphValue::Integer(n) => *n,
                _ => 0,
            };
            let test_status = match &row[2] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let data_str = match &row[3] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let created_at = match &row[4] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let updated_at = match &row[5] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };

            let mut pool_data: HashMap<String, JsonValue> =
                serde_json::from_str(&data_str).unwrap_or(HashMap::new());
            pool_data.insert("id".to_string(), JsonValue::String(id));
            pool_data.insert("isActive".to_string(), JsonValue::from(is_active_int == 1));
            pool_data.insert("testStatus".to_string(), JsonValue::String(test_status));
            pool_data.insert("createdAt".to_string(), JsonValue::String(created_at));
            pool_data.insert("updatedAt".to_string(), JsonValue::String(updated_at));
            list.push(pool_data);
        }
        Ok(list)
    }

    /// ActivePoolIDs returns the ids of every active pool that carries a URL.
    pub fn active_pool_ids(&self) -> Vec<String> {
        if let Some(cached) = self.active_pool_ids.read().unwrap().as_ref() {
            return cached.clone();
        }
        let ids = self.query_active_pool_ids();
        *self.active_pool_ids.write().unwrap() = Some(ids.clone());
        ids
    }

    /// queryActivePoolIDs reads the candidate list straight from the table.
    fn query_active_pool_ids(&self) -> Vec<String> {
        let result = self
            .db()
            .query("SELECT id, data FROM proxyPools WHERE is_active = 1 ORDER BY created_at");
        let Ok(result) = result else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        for row in result.rows() {
            let id = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let data = match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let payload: serde_json::Value =
                serde_json::from_str(&data).unwrap_or(serde_json::Value::Null);
            let proxy_url = payload
                .get("proxyUrl")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let urls = payload
                .get("urls")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if pool_payload_has_url(proxy_url, &urls) {
                ids.push(id);
            }
        }
        ids
    }

    /// DeleteProxyPool removes a proxy pool by id.
    pub fn delete_proxy_pool(&self, id: &str) -> crate::Result<()> {
        self.db().execute_params(
            "DELETE FROM proxyPools WHERE id = ?",
            &[JsonValue::String(id.to_string())],
        )?;
        proxy_pool_cache().lock().unwrap().remove(id);
        self.invalidate_active_pool_ids();
        Ok(())
    }

    /// UpdateProxyPool updates a proxy pool's data, is_active, and test_status.
    pub fn update_proxy_pool(
        &self,
        id: &str,
        updates: &HashMap<String, JsonValue>,
    ) -> crate::Result<()> {
        let result = self.db().query_params(
            "SELECT data, is_active, test_status FROM proxyPools WHERE id = ?",
            &[JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Err(Error::Db(format!("proxy pool {id} not found")));
        }
        let row = &result.rows().next().unwrap();
        let data_str = match &row[0] {
            GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        let is_active = match &row[1] {
            GraphValue::Integer(n) => *n,
            _ => 0,
        };
        let test_status = match &row[2] {
            GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };

        let mut existing: HashMap<String, JsonValue> =
            serde_json::from_str(&data_str).unwrap_or(HashMap::new());
        for (k, v) in updates {
            match k.as_str() {
                "is_active" => {
                    if let JsonValue::Bool(b) = v {
                        if *b {
                            existing.insert("is_active".to_string(), JsonValue::from(1));
                        } else {
                            existing.insert("is_active".to_string(), JsonValue::from(0));
                        }
                    }
                }
                "test_status" => {
                    if let JsonValue::String(s) = v {
                        existing.insert("test_status".to_string(), JsonValue::String(s.clone()));
                    }
                }
                _ if k != "id" && k != "created_at" && k != "updated_at" => {
                    existing.insert(k.clone(), v.clone());
                }
                _ => {}
            }
        }
        let updated_bytes = serde_json::to_string(&existing)
            .map_err(|e| crate::Error::Db(format!("marshal pool data: {e}")))?;
        let now = crate::repos::now_utc();
        self.db().execute_params(
            "UPDATE proxyPools SET data = ?, is_active = ?, test_status = ?, updated_at = ? WHERE id = ?",
            &[
                JsonValue::String(updated_bytes),
                JsonValue::from(is_active),
                JsonValue::String(test_status),
                JsonValue::String(now.clone()),
                JsonValue::String(id.to_string()),
            ],
        )?;
        proxy_pool_cache().lock().unwrap().remove(id);
        self.invalidate_active_pool_ids();
        Ok(())
    }

    /// SetProxyPoolStatus updates only test_status and last_tested_at on a pool.
    pub fn set_proxy_pool_status(
        &self,
        id: &str,
        status: &str,
        latency_ms: i64,
    ) -> crate::Result<()> {
        let result = self.db().query_params(
            "SELECT data, is_active, test_status FROM proxyPools WHERE id = ?",
            &[JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Err(Error::Db(format!("proxy pool {id} not found")));
        }
        let row = &result.rows().next().unwrap();
        let data_str = match &row[0] {
            GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        let _is_active = match &row[1] {
            GraphValue::Integer(n) => *n,
            _ => 0,
        };
        let _current_status = match &row[2] {
            GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };

        let mut existing: HashMap<String, JsonValue> =
            serde_json::from_str(&data_str).unwrap_or(HashMap::new());
        let now = crate::repos::now_utc();
        existing.insert("lastTestedAt".to_string(), JsonValue::String(now.clone()));
        existing.insert("latency".to_string(), JsonValue::from(latency_ms));
        let updated_bytes = serde_json::to_string(&existing)
            .map_err(|e| crate::Error::Db(format!("marshal pool data: {e}")))?;
        self.db().execute_params(
            "UPDATE proxyPools SET data = ?, test_status = ?, updated_at = ? WHERE id = ?",
            &[
                JsonValue::String(updated_bytes),
                JsonValue::String(status.to_string()),
                JsonValue::String(now),
                JsonValue::String(id.to_string()),
            ],
        )?;
        proxy_pool_cache().lock().unwrap().remove(id);
        Ok(())
    }
}

/// invalidate_active_pool_ids drops this Repo's rotation candidate cache.
impl Repo {
    pub fn invalidate_active_pool_ids(&self) {
        *self.active_pool_ids.write().unwrap() = None;
    }
}

/// pool_payload_has_url reports whether a pool carries at least one URL.
pub fn pool_payload_has_url(proxy_url: &str, urls: &[String]) -> bool {
    if !proxy_url.trim().is_empty() {
        return true;
    }
    for u in urls {
        if !u.trim().is_empty() {
            return true;
        }
    }
    false
}

/// IsProxyPoolRotation reports whether a saved value means "rotate across the
/// active pools".
pub fn is_proxy_pool_rotation(s: &str) -> bool {
    matches!(
        s.trim().to_lowercase().as_str(),
        "round-robin" | "roundrobin" | "random"
    )
}

/// random_id returns a random hex id (uuid-shaped, like the dashboard's uuidv4).
pub fn random_id() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Extract URLs from a parsed JSON value.
fn extract_urls(raw: &serde_json::Value) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(urls_arr) = raw.get("urls").and_then(|v| v.as_array()) {
        for u in urls_arr {
            if let Some(s) = u.as_str()
                && !s.is_empty()
            {
                urls.push(s.to_string());
            }
        }
    }
    urls
}

/// Get a string value from a JSON object.
fn get_string_from_value(raw: &serde_json::Value, key: &str) -> String {
    raw.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// Get a bool value from a JSON object.
fn get_bool_from_value(raw: &serde_json::Value, key: &str) -> bool {
    raw.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}
