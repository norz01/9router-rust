//! Rows: SQLite database reading for browser cookies.
//! Port of `internal/browsercookies/rows.go`.
//!
//! Real SQLite reading via `rusqlite` with the `bundled` feature (statically
//! linked libsqlite3, zero dynamic C deps at runtime). See ADR-006-amend.

use rusqlite::{Connection, OpenFlags};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::types::Cookie;

/// ErrNoDatabase means no cookie database was found for what was asked for.
pub const ErrNoDatabase: &str = "no cookie database was found";

/// chromiumRow is one row of a browser's cookie database.
#[derive(Debug, Clone)]
pub struct ChromiumRow {
    pub host: String,
    pub name: String,
    pub encrypted: Vec<u8>,
    pub plain: String,
    pub expires_utc: i64,
    pub expires_unix: i64,
}

const chromium_epoch_offset_sec: i64 = 11644473600;

/// readChromiumRows reads cookies from a Chromium cookie database at `dbPath`,
/// returning rows whose `host_key` matches `domainPattern` (a LIKE pattern).
///
/// Two query shapes are tried: the modern six-column schema (with expiry
/// columns) first, then the legacy four-column schema. If the six-column query
/// fails to prepare/execute, the four-column schema is used. Individual row
/// scan errors are fatal (not silently skipped).
pub fn read_chromium_rows(
    db_path: &str,
    domain_pattern: &str,
) -> Result<Vec<ChromiumRow>, Box<dyn std::error::Error + Send + Sync>> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    // Try the six-column schema first.
    if let Ok(rows) = read_chromium_rows_six_col(&conn, domain_pattern, now) {
        return Ok(rows);
    }

    // Fall back to the four-column schema.
    read_chromium_rows_legacy(&conn, domain_pattern, now)
}

/// Six-column schema with expiry columns.
fn read_chromium_rows_six_col(
    conn: &Connection,
    domain_pattern: &str,
    now: i64,
) -> Result<Vec<ChromiumRow>, Box<dyn std::error::Error + Send + Sync>> {
    let like_pattern = format!("%{}%", domain_pattern);
    let mut stmt = conn.prepare_cached(
        "SELECT host_key, name, encrypted_value, value, COALESCE(has_expires, 0), COALESCE(expires_utc, 0) \
         FROM cookies WHERE host_key LIKE ?",
    )?;
    let rows: Result<Vec<_>, _> = stmt
        .query_map([&like_pattern], |row| {
            let has_expires: i64 = row.get(4)?;
            let expires_utc: i64 = row.get(5)?;
            let mut expires_unix = 0i64;
            if has_expires != 0 && expires_utc > 0 {
                let unix_sec = expires_utc / 1_000_000 - chromium_epoch_offset_sec;
                if unix_sec > now {
                    expires_unix = unix_sec;
                }
            }
            Ok(ChromiumRow {
                host: row.get(0)?,
                name: row.get(1)?,
                encrypted: row.get(2)?,
                plain: row.get(3)?,
                expires_utc,
                expires_unix,
            })
        })?
        .collect();

    let rows = rows?;
    Ok(rows)
}

/// Fallback for older cookie tables that lack expiry columns.
fn read_chromium_rows_legacy(
    conn: &Connection,
    domain_pattern: &str,
    _now: i64,
) -> Result<Vec<ChromiumRow>, Box<dyn std::error::Error + Send + Sync>> {
    let like_pattern = format!("%{}%", domain_pattern);
    let mut stmt = conn.prepare_cached(
        "SELECT host_key, name, encrypted_value, value FROM cookies WHERE host_key LIKE ?",
    )?;
    let rows: Result<Vec<_>, _> = stmt
        .query_map([&like_pattern], |row| {
            Ok(ChromiumRow {
                host: row.get(0)?,
                name: row.get(1)?,
                encrypted: row.get(2)?,
                plain: row.get(3)?,
                expires_utc: 0,
                expires_unix: 0,
            })
        })?
        .collect();

    Ok(rows?)
}

/// Build a `Cookie` slice from `ChromiumRow`s, skipping expired rows.
pub fn rows_to_cookies(rows: &[ChromiumRow], now: i64) -> Vec<Cookie> {
    let mut out: Vec<Cookie> = Vec::with_capacity(rows.len());
    for row in rows.iter() {
        if row.expires_unix > 0 && row.expires_unix <= now {
            continue;
        }
        out.push(Cookie {
            host: row.host.clone(),
            name: row.name.clone(),
            value: row.plain.clone(),
            expires_at: row.expires_unix,
        });
    }
    out
}
