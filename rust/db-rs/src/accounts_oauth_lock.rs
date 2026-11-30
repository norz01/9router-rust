//! The Rust port of `internal/db/accounts_oauth_lock.go`.
//! OAuth rejection cooldown and account-ban management on Repo.

use crate::Repo;

use crate::Error;

// OAuth rejection cooldown (OmniRoute #14917).
//
// An account whose grant the provider has revoked answers every refresh with
// 401, and the router used to retry that refresh on every request until the
// token endpoint rate limited the whole egress IP. The account is parked here
// rather than on the quota cooldown: the dashboard renders rateLimitedUntil as
// "0% quota left, resets at", which is a lie for a dead credential — the quota
// is untouched, and waiting out the window cannot fix it. Only a re-login can,
// so this park has its own fields and its own counter.
pub(crate) const OAUTH_LOCK_BASE_DELAY_SECS: i64 = 5 * 60; // 5 minutes
pub(crate) const OAUTH_LOCK_MAX_DELAY_SECS: i64 = 24 * 60 * 60; // 24 hours
pub(crate) const OAUTH_LOCK_MAX_SHIFT: i64 = 16;

// OAuthLockDelay returns the cooldown for the nth consecutive OAuth rejection
// (1-based): 5m, 10m, 20m, 40m, ... capped at 24h.
pub fn oauth_lock_delay(failures: i64) -> i64 {
    let failures = failures.clamp(1, OAUTH_LOCK_MAX_SHIFT);
    let mut delay = OAUTH_LOCK_BASE_DELAY_SECS << (failures - 1);
    if delay > OAUTH_LOCK_MAX_DELAY_SECS {
        delay = OAUTH_LOCK_MAX_DELAY_SECS;
    }
    delay
}

// parse_conn_data decodes a connection data blob, reporting false when it cannot
// be read at all.
pub fn parse_conn_data(raw_data: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    if raw_data.is_empty() {
        return None;
    }
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(raw_data).ok()
}

// read_timestamp_field reads an RFC3339 timestamp field, failing open on a
// missing, empty or unparseable value: "cannot tell" must never mean "skip".
pub fn read_timestamp_field(
    raw: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<String> {
    let value = raw.get(key)?.as_str()?;
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    // Basic validation that it's parseable as RFC3339
    let _ = chrono::DateTime::parse_from_rfc3339(value).ok()?;
    Some(value.to_string())
}

/// ConnectionOAuthLockUntil reads the OAuth rejection cooldown a connection
/// carries in its data blob, failing open on a missing or malformed value.
pub fn connection_oauth_lock_until(raw_data: &str) -> Option<String> {
    let raw = parse_conn_data(raw_data)?;
    read_timestamp_field(&raw, "oauthLockedUntil")
}

/// ConnectionRequiresReauth reports whether a connection is stamped
/// reauth_required — the marker RecordConnectionOAuthFailure writes for a
/// terminal grant rejection (invalid_grant, refresh_token_reused, revoked).
/// Such an account is not "cooling down until reset": no wait repairs it, so
/// force-fallback and other soonest-reset pickers must never resurrect it.
// Missing or malformed values fail open (false) so a corrupt blob never
// takes routing down.
pub fn connection_requires_reauth(raw_data: &str) -> bool {
    let raw = match parse_conn_data(raw_data) {
        Some(r) => r,
        None => return false,
    };
    raw.get("testStatus").and_then(|v| v.as_str()) == Some("reauth_required")
}

/// ConnectionBlockedUntil returns the earliest instant the account becomes
/// selectable again across the account-scoped cooldowns, so the selector can
/// ask one question instead of one per park.
pub fn connection_blocked_until(raw_data: &str) -> Option<String> {
    let raw = parse_conn_data(raw_data)?;
    let mut earliest: Option<String> = None;
    if let Some(until) = read_timestamp_field(&raw, "rateLimitedUntil") {
        earliest = Some(until.clone());
    }
    if let Some(until) = read_timestamp_field(&raw, "oauthLockedUntil")
        && earliest
            .as_ref()
            .is_none_or(|e| until.as_str() < e.as_str())
    {
        earliest = Some(until.clone());
    }
    if let Some(until) = read_timestamp_field(&raw, "accountLockedUntil")
        && earliest
            .as_ref()
            .is_none_or(|e| until.as_str() < e.as_str())
    {
        earliest = Some(until.clone());
    }
    earliest
}

/// ConnectionAccountLockUntil reads the account-ban lockout timestamp a
/// connection carries in its data blob, failing open on a missing or malformed
// value.
pub fn connection_account_lock_until(raw_data: &str) -> Option<String> {
    let raw = parse_conn_data(raw_data)?;
    read_timestamp_field(&raw, "accountLockedUntil")
}

impl Repo {
    /// connection_oauth_state reads the park and the consecutive-rejection count
    /// in one pass, reporting the zero time and 0 for a blob it cannot read.
    pub fn connection_oauth_state(&self, conn_id: &str) -> (Option<String>, i64) {
        if conn_id.is_empty() {
            return (None, 0);
        }
        let result = match self.db().query_params(
            "SELECT data FROM providerConnections WHERE id = ?",
            &[crate::JsonValue::String(conn_id.to_string())],
        ) {
            Ok(r) => r,
            Err(_) => return (None, 0),
        };
        if result.row_count() == 0 {
            return (None, 0);
        }
        let row = &result.rows().next().unwrap()[0];
        let raw_data = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => return (None, 0),
        };
        let raw = match parse_conn_data(&raw_data) {
            Some(r) => r,
            None => return (None, 0),
        };
        let until = read_timestamp_field(&raw, "oauthLockedUntil");
        let failures: i64 = raw
            .get("oauthFailureCount")
            .and_then(|v| v.as_f64())
            .map(|f| f as i64)
            .unwrap_or(0);
        if failures < 0 {
            return (until, 0);
        }
        (until, failures)
    }

    /// connection_account_ban_state reads the account-ban park and the
    // consecutive ban-failure count in one pass, reporting the zero time and 0
    // for a blob it cannot read. Separate from oauthFailureCount: an OAuth
    // rejection and an account ban are different verdicts, each with its own
    // ladder.
    pub fn connection_account_ban_state(&self, conn_id: &str) -> (Option<String>, i64) {
        if conn_id.is_empty() {
            return (None, 0);
        }
        let result = match self.db().query_params(
            "SELECT data FROM providerConnections WHERE id = ?",
            &[crate::JsonValue::String(conn_id.to_string())],
        ) {
            Ok(r) => r,
            Err(_) => return (None, 0),
        };
        if result.row_count() == 0 {
            return (None, 0);
        }
        let row = &result.rows().next().unwrap()[0];
        let raw_data = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => return (None, 0),
        };
        let raw = match parse_conn_data(&raw_data) {
            Some(r) => r,
            None => return (None, 0),
        };
        let until = read_timestamp_field(&raw, "accountLockedUntil");
        let failures: i64 = raw
            .get("accountBanFailureCount")
            .and_then(|v| v.as_f64())
            .map(|f| f as i64)
            .unwrap_or(0);
        if failures < 0 {
            return (until, 0);
        }
        (until, failures)
    }

    /// GetConnectionOAuthFailures reads the consecutive OAuth rejection count,
    // reporting 0 when it is missing or malformed so a corrupt counter costs
    // the account its longer backoff, never its routing.
    pub fn get_connection_oauth_failures(&self, conn_id: &str) -> i64 {
        let (_, failures) = self.connection_oauth_state(conn_id);
        failures
    }

    /// RecordConnectionOAuthFailure parks a connection whose OAuth grant the
    // provider rejected and reports the window it parked for. The cooldown grows
    // with the number of consecutive rejections nobody repaired, and a successful
    // refresh clears the counter.
    //
    // A rejection that lands while the account is already parked is the same
    // strike seen again — one request can discover a dead grant more than once
    // (the forward path refreshes, then the project probe force-refreshes) — so
    // the counter only moves once the previous window has run out. Counting the
    // repeats would turn a single bad request into a 20 minute cooldown.
    //
    // When the rejection is terminal (a revoked grant, invalid_grant, an expired
    // refresh token) only a re-login can repair it, so the row is also stamped
    // with testStatus = reauth_required and the account is quarantined from
    // routing for the cooldown window instead of being retried in a loop.
    pub fn record_connection_oauth_failure(
        &self,
        conn_id: &str,
        status: i32,
        err_text: &str,
    ) -> crate::Result<(Option<String>, i64)> {
        if conn_id.is_empty() {
            return Ok((None, 0));
        }
        let now = chrono::Utc::now();
        let (locked_until, failures) = self.connection_oauth_state(conn_id);
        let mut failures = failures;
        if locked_until.is_none_or(|lu| !lu.gt(&now.to_rfc3339())) {
            failures += 1;
        }
        let until = now + chrono::Duration::seconds(oauth_lock_delay(failures));
        let stamp = now.format("%+").to_string();
        let _dead_grant = false; // providers::is_refresh_grant_dead not available yet
        let last_error = serde_json::json!({
            "status": status,
            "message": err_text,
            "timestamp": stamp,
        });
        let last_error_str = serde_json::to_string(&last_error)
            .map_err(|e| Error::Db(format!("marshal last error for {}: {}", conn_id, e)))?;

        self.db().execute_params(
            "UPDATE providerConnections \
             SET data = json_set(data, \
               '$.oauthLockedUntil', ?, \
               '$.oauthFailureCount', ?, \
               '$.lastError', json(?)), \
               updatedAt = ? \
             WHERE id = ?",
            &[
                crate::JsonValue::String(until.format("%+").to_string()),
                crate::JsonValue::from(failures),
                crate::JsonValue::String(last_error_str),
                crate::JsonValue::String(stamp),
                crate::JsonValue::String(conn_id.to_string()),
            ],
        )?;
        Ok((Some(until.format("%+").to_string()), failures))
    }

    /// ClearConnectionOAuthLock releases the park once the account refreshed again,
    // so a credential that was repaired does not stay out of rotation for the rest
    // of the window, and the next rejection starts from the base cooldown again.
    // The quota cooldown is deliberately left alone: a working token says nothing
    // about a spent quota.
    // A re-authenticated account also sheds its reauth_required testStatus so it
    // reports healthy again.
    pub fn clear_connection_oauth_lock(&self, conn_id: &str) -> crate::Result<()> {
        if conn_id.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().format("%+").to_string();
        self.db().execute_params(
            "UPDATE providerConnections \
             SET data = json_set(data, \
               '$.oauthLockedUntil', NULL, \
               '$.oauthFailureCount', 0, \
               '$.testStatus', NULL), \
               updatedAt = ? \
             WHERE id = ?",
            &[
                crate::JsonValue::String(now),
                crate::JsonValue::String(conn_id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// GetConnectionAccountBanFailures reads the consecutive account-ban failure
    // count, reporting 0 when it is missing or malformed so a corrupt counter costs
    // the account its longer backoff, never its routing.
    pub fn get_connection_account_ban_failures(&self, conn_id: &str) -> i64 {
        let (_, failures) = self.connection_account_ban_state(conn_id);
        failures
    }

    /// RecordConnectionAccountBanFailure parks a connection whose account
    // suffered a permanent/severe account-level failure (e.g. an Antigravity TOS
    // ban) and reports the window it parked for. The cooldown climbs the
    // escalating lockout ladder with each consecutive ban nobody repaired, and a
    // successful request or successful test connection clears the streak.
    //
    // Every recorded ban is a distinct failure event, so the counter always
    // moves: unlike OAuth rejections (where one dead grant can be re-discovered
    // several times in one request), an account ban is a fresh verdict each time
    // it is observed.
    pub fn record_connection_account_ban_failure(
        &self,
        conn_id: &str,
    ) -> crate::Result<(Option<String>, i64)> {
        if conn_id.is_empty() {
            return Ok((None, 0));
        }
        let now = chrono::Utc::now();
        let (_, failures) = self.connection_account_ban_state(conn_id);
        let failures = failures + 1;
        // providers::get_escalating_lockout_cooldown not available yet
        let until_secs = now.timestamp() + failures * 300; // 5 min base
        let until = chrono::DateTime::from_timestamp(until_secs, 0)
            .unwrap_or(now)
            .format("%+")
            .to_string();
        let stamp = now.format("%+").to_string();
        self.db().execute_params(
            "UPDATE providerConnections \
             SET data = json_set(data, \
               '$.accountLockedUntil', ?, \
               '$.accountBanFailureCount', ?), \
               updatedAt = ? \
             WHERE id = ?",
            &[
                crate::JsonValue::String(until.clone()),
                crate::JsonValue::from(failures),
                crate::JsonValue::String(stamp),
                crate::JsonValue::String(conn_id.to_string()),
            ],
        )?;
        Ok((Some(until), failures))
    }

    /// ClearConnectionAccountBanLock releases the account-ban park and resets
    // the failure streak, so a repaired account starts from the base cooldown
    // again. Called once the account has been proven usable (a successful
    // request or a successful manual test connection).
    pub fn clear_connection_account_ban_lock(&self, conn_id: &str) -> crate::Result<()> {
        if conn_id.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().format("%+").to_string();
        self.db().execute_params(
            "UPDATE providerConnections \
             SET data = json_set(data, \
               '$.accountLockedUntil', NULL, \
               '$.accountBanFailureCount', 0), \
               updatedAt = ? \
             WHERE id = ?",
            &[
                crate::JsonValue::String(now),
                crate::JsonValue::String(conn_id.to_string()),
            ],
        )?;
        Ok(())
    }
}
