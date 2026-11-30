//! The Rust port of `internal/db/connections.go`.
//! Provider connection CRUD and resolution methods on Repo.

use crate::{GraphValue, JsonValue, Repo, now_utc};
use models_rs::ProviderConnection;
use std::collections::HashSet;

use crate::Error;

/// Column list every connection read selects, so a schema addition lands in
/// one place instead of three literals that have to stay in step by hand.
pub(crate) const PROVIDER_CONNECTION_COLUMNS: &str = "id, provider, auth_type, name, email, priority, is_active, data, last_used_at, \
     consecutive_use_count, created_at, updated_at";

/// Connection sort order mirrors the JavaScript ordering: rows with no priority
/// sort last, ties break on the most recently updated row.
pub(crate) const CONNECTION_SORT_ORDER: &str =
    "ORDER BY CASE WHEN priority IS NULL THEN 999999 ELSE priority END ASC, updated_at DESC";

impl Repo {
    /// CreateProviderConnection inserts a new provider connection carrying just
    /// an API key, the shape OAuth imports and CLI provisioning use.
    pub fn create_provider_connection(
        &self,
        id: &str,
        provider: &str,
        auth_type: &str,
        name: &str,
        api_key: &str,
    ) -> crate::Result<()> {
        let data = serde_json::to_string(&serde_json::json!({ "apiKey": api_key }))
            .map_err(|e| Error::Db(format!("marshal provider connection data: {e}")))?;
        let now = now_utc();
        self.db().execute_params(
            "INSERT INTO providerConnections (id, provider, auth_type, name, is_active, data, created_at, updated_at) VALUES (?, ?, ?, ?, 1, ?, ?, ?)",
            &[
                JsonValue::String(id.to_string()),
                JsonValue::String(provider.to_string()),
                JsonValue::String(auth_type.to_string()),
                JsonValue::String(name.to_string()),
                JsonValue::String(data.clone()),
                JsonValue::String(now.clone()),
                JsonValue::String(now),
            ],
        )?;

        // Seal after the insert: the sealed columns are written with one UPDATE per
        // slot, which needs the row to exist.
        let sealed = self.seal_on_write(id, &data)?;
        if sealed != data {
            let now = now_utc();
            self.db().execute_params(
                "UPDATE providerConnections SET data = ? WHERE id = ?",
                &[JsonValue::String(sealed), JsonValue::String(id.to_string())],
            )?;
            let _ = now;
        }
        Ok(())
    }

    /// CreateProviderConnectionFull inserts a provider connection with an explicit
    /// priority and a full data payload. A nil priority falls back to
    /// max(existing priority for the provider) + 1.
    pub fn create_provider_connection_full(
        &self,
        id: &str,
        provider: &str,
        auth_type: &str,
        name: &str,
        priority: Option<i32>,
        data_json: &str,
    ) -> crate::Result<()> {
        let data_json = if data_json.is_empty() {
            "{}"
        } else {
            data_json
        };
        let priority_val = match priority {
            Some(p) => p,
            None => match self.next_connection_priority(provider) {
                Ok(n) if n > 0 => n,
                _ => 1,
            },
        };
        let now = now_utc();
        self.db().execute_params(
            "INSERT INTO providerConnections (id, provider, auth_type, name, priority, is_active, data, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 1, ?, ?, ?)",
            &[
                JsonValue::String(id.to_string()),
                JsonValue::String(provider.to_string()),
                JsonValue::String(auth_type.to_string()),
                JsonValue::String(name.to_string()),
                JsonValue::from(priority_val),
                JsonValue::String(data_json.to_string()),
                JsonValue::String(now.clone()),
                JsonValue::String(now),
            ],
        )?;

        // Seal after the insert so the credentials land in their own columns
        // and the stored payload keeps only what the model resolver must read.
        let sealed = self.seal_on_write(id, data_json)?;
        if sealed == data_json {
            return Ok(());
        }
        let now = now_utc();
        self.db().execute_params(
            "UPDATE providerConnections SET data = ? WHERE id = ?",
            &[JsonValue::String(sealed), JsonValue::String(id.to_string())],
        )?;
        let _ = now;
        Ok(())
    }

    /// ResolveDefaultPriority returns the next sequential priority for a provider
    /// (max(existing priority) + 1), or 1 if no connections exist yet.
    pub fn resolve_default_priority(&self, provider: &str) -> i32 {
        match self.next_connection_priority(provider) {
            Ok(n) if n > 0 => n,
            _ => 1,
        }
    }

    /// NextConnectionPriority returns max(priority) + 1 for a provider, or 1 when
    /// the provider has no connections yet.
    pub fn next_connection_priority(&self, provider: &str) -> crate::Result<i32> {
        let result = self.db().query_params(
            "SELECT MAX(priority) FROM providerConnections WHERE provider = ?",
            &[JsonValue::String(provider.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(1);
        }
        let row = &result.rows().next().unwrap()[0];
        let max_priority = match row {
            GraphValue::Integer(n) => *n as i32,
            GraphValue::Real(f) => *f as i32,
            _ => return Ok(1),
        };
        Ok(max_priority + 1)
    }

    /// GetProviderConnectionByName returns the apikey connection carrying this
    /// (provider, authType, name), or None when the name is free.
    pub fn get_provider_connection_by_name(
        &self,
        provider: &str,
        auth_type: &str,
        name: &str,
    ) -> crate::Result<Option<ProviderConnection>> {
        if name.is_empty() {
            return Ok(None);
        }
        let result = self.db().query_params(
            format!(
                "SELECT {} FROM providerConnections WHERE provider = ? AND auth_type = ? AND name = ? LIMIT 1",
                PROVIDER_CONNECTION_COLUMNS
            ).as_str(),
            &[
                JsonValue::String(provider.to_string()),
                JsonValue::String(auth_type.to_string()),
                JsonValue::String(name.to_string()),
            ],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        let mut conn = scan_connection_row(row)?;
        conn.data = self.hydrate(&conn.id, &conn.data);
        Ok(Some(conn))
    }

    /// GetProviderConnectionByID retrieves a single provider connection by primary key.
    /// Returns None when no row matches.
    pub fn get_provider_connection_by_id(
        &self,
        id: &str,
    ) -> crate::Result<Option<ProviderConnection>> {
        let result = self.db().query_params(
            format!(
                "SELECT {} FROM providerConnections WHERE id = ? LIMIT 1",
                PROVIDER_CONNECTION_COLUMNS
            )
            .as_str(),
            &[JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        let mut conn = scan_connection_row(row)?;
        conn.data = self.hydrate(&conn.id, &conn.data);
        Ok(Some(conn))
    }

    /// ResolveConnectionRoutingByPrefix looks up an active provider connection by
    /// primary key (id) or name (case-insensitive and space/dash normalized)
    /// returning (provider, id, ok). It does not select data or perform vault
    /// decryption / hydration, keeping resolution fast.
    pub fn resolve_connection_routing_by_prefix(&self, prefix: &str) -> (String, String, bool) {
        if prefix.is_empty() {
            return ("".to_string(), "".to_string(), false);
        }
        let norm_prefix = prefix.to_lowercase().replace(' ', "-");

        // 1. Direct ID lookup
        let result = self.db().query_params(
            "SELECT provider, id FROM providerConnections WHERE id = ? AND is_active = 1 LIMIT 1",
            &[JsonValue::String(prefix.to_string())],
        );
        if let Ok(result) = result
            && result.row_count() > 0
        {
            let row = &result.rows().next().unwrap();
            let provider = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let id = match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            if !id.is_empty() {
                return (provider, id, true);
            }
        }

        // 2. Name lookup (case-insensitive, exact or space-to-dash normalized)
        let result = self.db().query_params(
            "SELECT provider, id FROM providerConnections WHERE is_active = 1 AND (name = ? COLLATE NOCASE OR replace(name, ' ', '-') = ? COLLATE NOCASE) LIMIT 1",
            &[
                JsonValue::String(prefix.to_string()),
                JsonValue::String(norm_prefix),
            ],
        );
        if let Ok(result) = result
            && result.row_count() > 0
        {
            let row = &result.rows().next().unwrap();
            let provider = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let id = match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            if !id.is_empty() {
                return (provider, id, true);
            }
        }

        ("".to_string(), "".to_string(), false)
    }

    /// ReplaceProviderConnectionPayload rewrites an existing connection's name and
    /// data in place, keeping its id and position in the rotation.
    pub fn replace_provider_connection_payload(
        &self,
        id: &str,
        name: &str,
        data_json: &str,
    ) -> crate::Result<()> {
        // Seal first: this is the dashboard's overwrite path, so the new key must
        // never land in `data` in the clear even for the moment between the two
        // statements.
        let sealed = self.seal_on_write(id, data_json)?;
        let now = now_utc();
        self.db().execute_params(
            "UPDATE providerConnections SET name = ?, data = ?, updated_at = ? WHERE id = ?",
            &[
                JsonValue::String(name.to_string()),
                JsonValue::String(sealed),
                JsonValue::String(now.clone()),
                JsonValue::String(id.to_string()),
            ],
        )?;
        let _ = now;
        if self.db().changes() == 0 {
            return Err(Error::Db(format!(
                "replace provider connection {id}: no such connection"
            )));
        }
        Ok(())
    }

    /// GetConnectedProviders returns the set of provider ids that have at least one
    /// connection row.
    pub fn get_connected_providers(&self) -> crate::Result<HashSet<String>> {
        let result = self
            .db()
            .query("SELECT DISTINCT provider FROM providerConnections")?;
        let mut out = HashSet::new();
        for row in result.rows() {
            let provider = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            if !provider.is_empty() {
                out.insert(provider);
            }
        }
        Ok(out)
    }

    /// GetProviderConnections retrieves provider connections. If active_only is true,
    /// only returns active ones.
    pub fn get_provider_connections(
        &self,
        provider: &str,
        active_only: bool,
    ) -> crate::Result<Vec<ProviderConnection>> {
        let mut query = format!(
            "SELECT {} FROM providerConnections ",
            PROVIDER_CONNECTION_COLUMNS
        );
        let mut params: Vec<JsonValue> = Vec::new();

        match (provider.is_empty(), active_only) {
            (false, true) => {
                query.push_str("WHERE provider = ? AND is_active = 1 ");
                params.push(JsonValue::String(provider.to_string()));
            }
            (false, false) => {
                query.push_str("WHERE provider = ? ");
                params.push(JsonValue::String(provider.to_string()));
            }
            (true, true) => {
                query.push_str("WHERE is_active = 1 ");
            }
            (true, false) => {}
        }
        query.push_str(CONNECTION_SORT_ORDER);

        let result = self.db().query_params(query.as_str(), &params)?;
        let mut connections = Vec::new();
        for row in result.rows() {
            let mut conn = scan_connection_row(row)?;
            conn.data = self.hydrate(&conn.id, &conn.data);
            connections.push(conn);
        }
        Ok(connections)
    }

    /// SetConnectionMediaEnabled updates the mediaEnabled flag in the connection's
    /// data JSON blob.
    pub fn set_connection_media_enabled(&self, id: &str, media_enabled: bool) -> crate::Result<()> {
        let conn = self.get_provider_connection_by_id(id)?;
        let conn = conn.ok_or_else(|| Error::Db(format!("connection {id} not found")))?;
        let mut data_map: serde_json::Map<String, JsonValue> = if !conn.data.is_empty() {
            serde_json::from_str(&conn.data).unwrap_or_default()
        } else {
            serde_json::Map::new()
        };
        data_map.insert("mediaEnabled".to_string(), JsonValue::Bool(media_enabled));
        data_map.insert("isMediaActive".to_string(), JsonValue::Bool(media_enabled));
        let encoded = serde_json::to_string(&JsonValue::Object(data_map))
            .map_err(|e| Error::Db(format!("marshal connection data: {e}")))?;
        let now = now_utc();
        self.db().execute_params(
            "UPDATE providerConnections SET data = ?, updated_at = ? WHERE id = ?",
            &[
                JsonValue::String(encoded),
                JsonValue::String(now.clone()),
                JsonValue::String(id.to_string()),
            ],
        )?;
        let _ = now;
        Ok(())
    }

    /// SetConnectionDisabledKinds updates providerSpecificData.disabledKinds in
    /// the connection's data JSON blob.
    pub fn set_connection_disabled_kinds(
        &self,
        id: &str,
        disabled_kinds: &[String],
    ) -> crate::Result<()> {
        let conn = self.get_provider_connection_by_id(id)?;
        let conn = conn.ok_or_else(|| Error::Db(format!("connection {id} not found")))?;
        let mut data_map: serde_json::Map<String, JsonValue> = if !conn.data.is_empty() {
            serde_json::from_str(&conn.data).unwrap_or_default()
        } else {
            serde_json::Map::new()
        };
        let mut psd: serde_json::Map<String, JsonValue> =
            if let Some(JsonValue::Object(existing)) = data_map.get("providerSpecificData") {
                existing.clone()
            } else {
                serde_json::Map::new()
            };
        psd.insert(
            "disabledKinds".to_string(),
            JsonValue::Array(
                disabled_kinds
                    .iter()
                    .map(|k| JsonValue::String(k.clone()))
                    .collect(),
            ),
        );
        data_map.insert("providerSpecificData".to_string(), JsonValue::Object(psd));
        let encoded = serde_json::to_string(&JsonValue::Object(data_map))
            .map_err(|e| Error::Db(format!("marshal connection data: {e}")))?;
        let now = now_utc();
        self.db().execute_params(
            "UPDATE providerConnections SET data = ?, updated_at = ? WHERE id = ?",
            &[
                JsonValue::String(encoded),
                JsonValue::String(now.clone()),
                JsonValue::String(id.to_string()),
            ],
        )?;
        let _ = now;
        Ok(())
    }

    /// GetMediaConnections retrieves provider connections eligible for media requests.
    pub fn get_media_connections(
        &self,
        provider: &str,
        active_only: bool,
        service_kind: Option<&str>,
    ) -> crate::Result<Vec<ProviderConnection>> {
        let conns = self.get_provider_connections(provider, active_only)?;
        let eligible: Vec<ProviderConnection> = conns
            .into_iter()
            .filter(|c| c.is_media_active(service_kind))
            .collect();
        Ok(eligible)
    }

    // ---------------------------------------------------------------------------
    // Vault integration is provided by vault.rs (seal_on_write, hydrate).
    // ---------------------------------------------------------------------------
}

/// scan_connection_row fills a ProviderConnection from a row shaped like
/// PROVIDER_CONNECTION_COLUMNS.
fn scan_connection_row(row: &[GraphValue]) -> crate::Result<ProviderConnection> {
    let get_text = |i: usize| match &row[i] {
        GraphValue::Text(s) => Some(s.to_string()),
        _ => None,
    };
    let get_i32 = |i: usize| match &row[i] {
        GraphValue::Integer(n) => Some(*n as i32),
        GraphValue::Real(f) => Some(*f as i32),
        _ => None,
    };
    let get_option_text = |i: usize| match &row[i] {
        GraphValue::Text(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    };
    let get_option_i32 = |i: usize| match &row[i] {
        GraphValue::Integer(n) if *n != 0 => Some(*n as i32),
        _ => None,
    };

    Ok(ProviderConnection {
        id: get_text(0).unwrap_or_default(),
        provider: get_text(1).unwrap_or_default(),
        auth_type: get_text(2).unwrap_or_default(),
        name: get_option_text(3),
        email: get_option_text(4),
        priority: get_option_i32(5),
        is_active: get_i32(6).unwrap_or(0),
        data: get_text(7).unwrap_or_default(),
        last_used_at: get_option_text(8),
        consecutive_use_count: get_option_i32(9),
        created_at: get_text(10).unwrap_or_default(),
        updated_at: get_text(11).unwrap_or_default(),
    })
}
