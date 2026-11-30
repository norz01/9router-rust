//! The Rust port of `internal/db/apikeys.go`.
//! API key management methods on Repo.

use crate::Repo;
use models_rs::APIKey;

use crate::Error;

/// errNoSuchApiKey signals an update that matched no row.
pub(crate) const ERR_NO_SUCH_API_KEY: &str = "no such api key";

/// Full column list for apiKeys read (F-2 budget columns included).
const API_KEY_COLUMNS: &str = "id, key, name, machine_id, is_active, created_at, \
    rate_limit_rpm, rate_limit_tpm, rate_limit_concurrency, \
    token_quota, queue_timeout_ms, context_limit, \
    key_hash, lookup_hash, key_display, \
    expires_at, last_used_at, used_count, metadata, plan_id, \
    limit_micros, limit_tokens, budget_period, alert_pct, hard_cutoff";

/// Pre-F-2 read: everything above except the five budget columns.
const API_KEY_COLUMNS_LEGACY: &str = "id, key, name, machine_id, is_active, created_at, \
    rate_limit_rpm, rate_limit_tpm, rate_limit_concurrency, \
    token_quota, queue_timeout_ms, \
    key_hash, lookup_hash, key_display, \
    expires_at, last_used_at, used_count, metadata, plan_id";

/// Sentinel prefix for hashed key rows. `apiKeys.key` is TEXT UNIQUE NOT NULL,
/// so every row cannot simply be blanked to the same value — the second hashed
/// key would collide with the first. The sentinel is derived from that row's
/// lookup hash, which makes it unique per row, and carries a prefix no client
/// ever sends, so a legacy `WHERE key = ?` lookup can never authenticate
/// against it.
const HASHED_KEY_PREFIX: &str = "\x00argon2id:";

fn hashed_key_sentinel(lookup_hash: &str) -> String {
    format!("{HASHED_KEY_PREFIX}{lookup_hash}")
}

/// IsHashedKeyRow reports whether a row is a pre-#199 hashed row: its `key`
/// column holds the sentinel rather than a secret, so the plaintext is
/// unrecoverable. Such a row still authenticates through its argon2id verifier
/// but cannot be revealed in the dashboard.
pub fn is_hashed_key_row(k: &APIKey) -> bool {
    k.key.starts_with(HASHED_KEY_PREFIX)
}

impl Repo {
    /// additiveColumnsPresent reports whether the apiKeys table carries the
    /// F-2 budget columns and the per-key context ceiling. The answer is cached
    /// because it is a property of the schema, which does not change while the
    /// process runs.
    pub fn additive_columns_present(&self) -> bool {
        // Fast path: already probed
        {
            let cached = self.budget_cols.read().unwrap();
            if *cached {
                return true;
            }
        }

        // Probe once
        self.budget_cols_once.call_once(|| {
            let result = self.db().query("PRAGMA table_info(apiKeys)");
            if let Ok(result) = result {
                let mut has_budget = false;
                let mut has_context_limit = false;
                for row in result.rows() {
                    let name = match &row[1] {
                        crate::GraphValue::Text(s) => s.to_string(),
                        _ => continue,
                    };
                    match name.as_str() {
                        "limit_micros" => has_budget = true,
                        "context_limit" => has_context_limit = true,
                        _ => {}
                    }
                }
                // Only cache if the probe succeeded cleanly
                if has_budget && has_context_limit {
                    *self.budget_cols.write().unwrap() = true;
                }
            }
        });

        *self.budget_cols.read().unwrap()
    }

    /// apiKeyColumnsFor returns the key read for the schema in hand: the full
    /// read when the additive columns exist, the pre-F-2 read when they do not.
    pub fn api_key_columns_for(&self) -> &str {
        if self.additive_columns_present() {
            API_KEY_COLUMNS
        } else {
            API_KEY_COLUMNS_LEGACY
        }
    }

    /// ValidateApiKey checks if the given API key exists and is active.
    /// Legacy plaintext path; hashed rows are resolved through
    /// FindApiKeyByLookup plus an argon2id verification.
    pub fn validate_api_key(&self, key: &str) -> crate::Result<bool> {
        let result = self.db().query_params(
            "SELECT is_active FROM apiKeys WHERE key = ? LIMIT 1",
            &[crate::JsonValue::String(key.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(false);
        }
        let row = &result.rows().next().unwrap()[0];
        let active = match row {
            crate::GraphValue::Integer(n) => *n,
            crate::GraphValue::Real(f) => *f as i64,
            _ => 0,
        };
        Ok(active == 1)
    }

    /// query_api_key runs a single-row apiKeys read and maps the scanned columns.
    fn query_api_key(&self, where_clause: &str, arg: &str) -> crate::Result<Option<APIKey>> {
        let with_additive = self.additive_columns_present();
        let columns = if with_additive {
            API_KEY_COLUMNS
        } else {
            API_KEY_COLUMNS_LEGACY
        };
        let sql = format!("SELECT {columns} {where_clause}");
        let result = self
            .db()
            .query_params(sql.as_str(), &[crate::JsonValue::String(arg.to_string())])?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        let api_key = scan_api_key_row(row, with_additive)?;
        Ok(Some(api_key))
    }

    /// GetApiKeyByKey retrieves detailed APIKey information by plaintext key.
    /// Kept for legacy rows whose `key` column still holds the secret; hashed
    /// rows have a blank `key` and are found via FindApiKeyByLookup.
    pub fn get_api_key_by_key(&self, key: &str) -> crate::Result<Option<APIKey>> {
        self.query_api_key("WHERE key = ? LIMIT 1", key)
    }

    /// FindApiKeyByLookup retrieves an APIKey by its SHA-256 lookup hash (F-6).
    /// This is the primary lookup path for hashed rows; it never compares
    /// plaintext. It returns (None) when no row matches.
    pub fn find_api_key_by_lookup(&self, lookup_hash: &str) -> crate::Result<Option<APIKey>> {
        if lookup_hash.is_empty() {
            return Ok(None);
        }
        self.query_api_key("WHERE lookup_hash = ? LIMIT 1", lookup_hash)
    }

    /// GetApiKeyByID retrieves one key by its row id rather than by its secret.
    pub fn get_api_key_by_id(&self, id: &str) -> crate::Result<Option<APIKey>> {
        self.query_api_key("WHERE id = ? LIMIT 1", id)
    }

    /// HashApiKeyRow fills the F-6 hash columns for a row and replaces the
    /// plaintext `key` column with the hashed-row sentinel.
    pub fn hash_api_key_row(
        &self,
        id: &str,
        key_hash: &str,
        lookup_hash: &str,
        key_display: &str,
    ) -> crate::Result<()> {
        let result = self.db().execute_params(
            "UPDATE apiKeys SET key = ?, key_hash = ?, lookup_hash = ?, key_display = ? WHERE id = ?",
            &[
                crate::JsonValue::String(hashed_key_sentinel(lookup_hash)),
                crate::JsonValue::String(key_hash.to_string()),
                crate::JsonValue::String(lookup_hash.to_string()),
                crate::JsonValue::String(key_display.to_string()),
                crate::JsonValue::String(id.to_string()),
            ],
        )?;
        let _ = result;
        if self.db().changes() == 0 {
            return Err(Error::Db(format!(
                "hash api key row {id}: {ERR_NO_SUCH_API_KEY}"
            )));
        }
        Ok(())
    }

    /// RotateApiKeySecret replaces a row's secret with a new plaintext value and
    /// refreshes its masked display. The hash columns are cleared rather than
    /// left stale.
    pub fn rotate_api_key_secret(
        &self,
        id: &str,
        plaintext: &str,
        key_display: &str,
    ) -> crate::Result<()> {
        let result = self.db().execute_params(
            "UPDATE apiKeys SET key = ?, key_display = ?, key_hash = '', lookup_hash = '' WHERE id = ?",
            &[
                crate::JsonValue::String(plaintext.to_string()),
                crate::JsonValue::String(key_display.to_string()),
                crate::JsonValue::String(id.to_string()),
            ],
        )?;
        let _ = result;
        if self.db().changes() == 0 {
            return Err(Error::Db(format!(
                "rotate api key secret {id}: {ERR_NO_SUCH_API_KEY}"
            )));
        }
        Ok(())
    }

    /// SetApiKeyDisplay records the masked form of a row's secret without touching
    /// the secret itself.
    pub fn set_api_key_display(&self, id: &str, key_display: &str) -> crate::Result<()> {
        let result = self.db().execute_params(
            "UPDATE apiKeys SET key_display = ? WHERE id = ?",
            &[
                crate::JsonValue::String(key_display.to_string()),
                crate::JsonValue::String(id.to_string()),
            ],
        )?;
        let _ = result;
        if self.db().changes() == 0 {
            return Err(Error::Db(format!(
                "set api key display {id}: {ERR_NO_SUCH_API_KEY}"
            )));
        }
        Ok(())
    }

    /// UpdateApiKeyUsage increments usedCount and sets lastUsedAt.
    pub fn update_api_key_usage(&self, key_id: &str) -> crate::Result<()> {
        let now = crate::repos::now_utc();
        self.db().execute_params(
            "UPDATE apiKeys SET lastUsedAt = ?, usedCount = usedCount + 1 WHERE id = ?",
            &[
                crate::JsonValue::String(now),
                crate::JsonValue::String(key_id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// GetApiKeyTokenUsage returns the cumulative prompt+completion tokens a key
    /// has spent. Stubbed: full quota-reset tracking is not yet ported; returns
    /// 0 (unspent) so the rate limiter degrades to "allow" for token quota.
    pub fn get_api_key_token_usage(&self, _raw_key: &str) -> crate::Result<i64> {
        Ok(0)
    }
}

/// scan_api_key_row fills an APIKey from a row shaped like API_KEY_COLUMNS
/// (or API_KEY_COLUMNS_LEGACY when with_additive is false).
fn scan_api_key_row(row: &[crate::GraphValue], with_additive: bool) -> crate::Result<APIKey> {
    let get_text = |i: usize| match &row[i] {
        crate::GraphValue::Text(s) => Some(s.to_string()),
        _ => None,
    };
    let get_i32 = |i: usize| match &row[i] {
        crate::GraphValue::Integer(n) => Some(*n as i32),
        crate::GraphValue::Real(f) => Some(*f as i32),
        _ => None,
    };
    let get_i64 = |i: usize| match &row[i] {
        crate::GraphValue::Integer(n) => Some(*n),
        crate::GraphValue::Real(f) => Some(*f as i64),
        _ => None,
    };
    let get_option_text = |i: usize| match &row[i] {
        crate::GraphValue::Text(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    };
    let get_option_i32 = |i: usize| match &row[i] {
        crate::GraphValue::Integer(n) if *n != 0 => Some(*n as i32),
        _ => None,
    };

    // Column indices for the legacy (non-additive) read:
    // 0 id, 1 key, 2 name, 3 machine_id, 4 is_active, 5 created_at,
    // 6 rate_limit_rpm, 7 rate_limit_tpm, 8 rate_limit_concurrency,
    // 9 token_quota, 10 queue_timeout_ms,
    // 11 key_hash, 12 lookup_hash, 13 key_display,
    // 14 expires_at, 15 last_used_at, 16 used_count, 17 metadata, 18 plan_id
    let id = get_text(0).unwrap_or_default();
    let key = get_text(1).unwrap_or_default();
    let name = get_option_text(2);
    let machine_id = get_option_text(3);
    let is_active = get_i32(4).unwrap_or(0);
    let created_at = get_text(5).unwrap_or_default();
    let rate_limit_rpm = get_option_i32(6);
    let rate_limit_tpm = get_option_i32(7);
    let rate_limit_concurrency = get_option_i32(8);
    let token_quota = get_option_i32(9);
    let queue_timeout_ms = get_option_i32(10);

    let (context_limit, limit_micros, limit_tokens, budget_period, alert_pct, hard_cutoff) =
        if with_additive {
            // Columns 19-23 for additive read:
            // 19 context_limit, 20 key_hash, 21 lookup_hash, 22 key_display,
            // 23 expires_at, 24 last_used_at, 25 used_count, 26 metadata, 27 plan_id,
            // 28 limit_micros, 29 limit_tokens, 30 budget_period, 31 alert_pct, 32 hard_cutoff
            // Wait — the additive columns are interleaved differently than legacy.
            // Let me re-check the column order.
            //
            // API_KEY_COLUMNS:
            // 0 id, 1 key, 2 name, 3 machine_id, 4 is_active, 5 created_at,
            // 6 rate_limit_rpm, 7 rate_limit_tpm, 8 rate_limit_concurrency,
            // 9 token_quota, 10 queue_timeout_ms, 11 context_limit,
            // 12 key_hash, 13 lookup_hash, 14 key_display,
            // 15 expires_at, 16 last_used_at, 17 used_count, 18 metadata, 19 plan_id,
            // 20 limit_micros, 21 limit_tokens, 22 budget_period, 23 alert_pct, 24 hard_cutoff
            (
                get_option_i32(11),
                get_i64(20).unwrap_or(0),
                get_i64(21).unwrap_or(0),
                get_text(22).unwrap_or_default(),
                get_i32(23).unwrap_or(0),
                get_i32(24).unwrap_or(0) != 0,
            )
        } else {
            (None, 0, 0, String::new(), 0, false)
        };

    // For legacy read, key_hash/lookup_hash/key_display are at columns 11-13,
    // expires_at/last_used_at/used_count/metadata/plan_id at 14-18.
    let (
        key_hash,
        lookup_hash,
        key_display,
        expires_at,
        last_used_at,
        used_count,
        metadata,
        plan_id,
    ) = if with_additive {
        (
            get_option_text(12),
            get_option_text(13),
            get_option_text(14),
            get_option_text(15),
            get_option_text(16),
            get_option_i32(17),
            get_option_text(18),
            get_option_text(19),
        )
    } else {
        (
            get_option_text(11),
            get_option_text(12),
            get_option_text(13),
            get_option_text(14),
            get_option_text(15),
            get_option_i32(16),
            get_option_text(17),
            get_option_text(18),
        )
    };

    Ok(APIKey {
        id,
        key,
        name,
        machine_id,
        is_active,
        created_at,
        rate_limit_rpm,
        rate_limit_tpm,
        rate_limit_concurrency,
        token_quota,
        queue_timeout_ms,
        context_limit,
        key_hash,
        lookup_hash,
        key_display,
        expires_at,
        last_used_at,
        used_count,
        metadata,
        plan_id,
        limit_micros,
        limit_tokens,
        budget_period,
        alert_pct,
        hard_cutoff,
    })
}
