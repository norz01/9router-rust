//! The Rust port of `internal/db/thought_signatures.go`.
//! Persistent thought signature store on Repo.

use crate::{Repo, now_utc};

/// ThoughtSignatureRow is one persisted signature.
#[derive(Debug, Clone)]
pub struct ThoughtSignatureRow {
    pub key: String,
    pub signature: String,
    pub family: String,
    pub expires_at: String, // RFC3339 string
}

/// Ensure thought signature tables exist.
pub fn ensure_thought_signature_tables(db: &crate::Database) -> crate::Result<()> {
    db.execute(
        "CREATE TABLE IF NOT EXISTS thought_signatures (
            key          TEXT PRIMARY KEY,
            signature    TEXT NOT NULL,
            family       TEXT NOT NULL DEFAULT '',
            expires_at   TEXT NOT NULL,
            updated_at   TEXT NOT NULL
        )",
    )?;
    db.execute("CREATE INDEX IF NOT EXISTS idx_ts_expires ON thought_signatures(expires_at)")?;
    Ok(())
}

impl Repo {
    /// SaveThoughtSignature upserts one signature; the newest write wins.
    pub fn save_thought_signature(
        &self,
        key: &str,
        signature: &str,
        family: &str,
        expires_at: &str,
    ) -> crate::Result<()> {
        if key.is_empty() || signature.is_empty() {
            return Err(crate::Error::Db(
                "save thought signature: key and signature are required".to_string(),
            ));
        }
        let now = now_utc();
        self.db().execute_params(
            "INSERT INTO thought_signatures(key, signature, family, expires_at, updated_at) VALUES(?, ?, ?, ?, ?) \
             ON CONFLICT(key) DO UPDATE SET signature = excluded.signature, family = excluded.family, \
             expires_at = excluded.expires_at, updated_at = excluded.updated_at",
            &[
                crate::JsonValue::String(key.to_string()),
                crate::JsonValue::String(signature.to_string()),
                crate::JsonValue::String(family.to_string()),
                crate::JsonValue::String(expires_at.to_string()),
                crate::JsonValue::String(now.clone()),
            ],
        )?;
        let _ = now;
        Ok(())
    }

    /// GetThoughtSignature returns one unexpired row, or None when absent or expired.
    pub fn get_thought_signature(&self, key: &str) -> crate::Result<Option<ThoughtSignatureRow>> {
        let now = now_utc();
        let result = self.db().query_params(
            "SELECT key, signature, family, expires_at FROM thought_signatures \
             WHERE key = ? AND expires_at > ? LIMIT 1",
            &[
                crate::JsonValue::String(key.to_string()),
                crate::JsonValue::String(now.clone()),
            ],
        )?;
        let _ = now;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        let expires = match &row[3] {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        Ok(Some(ThoughtSignatureRow {
            key: match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            signature: match &row[1] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            family: match &row[2] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            expires_at: expires,
        }))
    }

    /// LoadThoughtSignatures returns up to limit unexpired rows, newest write first.
    pub fn load_thought_signatures(&self, limit: i32) -> crate::Result<Vec<ThoughtSignatureRow>> {
        let limit = if limit <= 0 { 2000 } else { limit };
        let now = now_utc();
        let result = self.db().query_params(
            "SELECT key, signature, family, expires_at FROM thought_signatures \
             WHERE expires_at > ? ORDER BY updated_at DESC, rowid DESC LIMIT ?",
            &[
                crate::JsonValue::String(now.clone()),
                crate::JsonValue::from(limit),
            ],
        )?;
        let _ = now;
        let mut out = Vec::new();
        for row in result.rows() {
            let expires = match &row[3] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            out.push(ThoughtSignatureRow {
                key: match &row[0] {
                    crate::GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                signature: match &row[1] {
                    crate::GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                family: match &row[2] {
                    crate::GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                expires_at: expires,
            });
        }
        Ok(out)
    }

    /// TrimThoughtSignatures deletes the oldest rows beyond keep, and reports how many went.
    pub fn trim_thought_signatures(&self, keep: i32) -> crate::Result<i64> {
        let keep = if keep < 0 { 0 } else { keep };
        let result = self.db().execute_params(
            "DELETE FROM thought_signatures WHERE key IN (\n             SELECT key FROM thought_signatures\n             ORDER BY updated_at DESC, rowid DESC\n             LIMIT -1 OFFSET ?\n        )",
            &[crate::JsonValue::from(keep)],
        )?;
        let _ = result;
        Ok(self.db().changes())
    }

    /// PruneThoughtSignatures deletes expired rows and reports how many went.
    pub fn prune_thought_signatures(&self, now: &str) -> crate::Result<i64> {
        let result = self.db().execute_params(
            "DELETE FROM thought_signatures WHERE expires_at <= ?",
            &[crate::JsonValue::String(now.to_string())],
        )?;
        let _ = result;
        Ok(self.db().changes())
    }
}
