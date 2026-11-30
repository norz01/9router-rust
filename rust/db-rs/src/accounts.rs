//! The Rust port of `internal/db/accounts.go`.
//! Account management (model locking, health, cooldowns) on Repo.

use crate::{GraphValue, JsonValue, Repo};

use crate::Error;

// modelLockPrefix is the prefix for per-connection model lock fields.
pub(crate) const MODEL_LOCK_PREFIX: &str = "modelLock_";

// modelLockDataKey builds the JSON key used to store a model lock in the
// providerConnections.data JSON blob.
pub(crate) fn model_lock_data_key(model: &str) -> String {
    format!("$.\\\"{}{}\\\"", MODEL_LOCK_PREFIX, model)
}

/// ConnectionCooldownUntil reads the account-scoped quota cooldown a connection
/// carries in its data blob.
pub fn connection_cooldown_until(raw_data: &str) -> Option<String> {
    let raw = crate::accounts_oauth_lock::parse_conn_data(raw_data)?;
    crate::accounts_oauth_lock::read_timestamp_field(&raw, "rateLimitedUntil")
}

/// ConnectionRequiresReauth reports whether a connection is stamped
// reauth_required.
pub fn connection_requires_reauth(raw_data: &str) -> bool {
    crate::accounts_oauth_lock::connection_requires_reauth(raw_data)
}

/// ConnectionBlockedUntil returns the earliest instant the account becomes
// selectable again across the account-scoped cooldowns.
pub fn connection_blocked_until(raw_data: &str) -> Option<String> {
    crate::accounts_oauth_lock::connection_blocked_until(raw_data)
}

/// ConnectionAccountLockUntil reads the account-ban lockout timestamp a
/// connection carries in its data blob.
pub fn connection_account_lock_until(raw_data: &str) -> Option<String> {
    crate::accounts_oauth_lock::connection_account_lock_until(raw_data)
}

/// ConnectionModelLockedData reports whether a connection's already-loaded
// data blob carries an unexpired modelLock_<model> field.
pub fn connection_model_locked_data(raw_data: &str, model: &str) -> bool {
    if model.is_empty() {
        return false;
    }
    let raw: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(raw_data).unwrap_or_default();
    let key = format!("{}{}", MODEL_LOCK_PREFIX, model);
    let str_val = raw.get(&key).and_then(|v| v.as_str());
    if str_val.is_none() || str_val.unwrap().is_empty() {
        return false;
    }
    let t = chrono::DateTime::parse_from_rfc3339(str_val.unwrap());
    if t.is_err() {
        return false;
    }
    chrono::Utc::now() < t.unwrap()
}

impl Repo {
    /// update_connection_data updates the data column of a providerConnection.
    pub fn update_connection_data(&self, id: &str, data: &str) -> crate::Result<()> {
        let now = chrono::Utc::now().format("%+").to_string();
        self.db().execute_params(
            "UPDATE providerConnections SET data = ?, updated_at = ? WHERE id = ?",
            &[
                crate::JsonValue::String(data.to_string()),
                crate::JsonValue::String(now),
                crate::JsonValue::String(id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// RecordConnectionError stores the error message, status, and backoffLevel
    // on the connection row.
    pub fn record_connection_error(
        &self,
        conn_id: &str,
        status: i32,
        err_text: &str,
        backoff_level: i32,
    ) -> crate::Result<()> {
        self.record_connection_scoped_error(conn_id, "", "", status, err_text, backoff_level)
    }

    /// RecordConnectionScopedError stores the error message, status, model,
    // and source on the connection row.
    pub fn record_connection_scoped_error(
        &self,
        conn_id: &str,
        model: &str,
        source: &str,
        status: i32,
        err_text: &str,
        backoff_level: i32,
    ) -> crate::Result<()> {
        let now = chrono::Utc::now().format("%+").to_string();
        let mut last_error = serde_json::Map::new();
        last_error.insert("status".to_string(), serde_json::Value::from(status));
        last_error.insert("message".to_string(), serde_json::Value::String(err_text.to_string()));
        last_error.insert("timestamp".to_string(), serde_json::Value::String(now.clone()));
        let payload = serde_json::to_string(&last_error)
            .map_err(|e| Error::Db(format!("marshal last error for {}: {}", conn_id, e)))?;
        self.db().execute_params(
            "UPDATE providerConnections \
             SET data = json_set(data, \
               '$.backoffLevel', ?, \
               '$.lastError', json(?), \
               '$.status', 'error'), \
               updatedAt = ? \
             WHERE id = ?",
            &[
                crate::JsonValue::from(backoff_level),
                crate::JsonValue::String(payload),
                crate::JsonValue::String(now),
                crate::JsonValue::String(conn_id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// LockConnectionRateLimit stores the account-scoped cooldown and the error
    // that caused it.
    pub fn lock_connection_rate_limit(
        &self,
        conn_id: &str,
        until: &chrono::DateTime<chrono::Utc>,
        backoff_level: i32,
        status: i32,
        err_text: &str,
    ) -> crate::Result<()> {
        let now = chrono::Utc::now().format("%+").to_string();
        let mut last_error = serde_json::Map::new();
        last_error.insert("status".to_string(), serde_json::Value::from(status));
        last_error.insert("message".to_string(), serde_json::Value::String(err_text.to_string()));
        last_error.insert("timestamp".to_string(), serde_json::Value::String(now.clone()));
        let payload = serde_json::to_string(&last_error)
            .map_err(|e| Error::Db(format!("marshal last error for {}: {}", conn_id, e)))?;
        self.db().execute_params(
            "UPDATE providerConnections \
             SET data = json_set(data, \
               '$.rateLimitedUntil', ?, \
               '$.backoffLevel', ?, \
               '$.lastError', json(?), \
               '$.status', 'error'), \
               updatedAt = ? \
             WHERE id = ?",
            &[
                crate::JsonValue::String(until.format("%+").to_string()),
                crate::JsonValue::from(backoff_level),
                crate::JsonValue::String(payload),
                crate::JsonValue::String(now),
                crate::JsonValue::String(conn_id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// ClearConnectionRateLimit drops the account-scoped cooldown after a request
    // was served.
    pub fn clear_connection_rate_limit(&self, conn_id: &str) -> crate::Result<()> {
        let now = chrono::Utc::now().format("%+").to_string();
        self.db().execute_params(
            "UPDATE providerConnections \
             SET data = json_set(data, \
               '$.rateLimitedUntil', NULL, \
               '$.lastError', NULL, \
               '$.status', 'active', \
               '$.backoffLevel', 0), \
               updatedAt = ? \
             WHERE id = ?",
            &[
                crate::JsonValue::String(now),
                crate::JsonValue::String(conn_id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// ClearConnectionModelLocks drops every per-model lock a connection carries.
    pub fn clear_connection_model_locks(
        &self,
        conn_id: &str,
    ) -> crate::Result<()> {
        let result = self.db().query_params(
            "SELECT data FROM providerConnections WHERE id = ?",
            &[crate::JsonValue::String(conn_id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(());
        }
        let row = &result.rows().next().unwrap()[0];
        let raw_data = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => return Ok(()),
        };
        let mut data_map: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&raw_data).unwrap_or_default();
        let mut changed = false;
        for k in data_map.keys() {
            if k.starts_with(MODEL_LOCK_PREFIX) && data_map[k] != serde_json::Value::Null {
                data_map.insert(k.clone(), serde_json::Value::Null);
                changed = true;
            }
        }
        if !changed {
            return Ok(());
        }
        let encoded = serde_json::to_string(&data_map)
            .map_err(|e| Error::Db(format!("clear connection model locks {}: {}", conn_id, e)))?;
        self.update_connection_data(conn_id, &encoded)
    }

    /// IsConnectionModelLocked checks whether the given connection has an active
    // modelLock_<model> field in its data JSON blob.
    pub fn is_connection_model_locked(
        &self,
        conn_id: &str,
        model: &str,
    ) -> crate::Result<bool> {
        let result = self.db().query_params(
            "SELECT data FROM providerConnections WHERE id = ?",
            &[crate::JsonValue::String(conn_id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(false);
        }
        let row = &result.rows().next().unwrap()[0];
        let raw_data = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => return Ok(false),
        };
        let raw: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&raw_data).unwrap_or_default();
        let key = format!("{}{}", MODEL_LOCK_PREFIX, model);
        let val = raw.get(&key);
        if val.is_none() {
            return Ok(false);
        }
        let str_val = val.unwrap().as_str();
        if str_val.is_none() || str_val.unwrap().is_empty() {
            return Ok(false);
        }
        let t = chrono::DateTime::parse_from_rfc3339(str_val.unwrap());
        if t.is_err() {
            return Ok(false);
        }
        Ok(chrono::Utc::now() < t.unwrap())
    }

    /// UnlockConnectionModel removes a per-connection model lock by setting
    // modelLock_<model> to null and resetting backoffLevel to 0.
    pub fn unlock_connection_model(&self, conn_id: &str, model: &str) -> crate::Result<()> {
        let now = chrono::Utc::now().format("%+").to_string();
        self.db().execute_params(
            "UPDATE providerConnections SET data = json_set(data, ?, json('null'), '$.backoffLevel', 0), updated_at = ? WHERE id = ?",
            &[
                crate::JsonValue::String(model_lock_data_key(model)),
                crate::JsonValue::String(now),
                crate::JsonValue::String(conn_id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// ResetConnectionHealthState clears model locks, error codes, rate limits,
    // and resets backoff on a connection when activated or re-validated.
    pub fn reset_connection_health_state(&self, conn_id: &str) -> crate::Result<()> {
        let result = self.db().query_params(
            "SELECT data FROM providerConnections WHERE id = ?",
            &[crate::JsonValue::String(conn_id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(());
        }
        let row = &result.rows().next().unwrap()[0];
        let raw_data = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => return Ok(()),
        };
        let mut data_map: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&raw_data).unwrap_or_default();
        data_map.insert("errorCode".to_string(), serde_json::Value::Null);
        data_map.insert("rateLimitedUntil".to_string(), serde_json::Value::Null);
        data_map.insert("oauthLockedUntil".to_string(), serde_json::Value::Null);
        data_map.insert("oauthFailureCount".to_string(), serde_json::Value::from(0));
        data_map.insert("backoffLevel".to_string(), serde_json::Value::from(0));
        for k in data_map.keys() {
            if k.starts_with(MODEL_LOCK_PREFIX) {
                data_map.insert(k.clone(), serde_json::Value::Null);
            }
        }
        let new_bytes = serde_json::to_string(&data_map)
            .map_err(|e| Error::Db(format!("reset connection health state {}: {}", conn_id, e)))?;
        let now = chrono::Utc::now().format("%+").to_string();
        self.db().execute_params(
            "UPDATE providerConnections SET data = ?, updated_at = ? WHERE id = ?",
            &[
                crate::JsonValue::String(new_bytes),
                crate::JsonValue::String(now),
                crate::JsonValue::String(conn_id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// GetConnectionBackoffLevel reads the backoffLevel from a connection's data.
    // Returns 0 when not set or on error.
    pub fn get_connection_backoff_level(&self, conn_id: &str) -> i32 {
        let result = self.db().query_params(
            "SELECT data FROM providerConnections WHERE id = ?",
            &[crate::JsonValue::String(conn_id.to_string())],
        )?;
        if result.row_count() == 0 {
            return 0;
        }
        let row = &result.rows().next().unwrap()[0];
        let raw_data = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => return 0,
        };
        let raw: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&raw_data).unwrap_or_default();
        raw.get("backoffLevel")
            .and_then(|v| v.as_f64())
            .map(|f| f as i32)
            .unwrap_or(0)
    }

    /// IsProviderAvailable returns true if at least one active connection for
    // the given provider has no active modelLock_<model>. Returns true when no
    // connections exist.
    pub fn is_provider_available(
        &self,
        provider: &str,
        model: &str,
    ) -> bool {
        if provider.is_empty() {
            return true;
        }
        let result = self.db().query_params(
            "SELECT data FROM providerConnections WHERE provider = ? AND is_active = 1",
            &[crate::JsonValue::String(provider.to_string())],
        );
        let Ok(result) = result else {
            return true;
        };
        if result.row_count() == 0 {
            return true;
        }
        let mut rows_seen = false;
        for row in result.rows() {
            rows_seen = true;
            let raw_data = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            if !connection_model_locked_data(&raw_data, model) {
                return true;
            }
        }
        !rows_seen
    }

    /// ResetProviderHealth clears modelLock_* fields on provider connections.
    pub fn reset_provider_health(
        &self,
        provider: &str,
        model: &str,
    ) -> crate::Result<()> {
        if provider.is_empty() && model.is_empty() {
            return self.clear_all_model_locks();
        }
        if model.is_empty() {
            return self.clear_provider_model_locks(provider);
        }
        return self.clear_specific_model_lock(provider, model);
    }

    for (id, data) in &pairs {
            self.clear_connection_model_locks(id)?;
        }
        Ok(())
    }

    /// clear_provider_model_locks clears model locks for a provider.
    fn clear_provider_model_locks(&self, provider: &str) -> crate::Result<()> {
        let result = self.db().query_params(
            "SELECT id, data FROM providerConnections WHERE provider = ?",
            &[crate::JsonValue::String(provider.to_string())],
        )?;
        let pairs: Vec<(String, String)> = result
            .rows()
            .filter_map(|row| {
                let id = match &row[0] {
                    crate::GraphValue::Text(s) => s.to_string(),
                    _ => return None,
                };
                let data = match &row[1] {
                    crate::GraphValue::Text(s) => s.to_string(),
                    _ => return None,
                };
                Some((id, data))
            })
            .collect();
        for (id, data) in &pairs {
            self.clear_connection_model_locks(id)?;
        }
        Ok(())
    }

    /// clear_specific_model_lock clears a specific model lock for a provider.
    fn clear_specific_model_lock(&self, provider: &str, model: &str) -> crate::Result<()> {
        let key = model_lock_data_key(model);
        let result = self.db().query_params(
            "SELECT id, data FROM providerConnections WHERE provider = ?",
            &[crate::JsonValue::String(provider.to_string())],
        )?;
        let pairs: Vec<(String, String)> = result
            .rows()
            .filter_map(|row| {
                let id = match &row[0] {
                    crate::GraphValue::Text(s) => s.to_string(),
                    _ => return None,
                };
                let data = match &row[1] {
                    crate::GraphValue::Text(s) => s.to_string(),
                    _ => return None,
                };
                Some((id, data))
            })
            .collect();
        for (id, data) in &pairs {
            let locked = connection_model_locked_data(data, model);
            if !locked {
                continue;
            }
            self.db().execute_params(
                "UPDATE providerConnections SET data = json_set(data, ?, json('null'), '$.backoffLevel', 0), updated_at = datetime('now') WHERE id = ?",
                &[
                    crate::JsonValue::String(key),
                    crate::JsonValue::String(id.to_string()),
                ],
            )?;
        }
        Ok(())
    }
}
