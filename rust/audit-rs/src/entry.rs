//! Entry: one stored audit row.
//! Port of `internal/audit/entry.go`.

use std::time::SystemTime;

/// Entry is one stored audit row: the record the hash chain signs and the
/// columns audit_log persists. It is defined here rather than in the database
/// layer so the chain algorithm, the recorder and the store all sign and read
/// the same shape without the audit package depending on db (db depends on
/// audit, never the reverse).
///
/// CreatedAt carries microsecond precision because entry_hash hashes
/// UnixMicro: the stored value and the hash must agree to the microsecond or
/// a later Verify would report every row as modified.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String, // log.record.uid
    pub tenant_id: String,
    pub actor: String,      // user.id: dashboard session, api key id, or "system"
    pub actor_type: String, // dashboard | api_key | system
    pub action: String,     // event.name suffix, e.g. keys.create, auth.login
    pub target: String,     // id of the resource acted on
    pub resource_type: String, // keys, accounts, chains, ...
    pub outcome: String,    // success | failure | denied
    pub severity: String,   // INFO | WARN | ERROR
    pub client_ip: String,
    pub user_agent: String,
    pub http_method: String,
    pub http_route: String,
    pub status_code: i32,
    pub request_id: String,
    pub trace_id: String, // W3C trace id (hex) from the caller's traceparent
    pub span_id: String,
    pub detail: String,   // JSON object of extra attributes (never secrets)
    pub chain_id: String, // writer instance whose hash chain holds the row
    pub chain_seq: i64,
    pub prev_hash: String,
    pub hash: String,
    pub created_at: SystemTime,
}

pub fn new_entry_id() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).ok();
    format!("au_{}", hex::encode(b))
}

pub fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    s[..n].to_string()
}
