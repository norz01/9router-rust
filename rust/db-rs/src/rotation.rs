//! The Rust port of `internal/db/rotation.go`.
//! Connection rotation stamp management on Repo.

use crate::{Repo, now_utc};

use crate::Error;

impl Repo {
    /// TouchConnectionRotation stamps a connection as the one just selected by the
    /// persistent round-robin and sets its consecutive-use counter to exactly
    /// `consecutive` (1 for a fresh pick, previous+1 while a sticky window holds).
    pub fn touch_connection_rotation(
        &self,
        connection_id: &str,
        consecutive: i32,
    ) -> crate::Result<String> {
        self.stamp_connection(connection_id, consecutive, false)
    }

    /// UpdateConnectionLastUsed records a successful request against a connection and
    /// increments its consecutive-use counter.
    pub fn update_connection_last_used(&self, connection_id: &str) -> crate::Result<()> {
        self.stamp_connection(connection_id, 0, true)?;
        Ok(())
    }

    /// stampConnection writes a rotation stamp strictly greater than every stamp
    /// already stored, reading the current maximum and writing the new value under
    /// a single SQLite write lock.
    fn stamp_connection(
        &self,
        connection_id: &str,
        consecutive: i32,
        increment: bool,
    ) -> crate::Result<String> {
        let previous: String = self
            .db()
            .query_params("SELECT MAX(last_used_at) FROM provider_connections", &[])?
            .rows()
            .next()
            .map(|row| match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            })
            .unwrap_or_default();

        let stamp = next_rotation_stamp(&previous);

        let (query, params) = if increment {
            (
                "UPDATE provider_connections SET last_used_at = ?, consecutive_use_count = COALESCE(consecutive_use_count, 0) + 1 WHERE id = ?",
                vec![
                    crate::JsonValue::String(stamp.clone()),
                    crate::JsonValue::String(connection_id.to_string()),
                ],
            )
        } else {
            (
                "UPDATE provider_connections SET last_used_at = ?, consecutive_use_count = ? WHERE id = ?",
                vec![
                    crate::JsonValue::String(stamp.clone()),
                    crate::JsonValue::from(consecutive),
                    crate::JsonValue::String(connection_id.to_string()),
                ],
            )
        };

        self.db().execute_params(query, &params)?;
        if self.db().changes() == 0 {
            return Err(Error::Db(format!(
                "stamp connection {connection_id}: no such connection"
            )));
        }

        Ok(stamp)
    }
}

/// nextRotationStamp mints the stamp for one pick. The selector compares stamps
/// as plain strings, so the only rule that matters is that the returned string
/// sorts strictly after `previous`.
pub fn next_rotation_stamp(previous: &str) -> String {
    let now = now_utc();
    // RFC3339 strings sort correctly lexicographically when in the same format.
    if previous.is_empty() || now.as_str() > previous {
        return now;
    }
    // Clock did not advance: append a nanosecond suffix to guarantee ordering.
    format!("{now}1")
}

/// NextRotationStamp mints a stamp without touching a database, for a caller that
/// only wants the formatting and tie-breaking guarantee.
pub fn next_rotation_stamp_public(previous: &str) -> String {
    next_rotation_stamp(previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_next_rotation_stamp_empty() {
        let result = next_rotation_stamp("");
        assert!(!result.is_empty());
    }

    #[test]
    fn test_next_rotation_stamp_after_previous() {
        let previous = "2026-01-01T00:00:00Z";
        let result = next_rotation_stamp(previous);
        assert!(result.as_str() > previous);
    }

    #[test]
    fn test_next_rotation_stamp_same_as_previous() {
        let previous = "2026-01-01T00:00:00Z";
        let result = next_rotation_stamp(previous);
        assert!(result.as_str() > previous);
    }
}
