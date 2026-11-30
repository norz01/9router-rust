//! The Rust port of `internal/db/providernodes.go`.
//! Provider node CRUD methods on Repo.

use crate::{GraphValue, JsonValue, Repo, aliases::split_custom_model_key};
use models_rs::ProviderNode;

use crate::Error;

/// Shared column list for every providerNodes read.
pub(crate) const PROVIDER_NODE_COLUMNS: &str = "id, type, name, data, created_at, updated_at";

/// ProviderNodeData holds parsed fields from the providerNodes.data JSON blob.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ProviderNodeData {
    pub prefix: String,
    pub api_type: String,
    pub base_url: String,
    pub custom_json: Option<serde_json::Value>,
    pub media_enabled: Option<bool>,
    pub is_media_active_field: Option<bool>,
    pub disabled_kinds: Vec<String>,
}

impl ProviderNodeData {
    /// IsMediaActive reports whether the provider node data permits media routing
    /// for the service kind. Defaults to true when unspecified.
    pub fn is_media_active(&self, service_kind: Option<&str>) -> bool {
        if self.media_enabled == Some(false) {
            return false;
        }
        if self.is_media_active_field == Some(false) {
            return false;
        }
        if let Some(kind) = service_kind.filter(|k| !k.is_empty()) {
            for k in &self.disabled_kinds {
                if k == "media" || k == kind {
                    return false;
                }
            }
        }
        true
    }
}

/// parse_provider_node_data extracts the JSON-encoded data field from a providerNode row.
fn parse_provider_node_data(raw: &str) -> Option<ProviderNodeData> {
    if raw.is_empty() {
        return None;
    }
    let d: ProviderNodeData = match serde_json::from_str(raw) {
        Ok(d) => d,
        Err(_) => return None,
    };
    Some(d)
}

impl Repo {
    /// GetProviderNodeByID retrieves a provider node by its primary key.
    /// Returns (None, None) when no row matches.
    pub fn get_provider_node_by_id(
        &self,
        id: &str,
    ) -> crate::Result<(Option<ProviderNode>, Option<ProviderNodeData>)> {
        let result = self.db().query_params(
            format!("SELECT {PROVIDER_NODE_COLUMNS} FROM providerNodes WHERE id = ? LIMIT 1")
                .as_str(),
            &[JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok((None, None));
        }
        let row = &result.rows().next().unwrap();
        let node = scan_provider_node_row(row)?;
        let node_data = parse_provider_node_data(&node.data);
        Ok((Some(node), node_data))
    }

    /// GetProviderNodeByPrefix searches providerNodes for one whose data JSON
    /// "prefix" field matches. Returns (None, None) when no row matches.
    pub fn get_provider_node_by_prefix(
        &self,
        prefix: &str,
    ) -> crate::Result<(Option<ProviderNode>, Option<ProviderNodeData>)> {
        let result = self
            .db()
            .query(format!("SELECT {PROVIDER_NODE_COLUMNS} FROM providerNodes").as_str())?;
        for row in result.rows() {
            let node = scan_provider_node_row(row)?;
            let node_data = parse_provider_node_data(&node.data);
            if let Some(nd) = &node_data
                && nd.prefix == prefix
            {
                return Ok((Some(node), Some(nd.clone())));
            }
        }
        Ok((None, None))
    }

    /// GetProviderNodePrefixMap returns a mapping of providerNode.id -> prefix
    /// from the data JSON.
    pub fn get_provider_node_prefix_map(
        &self,
    ) -> crate::Result<std::collections::HashMap<String, String>> {
        let result = self.db().query("SELECT id, data FROM providerNodes")?;
        let mut prefix_map = std::collections::HashMap::new();
        for row in result.rows() {
            let id = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let data = match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            if let Some(nd) = parse_provider_node_data(&data)
                && !nd.prefix.is_empty()
            {
                prefix_map.insert(id, nd.prefix);
            }
        }
        Ok(prefix_map)
    }

    /// GetProviderNodes returns all provider nodes from the database.
    pub fn get_provider_nodes(&self) -> crate::Result<Vec<ProviderNode>> {
        let result = self.db().query_params(
            format!("SELECT {PROVIDER_NODE_COLUMNS} FROM providerNodes ORDER BY created_at ASC")
                .as_str(),
            &[],
        )?;
        let mut nodes = Vec::new();
        for row in result.rows() {
            nodes.push(scan_provider_node_row(row)?);
        }
        Ok(nodes)
    }

    /// CreateProviderNode inserts a new provider node.
    pub fn create_provider_node(
        &self,
        id: &str,
        node_type: &str,
        name: &str,
        data: &str,
    ) -> crate::Result<ProviderNode> {
        let now = crate::repos::now_utc();
        let name_val = if name.is_empty() {
            JsonValue::Null
        } else {
            JsonValue::String(name.to_string())
        };
        let type_val = if node_type.is_empty() {
            JsonValue::Null
        } else {
            JsonValue::String(node_type.to_string())
        };
        self.db().execute_params(
            "INSERT INTO providerNodes (id, type, name, data, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                JsonValue::String(id.to_string()),
                type_val,
                name_val,
                JsonValue::String(data.to_string()),
                JsonValue::String(now.clone()),
                JsonValue::String(now.clone()),
            ],
        )?;
        Ok(ProviderNode {
            id: id.to_string(),
            r#type: if node_type.is_empty() {
                None
            } else {
                Some(node_type.to_string())
            },
            name: if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            },
            data: data.to_string(),
            created_at: now.clone(),
            updated_at: now.clone(),
        })
    }

    /// UpdateProviderNode updates a provider node's name and data JSON,
    /// returning the refreshed row.
    pub fn update_provider_node(
        &self,
        id: &str,
        name: &str,
        data: &str,
    ) -> crate::Result<ProviderNode> {
        let now = crate::repos::now_utc();
        let name_val = if name.is_empty() {
            JsonValue::Null
        } else {
            JsonValue::String(name.to_string())
        };
        self.db().execute_params(
            "UPDATE providerNodes SET name = ?, data = ?, updated_at = ? WHERE id = ?",
            &[
                name_val,
                JsonValue::String(data.to_string()),
                JsonValue::String(now.clone()),
                JsonValue::String(id.to_string()),
            ],
        )?;
        let result = self.db().query_params(
            format!("SELECT {PROVIDER_NODE_COLUMNS} FROM providerNodes WHERE id = ? LIMIT 1")
                .as_str(),
            &[JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Err(Error::Db(format!("provider node {id} not found")));
        }
        let row = &result.rows().next().unwrap();
        scan_provider_node_row(row)
    }

    /// DeleteProviderNode deletes a provider node, its associated connections,
    /// and any custom models registered under its alias.
    pub fn delete_provider_node(&self, id: &str) -> crate::Result<()> {
        // Check existence
        let result = self.db().query_params(
            "SELECT COUNT(1) FROM providerNodes WHERE id = ?",
            &[JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(());
        }
        let row = &result.rows().next().unwrap()[0];
        let exists: i64 = match row {
            GraphValue::Integer(n) => *n,
            _ => 0,
        };
        if exists == 0 {
            return Ok(());
        }

        // Delete connections for this provider
        self.db().execute_params(
            "DELETE FROM providerConnections WHERE provider = ?",
            &[JsonValue::String(id.to_string())],
        )?;

        // Prune custom models registered under this node's alias
        self.prune_custom_models(id)?;

        // Delete the node
        self.db().execute_params(
            "DELETE FROM providerNodes WHERE id = ?",
            &[JsonValue::String(id.to_string())],
        )?;
        Ok(())
    }

    /// prune_custom_models removes any customModels kv rows whose key starts
    /// with the node's alias or whose JSON value declares the node as its
    /// providerAlias.
    fn prune_custom_models(&self, id: &str) -> crate::Result<()> {
        let result = self
            .db()
            .query("SELECT key, value FROM kv WHERE scope = 'customModels'")?;
        let mut to_delete = Vec::new();
        for row in result.rows() {
            let key = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let raw = match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let (key_alias, _, ok) = split_custom_model_key(&key);
            let key_alias = if ok { key_alias } else { String::new() };
            let val_alias = self.custom_model_value_alias(&raw);
            if key_alias == id || val_alias == id {
                to_delete.push(key);
            }
        }
        for k in &to_delete {
            self.db().execute_params(
                "DELETE FROM kv WHERE scope = 'customModels' AND key = ?",
                &[JsonValue::String(k.clone())],
            )?;
        }
        Ok(())
    }

    /// custom_model_value_alias extracts the providerAlias from the JSON-encoded
    /// value, returning an empty string if unmarshaling fails or providerAlias
    /// is absent.
    fn custom_model_value_alias(&self, value: &str) -> String {
        let decoded: serde_json::Value = match serde_json::from_str(value) {
            Ok(d) => d,
            Err(_) => return String::new(),
        };
        decoded
            .get("providerAlias")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }
}

/// scan_provider_node_row fills a ProviderNode from a row shaped like
/// PROVIDER_NODE_COLUMNS.
fn scan_provider_node_row(row: &[GraphValue]) -> crate::Result<ProviderNode> {
    let get_text = |i: usize| match &row[i] {
        GraphValue::Text(s) => s.to_string(),
        _ => String::new(),
    };
    let get_option_text = |i: usize| match &row[i] {
        GraphValue::Text(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    };

    Ok(ProviderNode {
        id: get_text(0),
        r#type: get_option_text(1),
        name: get_option_text(2),
        data: get_text(3),
        created_at: get_text(4),
        updated_at: get_text(5),
    })
}
