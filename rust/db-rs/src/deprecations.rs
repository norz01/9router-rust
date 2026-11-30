//! The Rust port of `internal/db/deprecations.go`.
//! Model deprecation tracking on Repo.

use crate::Repo;

use crate::Error;

/// deprecationScope is the kv scope the gateway files model deprecations under.
pub(crate) const DEPRECATION_SCOPE: &str = "modelDeprecations";

/// ErrModelNotDeprecated is returned when a model carries no recorded
/// deprecation.
pub const ERR_MODEL_NOT_DEPRECATED: &str = "model is not deprecated";

/// DeprecationStatus is the status of a model deprecation.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum DeprecationStatus {
    #[default]
    Unknown,
    Gone,
    Retired,
    Cooldown,
}

impl std::fmt::Display for DeprecationStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeprecationStatus::Unknown => write!(f, ""),
            DeprecationStatus::Gone => write!(f, "gone"),
            DeprecationStatus::Retired => write!(f, "retired"),
            DeprecationStatus::Cooldown => write!(f, "cooldown"),
        }
    }
}

/// ModelDeprecation is what the gateway knows about one provider's model.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ModelDeprecation {
    pub provider: String,
    pub model: String,
    pub status: DeprecationStatus,
    pub detected_at: String,
    pub cooldown_until: String,
    pub successor: Option<String>,
}

/// DeprecationKey builds the kv key for a provider/model pair.
pub fn deprecation_key(provider: &str, model: &str) -> String {
    format!("{}/{}", provider, model)
}

/// ModelCooldownSec is the cooldown duration in seconds for a transient cooldown.
pub const MODEL_COOLDOWN_SEC: i64 = 300; // 5 minutes

impl ModelDeprecation {
    /// IsCooldown reports whether the deprecation is a transient cooldown.
    pub fn is_cooldown(&self) -> bool {
        self.status == DeprecationStatus::Cooldown && !self.cooldown_until.is_empty()
    }
}

impl Repo {
    /// RecordModelDeprecation files what is known about a model that has gone
    /// away upstream.
    pub fn record_model_deprecation(&self, dep: &ModelDeprecation) -> crate::Result<()> {
        if dep.provider.is_empty()
            || dep.model.is_empty()
            || dep.status == DeprecationStatus::Unknown
        {
            return Err(Error::Db(
                "record model deprecation: provider, model and status are required".to_string(),
            ));
        }
        let mut dep = dep.clone();
        if dep.detected_at.is_empty() {
            dep.detected_at = crate::repos::now_utc();
        }

        // Never demote a permanent record to a transient cooldown.
        if dep.status == DeprecationStatus::Cooldown
            && let Ok(existing) = self.get_model_deprecation(&dep.provider, &dep.model)
        {
            match existing.status {
                DeprecationStatus::Gone | DeprecationStatus::Retired => return Ok(()),
                _ => {}
            }
        }

        let encoded = serde_json::to_string(&dep)
            .map_err(|e| Error::Db(format!("record model deprecation: {e}")))?;
        let key = deprecation_key(&dep.provider, &dep.model);
        self.set_kv(DEPRECATION_SCOPE, &key, &encoded)
            .map_err(|e| Error::Db(format!("record model deprecation: {e}")))?;
        Ok(())
    }

    /// RecordModelCooldown files a transient cooldown for a model.
    pub fn record_model_cooldown(&self, provider: &str, model: &str) -> crate::Result<()> {
        if provider.is_empty() || model.is_empty() {
            return Err(Error::Db(
                "record model cooldown: provider and model are required".to_string(),
            ));
        }
        let now = crate::repos::now_utc();
        let cooldown_until = now.clone();
        let dep = ModelDeprecation {
            provider: provider.to_string(),
            model: model.to_string(),
            status: DeprecationStatus::Cooldown,
            detected_at: now,
            cooldown_until,
            successor: None,
        };
        self.record_model_deprecation(&dep)
    }

    /// GetModelDeprecation returns what is recorded for one provider/model pair.
    pub fn get_model_deprecation(
        &self,
        provider: &str,
        model: &str,
    ) -> crate::Result<ModelDeprecation> {
        let key = deprecation_key(provider, model);
        let result = self.get_kv(DEPRECATION_SCOPE, &key)?;
        if result.is_none() {
            return Err(Error::Db(ERR_MODEL_NOT_DEPRECATED.to_string()));
        }
        let raw = result.unwrap();
        let dep: ModelDeprecation = serde_json::from_str(&raw)
            .map_err(|e| Error::Db(format!("get model deprecation {provider}/{model}: {e}")))?;
        Ok(dep)
    }

    /// ListModelDeprecations returns every recorded deprecation, optionally
    /// scoped to one provider.
    pub fn list_model_deprecations(
        &self,
        provider: &str,
    ) -> crate::Result<std::collections::HashMap<String, ModelDeprecation>> {
        let result = self.get_kv_scope(DEPRECATION_SCOPE)?;
        let mut out = std::collections::HashMap::new();
        for (key, raw) in result {
            let dep: ModelDeprecation =
                serde_json::from_str(&raw).unwrap_or_else(|_| ModelDeprecation::default());
            if dep.provider.is_empty() || dep.model.is_empty() {
                continue;
            }
            if !provider.is_empty() && dep.provider != provider {
                continue;
            }
            out.insert(key, dep);
        }
        Ok(out)
    }

    /// ClearModelDeprecation forgets one model.
    pub fn clear_model_deprecation(&self, provider: &str, model: &str) -> crate::Result<()> {
        let dep = match self.get_model_deprecation(provider, model) {
            Ok(d) => d,
            Err(_) => return Ok(()),
        };
        if dep.status == DeprecationStatus::Cooldown && dep.is_cooldown() {
            return Ok(());
        }
        let key = deprecation_key(provider, model);
        self.delete_kv(DEPRECATION_SCOPE, &key)
            .map_err(|e| Error::Db(format!("clear model deprecation: {e}")))?;
        Ok(())
    }

    /// RetainLiveModels drops the retired records of one provider whose model
    /// still appears in a freshly fetched catalogue.
    pub fn retain_live_models(
        &self,
        provider: &str,
        live: &std::collections::HashMap<String, bool>,
    ) -> crate::Result<i32> {
        let deps = self.list_model_deprecations(provider)?;
        let mut cleared: i32 = 0;
        for dep in deps.values() {
            let key = deprecation_key(provider, &dep.model);
            if !live.get(&key).unwrap_or(&false) {
                continue;
            }
            if dep.status == DeprecationStatus::Cooldown {
                continue;
            }
            self.clear_model_deprecation(provider, &dep.model)?;
            cleared += 1;
        }
        Ok(cleared)
    }
}

// ---------------------------------------------------------------------------
// KV store helpers
// ---------------------------------------------------------------------------

impl Repo {
    /// set_kv sets a key-value pair in the kv table.
    pub fn set_kv(&self, scope: &str, key: &str, value: &str) -> crate::Result<()> {
        self.db().execute_params(
            "INSERT INTO kv (scope, key, value) VALUES (?, ?, ?) \
             ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
            &[
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(key.to_string()),
                crate::JsonValue::String(value.to_string()),
            ],
        )?;
        Ok(())
    }

    /// get_kv gets a value from the kv table by scope and key.
    pub fn get_kv(&self, scope: &str, key: &str) -> crate::Result<Option<String>> {
        let result = self.db().query_params(
            "SELECT value FROM kv WHERE scope = ? AND key = ? LIMIT 1",
            &[
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(key.to_string()),
            ],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap()[0];
        let val = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        Ok(Some(val))
    }

    /// get_kv_scope gets all key-value pairs for a scope.
    pub fn get_kv_scope(
        &self,
        scope: &str,
    ) -> crate::Result<std::collections::HashMap<String, String>> {
        let result = self.db().query_params(
            "SELECT key, value FROM kv WHERE scope = ? ORDER BY key",
            &[crate::JsonValue::String(scope.to_string())],
        )?;
        let mut out = std::collections::HashMap::new();
        for row in result.rows() {
            let key = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let val = match &row[1] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            out.insert(key, val);
        }
        Ok(out)
    }

    /// delete_kv deletes a key-value pair from the kv table.
    pub fn delete_kv(&self, scope: &str, key: &str) -> crate::Result<()> {
        self.db().execute_params(
            "DELETE FROM kv WHERE scope = ? AND key = ?",
            &[
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(key.to_string()),
            ],
        )?;
        Ok(())
    }
}
