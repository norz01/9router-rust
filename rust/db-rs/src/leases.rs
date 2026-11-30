//! The Rust port of `internal/db/leases.go`.
//! Distributed lease coordination on Repo.

use crate::{Repo, now_utc};
use sha2::Digest;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Upstream lease scopes.
pub const LEASE_SCOPE_FREEBUFF_SESSION: &str = "freebuff-session";
pub const LEASE_SCOPE_FREE_PI_SESSION: &str = "free-pi-session";

/// Lease is one coordination record.
#[derive(Debug, Clone)]
pub struct Lease {
    pub scope: String,
    pub key: String,
    pub value: String,
    pub expires_at: String, // RFC3339 string
}

/// EnsureUpstreamLeases creates the upstream_leases table if absent.
pub fn ensure_upstream_leases(db: &crate::Database) -> crate::Result<()> {
    db.execute(
        "CREATE TABLE IF NOT EXISTS upstream_leases (
            scope      TEXT NOT NULL,
            key        TEXT NOT NULL,
            value      TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (scope, key)
        )",
    )?;
    Ok(())
}

impl Repo {
    /// ReadLease returns the lease when present and unexpired, else None.
    pub fn read_lease(&self, scope: &str, key: &str) -> crate::Result<Option<Lease>> {
        let result = self.db().query_params(
            "SELECT value, expires_at, updated_at FROM upstream_leases WHERE scope = ? AND key = ? LIMIT 1",
            &[
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(key.to_string()),
            ],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap()[0];
        let _ = row;
        // We need all three columns; let's restructure
        let mut rows = result.rows();
        let row = rows.next().unwrap();
        let value = match &row[0] {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        let expires_at = match &row[1] {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        let _updated_at = match &row[2] {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        // Check expiry
        let now_str = now_utc();
        // Simple string comparison works for RFC3339 UTC
        if expires_at <= now_str {
            return Ok(None);
        }
        Ok(Some(Lease {
            scope: scope.to_string(),
            key: key.to_string(),
            value,
            expires_at,
        }))
    }

    /// AcquireLease claims (scope, key) for ttl when absent or expired.
    pub fn acquire_lease(
        &self,
        scope: &str,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> crate::Result<bool> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let now_secs = now.as_secs();
        let exp_secs = now_secs + ttl.as_secs();
        let now_str = crate::repos::secs_to_rfc3339(now_secs, 0);
        let exp_str = crate::repos::secs_to_rfc3339(exp_secs, 0);

        // Take over an expired row first.
        let res = self.db().execute_params(
            "UPDATE upstream_leases SET value = ?, expires_at = ?, updated_at = ? WHERE scope = ? AND key = ? AND expires_at <= ?",
            &[
                crate::JsonValue::String(value.to_string()),
                crate::JsonValue::String(exp_str.clone()),
                crate::JsonValue::String(now_str.clone()),
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(key.to_string()),
                crate::JsonValue::String(now_str.clone()),
            ],
        )?;
        let _ = res;
        if self.db().changes() > 0 {
            return Ok(true);
        }

        // No row at all: insert, but only when no live holder appeared meanwhile.
        let res = self.db().execute_params(
            "INSERT INTO upstream_leases (scope, key, value, expires_at, updated_at) SELECT ?, ?, ?, ?, ? WHERE NOT EXISTS (SELECT 1 FROM upstream_leases WHERE scope = ? AND key = ?)",
            &[
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(key.to_string()),
                crate::JsonValue::String(value.to_string()),
                crate::JsonValue::String(exp_str),
                crate::JsonValue::String(now_str),
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(key.to_string()),
            ],
        )?;
        let _ = res;
        let n = self.db().changes();
        Ok(n > 0)
    }

    /// RefreshLease extends a held lease when value still matches.
    pub fn refresh_lease(
        &self,
        scope: &str,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> crate::Result<bool> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let now_secs = now.as_secs();
        let exp_secs = now_secs + ttl.as_secs();
        let now_str = crate::repos::secs_to_rfc3339(now_secs, 0);
        let exp_str = crate::repos::secs_to_rfc3339(exp_secs, 0);

        let res = self.db().execute_params(
            "UPDATE upstream_leases SET expires_at = ?, updated_at = ? WHERE scope = ? AND key = ? AND value = ? AND expires_at > ?",
            &[
                crate::JsonValue::String(exp_str),
                crate::JsonValue::String(now_str.clone()),
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(key.to_string()),
                crate::JsonValue::String(value.to_string()),
                crate::JsonValue::String(now_str),
            ],
        )?;
        let _ = res;
        Ok(self.db().changes() > 0)
    }

    /// ReleaseLease drops the lease only when value matches.
    pub fn release_lease(&self, scope: &str, key: &str, value: &str) -> crate::Result<()> {
        self.db().execute_params(
            "DELETE FROM upstream_leases WHERE scope = ? AND key = ? AND value = ?",
            &[
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(key.to_string()),
                crate::JsonValue::String(value.to_string()),
            ],
        )?;
        Ok(())
    }
}

/// LeaseKey hashes secret-derived identity into a non-sensitive lookup key.
/// The raw token never touches the table: key is hex(sha256("a::b::c")).
pub fn lease_key(parts: &[&str]) -> String {
    let joined = parts.join("::");
    let mut hasher = sha2::Sha256::new();
    hasher.update(joined.as_bytes());
    let result = hasher.finalize();
    format!("{result:x}")
}
