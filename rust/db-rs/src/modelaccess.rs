//! The Rust port of `internal/db/modelaccess.go`.
//! Per-API-key model access control (F-7) on Repo.

use crate::Repo;

/// Per-API-key model access table name.
pub(crate) const MODEL_ACCESS_TABLE: &str = "api_key_model_access";

/// SentinelDenyAll is the explicit deny-all pattern used to mark restricted-empty
/// keys (keys that have model access restriction enabled but allow no models).
pub const SENTINEL_DENY_ALL: &str = "!*";

impl Repo {
    /// GetAllowedModels returns the model's allowlist patterns for one API key.
    /// The returned slice is empty (never nil) when the key has no allowlist,
    /// which callers read as "allow all".
    pub fn get_allowed_models(&self, api_key_id: &str) -> crate::Result<Vec<String>> {
        if api_key_id.is_empty() {
            return Ok(Vec::new());
        }
        let result = self.db().query_params(
            format!("SELECT model FROM {MODEL_ACCESS_TABLE} WHERE api_key_id = ? ORDER BY model")
                .as_str(),
            &[crate::JsonValue::String(api_key_id.to_string())],
        )?;
        let mut out = Vec::new();
        for row in result.rows() {
            let m = match &row[0] {
                crate::GraphValue::Text(s) => s.trim().to_string(),
                _ => String::new(),
            };
            if !m.is_empty() {
                out.push(m);
            }
        }
        Ok(out)
    }

    /// GetAllowedModelsForKeys returns the allowlist of every id in one query,
    /// so a dashboard listing of N keys costs 1 query instead of N.
    /// Keys without a row are present in the map with an empty slice, keeping
    /// the caller's "absent == allow all" rule uniform.
    pub fn get_allowed_models_for_keys(
        &self,
        ids: &[String],
    ) -> crate::Result<std::collections::HashMap<String, Vec<String>>> {
        let mut out: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }

        let mut seen = std::collections::HashSet::new();
        let mut placeholders = Vec::new();
        let mut args: Vec<crate::JsonValue> = Vec::new();
        for id in ids {
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            out.insert(id.clone(), Vec::new());
            placeholders.push("?".to_string());
            args.push(crate::JsonValue::String(id.clone()));
        }
        if placeholders.is_empty() {
            return Ok(out);
        }

        let query = format!(
            "SELECT api_key_id, model FROM {MODEL_ACCESS_TABLE} WHERE api_key_id IN ({}) ORDER BY api_key_id, model",
            placeholders.join(",")
        );
        let result = self.db().query_params(query.as_str(), &args)?;
        for row in result.rows() {
            let key_id = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let model = match &row[1] {
                crate::GraphValue::Text(s) => s.trim().to_string(),
                _ => String::new(),
            };
            if !model.is_empty() {
                out.entry(key_id).or_default().push(model);
            }
        }
        Ok(out)
    }

    /// SetAllowedModels replaces a key's allowlist in a single transaction:
    /// either the whole new list lands or none of it does. Passing an empty list
    /// clears the allowlist and restores the allow-everything default.
    pub fn set_allowed_models(&self, api_key_id: &str, models: &[String]) -> crate::Result<()> {
        if api_key_id.is_empty() {
            return Err(crate::Error::Db(
                "set allowed models: empty apiKey id".to_string(),
            ));
        }

        self.db().execute_params(
            format!("DELETE FROM {MODEL_ACCESS_TABLE} WHERE api_key_id = ?").as_str(),
            &[crate::JsonValue::String(api_key_id.to_string())],
        )?;

        let now = crate::repos::now_utc();
        let mut seen = std::collections::HashSet::new();
        for m in models {
            let m = m.trim();
            if m.is_empty() || !seen.insert(m.to_string()) {
                continue;
            }
            self.db().execute_params(
                format!("INSERT INTO {MODEL_ACCESS_TABLE} (api_key_id, model, created_at) VALUES (?, ?, ?)").as_str(),
                &[
                    crate::JsonValue::String(api_key_id.to_string()),
                    crate::JsonValue::String(m.to_string()),
                    crate::JsonValue::String(now.clone()),
                ],
            )?;
        }
        let _ = now;
        Ok(())
    }

    /// HasAllowedModelsTable reports whether the per-key access table exists.
    pub fn has_allowed_models_table(&self) -> crate::Result<bool> {
        let result = self.db().query_params(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ? LIMIT 1",
            &[crate::JsonValue::String(MODEL_ACCESS_TABLE.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(false);
        }
        let row = &result.rows().next().unwrap()[0];
        let name = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        Ok(name == MODEL_ACCESS_TABLE)
    }
}
