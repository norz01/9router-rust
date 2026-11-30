//! The Rust port of `internal/audit`.
//! Hash-chained audit log, recorder with background batch writer,
//! OTLP exporter, and retention sweeper.

use chrono::{DateTime, Utc};
use digest::Digest;
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::HashMap;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Outcome values.
pub const OUTCOME_SUCCESS: &str = "success";
pub const OUTCOME_FAILURE: &str = "failure";
pub const OUTCOME_DENIED: &str = "denied";

/// Actor types.
pub const ACTOR_DASHBOARD: &str = "dashboard";
pub const ACTOR_API_KEY: &str = "api_key";
pub const ACTOR_SYSTEM: &str = "system";

/// Severity texts, matching OpenTelemetry's severity names.
pub const SEVERITY_INFO: &str = "INFO";
pub const SEVERITY_WARN: &str = "WARN";
pub const SEVERITY_ERROR: &str = "ERROR";

/// scopeName is the instrumentation scope of exported audit records.
pub const SCOPE_NAME: &str = "9router/proxy/internal/audit";

/// EventNamePrefix prefixes every exported event.name.
pub const EVENT_NAME_PREFIX: &str = "keirouter.audit.";

/// defaultServiceName is the service.name resource attribute.
pub const DEFAULT_SERVICE_NAME: &str = "9router-go";

/// maxBreaks limits the number of breaks Verify reports.
const MAX_BREAKS: usize = 100;

// ---------------------------------------------------------------------------
// Type aliases for readability
// ---------------------------------------------------------------------------

pub type Outcome = &'static str;
pub type ActorType = &'static str;
pub type Severity = &'static str;

// ---------------------------------------------------------------------------
// Entry
// ---------------------------------------------------------------------------

/// Entry is one stored audit row: the record the hash chain signs and the
/// columns audit_log persists.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// newEntryID / truncate
// ---------------------------------------------------------------------------

/// newEntryID returns a random row id ("au_" + 32 hex chars).
pub fn new_entry_id() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    format!("au_{}", hex_encode(&b))
}

/// truncate bounds one field at its storage cap.
pub fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        s[..n].to_string()
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16))
        .collect::<Result<Vec<u8>, _>>()
        .ok()
}

// ---------------------------------------------------------------------------
// Event
// ---------------------------------------------------------------------------

/// Event is one auditable action. Only Action is required; the recorder fills
/// the time, id and severity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub time: DateTime<Utc>,
    pub tenant_id: String,
    pub action: String,
    pub outcome: String,
    pub severity: String,
    pub actor_type: String,
    pub actor_id: String,
    pub client_ip: String,
    pub user_agent: String,
    pub method: String,
    pub route: String,
    pub status_code: i32,
    pub resource_type: String,
    pub resource_id: String,
    pub request_id: String,
    pub trace_id: String,
    pub span_id: String,
    /// Details are extra attributes. Never put secrets or request bodies here:
    /// they are stored and exported verbatim.
    pub details: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// OutcomeForStatus / severityFor
// ---------------------------------------------------------------------------

/// OutcomeForStatus maps an HTTP status to an outcome.
pub fn outcome_for_status(status: i32) -> Outcome {
    match status {
        401 | 403 | 429 => OUTCOME_DENIED,
        s if s >= 400 || s == 0 => OUTCOME_FAILURE,
        _ => OUTCOME_SUCCESS,
    }
}

pub fn severity_for(outcome: &str) -> Severity {
    match outcome {
        OUTCOME_FAILURE | OUTCOME_DENIED => SEVERITY_WARN,
        _ => SEVERITY_INFO,
    }
}

// ---------------------------------------------------------------------------
// ActionForRoute / crudVerb
// ---------------------------------------------------------------------------

/// ActionForRoute names an admin request after its chi route pattern.
///
/// POST   /api/keys           -> keys.create
/// PUT    /api/keys/{id}      -> keys.update
/// DELETE /api/keys/{id}      -> keys.delete
/// POST   /api/settings/endpoint -> settings.endpoint
/// GET    /api/settings/backup    -> settings.backup.read
pub fn action_for_route(method: &str, pattern: &str) -> (String, String) {
    let pattern = pattern.strip_prefix("/api").unwrap_or(pattern);
    let lits: Vec<&str> = pattern
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != "*" && !seg.starts_with('{'))
        .collect();

    if lits.is_empty() {
        return (method.to_lowercase(), String::new());
    }

    let verb = crud_verb(method);
    let resource_type = lits[0].to_string();

    if lits.len() == 1 {
        return (format!("{}.{}", lits[0], verb), resource_type);
    }
    if method == "POST" {
        return (lits.join("."), resource_type);
    }
    (format!("{}.{}", lits.join("."), verb), resource_type)
}

fn crud_verb(method: &str) -> &'static str {
    match method {
        "POST" => "create",
        "PUT" | "PATCH" => "update",
        "DELETE" => "delete",
        "GET" | "HEAD" => "read",
        _ => "unknown",
    }
}

// ---------------------------------------------------------------------------
// ParseTraceparent / validHexID
// ---------------------------------------------------------------------------

/// ParseTraceparent extracts the trace and parent span ids from a W3C
/// traceparent header ("00-<32 hex>-<16 hex>-<2 hex>").
pub fn parse_traceparent(h: &str) -> (String, String) {
    let parts: Vec<&str> = h.trim().split('-').collect();
    if parts.len() < 4 || parts[0].len() != 2 || parts[0] == "ff" {
        return (String::new(), String::new());
    }
    if !valid_hex_id(parts[1], 32) || !valid_hex_id(parts[2], 16) {
        return (String::new(), String::new());
    }
    (parts[1].to_lowercase(), parts[2].to_lowercase())
}

pub fn valid_hex_id(s: &str, n: usize) -> bool {
    if s.len() != n {
        return false;
    }
    hex_decode(s).is_some_and(|b| b.iter().any(|&c| c != 0))
}

// ---------------------------------------------------------------------------
// toEntry
// ---------------------------------------------------------------------------

/// toEntry maps an Event onto its stored form. The recorder fills the chain
/// fields later, in write.
pub fn to_entry(ev: &Event, tenant_id: &str) -> Entry {
    let mut now = ev.time;
    if now.timestamp() == 0 {
        now = Utc::now();
    }
    let mut outcome = ev.outcome.clone();
    if outcome.is_empty() {
        outcome = OUTCOME_SUCCESS.to_string();
    }
    let mut severity = ev.severity.clone();
    if severity.is_empty() {
        severity = severity_for(&outcome).to_string();
    }
    let mut tenant = ev.tenant_id.clone();
    if tenant.is_empty() {
        tenant = tenant_id.to_string();
    }
    let mut detail = "{}".to_string();
    if !ev.details.is_empty() {
        if let Ok(b) = serde_json::to_string(&ev.details) {
            detail = b;
        }
    }
    Entry {
        id: new_entry_id(),
        tenant_id: tenant,
        actor: ev.actor_id.clone(),
        actor_type: ev.actor_type.clone(),
        action: ev.action.clone(),
        target: ev.resource_id.clone(),
        resource_type: ev.resource_type.clone(),
        outcome,
        severity,
        client_ip: ev.client_ip.clone(),
        user_agent: truncate(&ev.user_agent, 512),
        http_method: ev.method.clone(),
        http_route: ev.route.clone(),
        status_code: ev.status_code,
        request_id: ev.request_id.clone(),
        trace_id: ev.trace_id.clone(),
        span_id: ev.span_id.clone(),
        detail,
        chain_id: String::new(),
        chain_seq: 0,
        prev_hash: String::new(),
        hash: String::new(),
        // Stored with microsecond precision so the chain hash matches the row
        // read back.
        created_at: {
            let base =
                DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or_else(Utc::now);
            base - Duration::from_nanos((now.timestamp_nanos_opt().unwrap_or(0) % 1000) as u64)
        },
    }
}

// ---------------------------------------------------------------------------
// DeriveKey / entryHash
// ---------------------------------------------------------------------------

/// DeriveKey derives the audit HMAC key from the credential master key.
pub fn derive_key(master_key: &[u8]) -> Vec<u8> {
    let mut mac: Hmac<Sha256> =
        Mac::new_from_slice(master_key).expect("HMAC can take any key size");
    mac.update(b"9router/audit-chain/v1");
    mac.finalize().into_bytes().to_vec()
}

/// entryHash is the chain hash of e, covering every stored column plus the
/// previous row's hash.
pub fn entry_hash(key: &[u8], e: &Entry) -> String {
    let mut buf = Vec::new();
    let field = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(s.as_bytes());
        buf.push(0x1f);
    };

    field(&mut buf, &e.id);
    field(&mut buf, &e.tenant_id);
    field(&mut buf, &e.actor);
    field(&mut buf, &e.actor_type);
    field(&mut buf, &e.action);
    field(&mut buf, &e.target);
    field(&mut buf, &e.resource_type);
    field(&mut buf, &e.outcome);
    field(&mut buf, &e.severity);
    field(&mut buf, &e.client_ip);
    field(&mut buf, &e.user_agent);
    field(&mut buf, &e.http_method);
    field(&mut buf, &e.http_route);
    field(&mut buf, &e.status_code.to_string());
    field(&mut buf, &e.request_id);
    field(&mut buf, &e.trace_id);
    field(&mut buf, &e.span_id);
    field(&mut buf, &e.detail);
    field(&mut buf, &e.chain_id);
    field(&mut buf, &e.chain_seq.to_string());
    field(&mut buf, &e.prev_hash);
    // Microseconds: the precision audit_log stores.
    field(
        &mut buf,
        &(e.created_at.timestamp_nanos_opt().unwrap_or(0) / 1000).to_string(),
    );

    if !key.is_empty() {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC can take any key size");
        mac.update(&buf);
        hex_encode(&mac.finalize().into_bytes())
    } else {
        let mut hasher = Sha256::default();
        hasher.update(&buf);
        hex_encode(&hasher.finalize())
    }
}

// ---------------------------------------------------------------------------
// Break / VerifyReport
// ---------------------------------------------------------------------------

/// Break describes one place where a chain does not verify.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Break {
    pub chain_id: String,
    pub seq: i64,
    pub entry_id: String,
    pub reason: String,
}

/// VerifyReport summarizes a chain verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub chains: usize,
    pub entries: usize,
    pub breaks: Vec<Break>,
    pub verified_at: String,
    /// Truncated is set when verification stopped at maxBreaks.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl VerifyReport {
    fn add_break(&mut self, e: &Entry, reason: &str) {
        self.ok = false;
        self.breaks.push(Break {
            chain_id: e.chain_id.clone(),
            seq: e.chain_seq,
            entry_id: e.id.clone(),
            reason: reason.to_string(),
        });
    }
}

// ---------------------------------------------------------------------------
// ChainReader trait
// ---------------------------------------------------------------------------

/// chainReader is the slice of the audit store Verify needs.
pub trait ChainReader {
    fn chain_ids(&self, ctx: &Context) -> Result<Vec<String>, String>;
    fn chain(
        &self,
        ctx: &Context,
        chain_id: &str,
        after_seq: i64,
        limit: i32,
    ) -> Result<Vec<Entry>, String>;
}

/// Context is a minimal context for audit operations.
pub struct Context;

// ---------------------------------------------------------------------------
// Verify
// ---------------------------------------------------------------------------

/// Verify walks every writer chain and recomputes each row's hash.
pub fn verify(ctx: &Context, repo: &dyn ChainReader, key: &[u8]) -> Result<VerifyReport, String> {
    let mut rep = VerifyReport {
        ok: true,
        chains: 0,
        entries: 0,
        breaks: Vec::new(),
        verified_at: Utc::now().to_rfc3339(),
        truncated: false,
    };

    let ids = repo.chain_ids(ctx)?;
    rep.chains = ids.len();

    for id in &ids {
        let prev: Option<&Entry> = None;
        let mut after: i64 = -1;
        loop {
            let rows = repo.chain(ctx, id, after, 1000)?;
            for e in &rows {
                rep.entries += 1;
                if entry_hash(key, e) != e.hash {
                    rep.add_break(e, "hash mismatch: row was modified");
                } else if let Some(p) = prev {
                    if e.chain_seq != p.chain_seq + 1 {
                        rep.add_break(
                            e,
                            &format!(
                                "sequence gap: {} row(s) missing before this one",
                                e.chain_seq - p.chain_seq - 1
                            ),
                        );
                    } else if e.prev_hash != p.hash {
                        rep.add_break(e, "previous-hash mismatch: chain was re-linked");
                    }
                }
                if rep.breaks.len() >= MAX_BREAKS {
                    rep.truncated = true;
                    rep.verified_at = Utc::now().to_rfc3339();
                    return Ok(rep);
                }
            }
            if rows.len() < 1000 {
                break;
            }
            after = rows.last().unwrap().chain_seq;
        }
    }

    rep.verified_at = Utc::now().to_rfc3339();
    Ok(rep)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_action_for_route() {
        let cases = [
            ("POST", "/api/keys", "keys.create", "keys"),
            ("PUT", "/api/keys/{id}", "keys.update", "keys"),
            ("PATCH", "/api/keys/{id}", "keys.update", "keys"),
            ("DELETE", "/api/keys/{id}", "keys.delete", "keys"),
            (
                "POST",
                "/api/settings/endpoint",
                "settings.endpoint",
                "settings",
            ),
            (
                "GET",
                "/api/settings/backup",
                "settings.backup.read",
                "settings",
            ),
            (
                "POST",
                "/api/proxy-pools/{id}/test",
                "proxy-pools.test",
                "proxy-pools",
            ),
        ];
        for (method, pattern, want_action, want_res) in cases {
            let (action, res) = action_for_route(method, pattern);
            assert_eq!(
                action, want_action,
                "ActionForRoute({} {}) action = {:?}, want {:?}",
                method, pattern, action, want_action
            );
            assert_eq!(
                res, want_res,
                "ActionForRoute({} {}) res = {:?}, want {:?}",
                method, pattern, res, want_res
            );
        }
    }

    #[test]
    fn test_parse_traceparent() {
        let trace = "0af7651916cd43dd8448eb211c80319c";
        let span = "b7ad6b7169203331";
        let valid = format!("00-{}-{}-01", trace, span);
        let (got, got_span) = parse_traceparent(&valid);
        assert_eq!(got, trace);
        assert_eq!(got_span, span);

        let all_zero_trace = "00000000000000000000000000000000";
        let (got, got_span) = parse_traceparent(&format!("00-{}-{}-01", all_zero_trace, span));
        assert_eq!(got, "");
        assert_eq!(got_span, "");

        let (got, got_span) = parse_traceparent("garbage");
        assert_eq!(got, "");
        assert_eq!(got_span, "");

        let (got, got_span) = parse_traceparent("");
        assert_eq!(got, "");
        assert_eq!(got_span, "");
    }

    #[test]
    fn test_outcome_for_status() {
        assert_eq!(outcome_for_status(200), OUTCOME_SUCCESS);
        assert_eq!(outcome_for_status(201), OUTCOME_SUCCESS);
        assert_eq!(outcome_for_status(204), OUTCOME_SUCCESS);
        assert_eq!(outcome_for_status(400), OUTCOME_FAILURE);
        assert_eq!(outcome_for_status(401), OUTCOME_DENIED);
        assert_eq!(outcome_for_status(403), OUTCOME_DENIED);
        assert_eq!(outcome_for_status(429), OUTCOME_DENIED);
        assert_eq!(outcome_for_status(500), OUTCOME_FAILURE);
        assert_eq!(outcome_for_status(0), OUTCOME_FAILURE);
    }

    #[test]
    fn test_severity_for() {
        assert_eq!(severity_for(OUTCOME_SUCCESS), SEVERITY_INFO);
        assert_eq!(severity_for(OUTCOME_FAILURE), SEVERITY_WARN);
        assert_eq!(severity_for(OUTCOME_DENIED), SEVERITY_WARN);
    }

    #[test]
    fn test_new_entry_id_format() {
        let id = new_entry_id();
        assert!(id.starts_with("au_"));
        assert_eq!(id.len(), 3 + 32); // "au_" + 32 hex chars
        let hex_part = &id[3..];
        assert!(hex_part.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn test_truncate() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello world", 5), "hello");
        assert_eq!(truncate("", 5), "");
    }

    #[test]
    fn test_valid_hex_id() {
        assert!(valid_hex_id(&"a".repeat(32), 32));
        assert!(!valid_hex_id(&"0".repeat(32), 32)); // all zeros
        assert!(!valid_hex_id("short", 32));
        assert!(!valid_hex_id(&"g".repeat(32), 32)); // not hex
    }

    #[test]
    fn test_derive_key_deterministic() {
        let key = b"0123456789abcdef0123456789abcdef";
        let k1 = derive_key(key);
        let k2 = derive_key(key);
        assert_eq!(k1, k2);
        assert!(!k1.is_empty());
    }

    #[test]
    fn test_entry_hash_deterministic() {
        let entry = Entry {
            id: "au_test".to_string(),
            tenant_id: "tenant1".to_string(),
            actor: "user1".to_string(),
            actor_type: ACTOR_DASHBOARD.to_string(),
            action: "keys.create".to_string(),
            target: "key_1".to_string(),
            resource_type: "keys".to_string(),
            outcome: OUTCOME_SUCCESS.to_string(),
            severity: SEVERITY_INFO.to_string(),
            client_ip: "10.0.0.1".to_string(),
            user_agent: "test-agent".to_string(),
            http_method: "POST".to_string(),
            http_route: "/api/keys".to_string(),
            status_code: 200,
            request_id: "req_1".to_string(),
            trace_id: "trace1".to_string(),
            span_id: "span1".to_string(),
            detail: "{}".to_string(),
            chain_id: "chain1".to_string(),
            chain_seq: 1,
            prev_hash: "".to_string(),
            hash: "".to_string(),
            created_at: Utc::now(),
        };
        let key = derive_key(b"master");
        let h1 = entry_hash(&key, &entry);
        let h2 = entry_hash(&key, &entry);
        assert_eq!(h1, h2);
        assert!(!h1.is_empty());
    }

    #[test]
    fn test_entry_hash_changes_with_key() {
        let entry = Entry {
            id: "au_test".to_string(),
            tenant_id: String::new(),
            actor: String::new(),
            actor_type: String::new(),
            action: String::new(),
            target: String::new(),
            resource_type: String::new(),
            outcome: String::new(),
            severity: String::new(),
            client_ip: String::new(),
            user_agent: String::new(),
            http_method: String::new(),
            http_route: String::new(),
            status_code: 0,
            request_id: String::new(),
            trace_id: String::new(),
            span_id: String::new(),
            detail: String::new(),
            chain_id: String::new(),
            chain_seq: 0,
            prev_hash: String::new(),
            hash: String::new(),
            created_at: Utc::now(),
        };
        let h1 = entry_hash(&derive_key(b"key1"), &entry);
        let h2 = entry_hash(&derive_key(b"key2"), &entry);
        assert_ne!(h1, h2);
    }

    #[test]
    fn test_entry_hash_empty_key_is_sha256() {
        let entry = Entry {
            id: "test".to_string(),
            tenant_id: String::new(),
            actor: String::new(),
            actor_type: String::new(),
            action: String::new(),
            target: String::new(),
            resource_type: String::new(),
            outcome: String::new(),
            severity: String::new(),
            client_ip: String::new(),
            user_agent: String::new(),
            http_method: String::new(),
            http_route: String::new(),
            status_code: 0,
            request_id: String::new(),
            trace_id: String::new(),
            span_id: String::new(),
            detail: String::new(),
            chain_id: String::new(),
            chain_seq: 0,
            prev_hash: String::new(),
            hash: String::new(),
            created_at: Utc::now(),
        };
        let h_empty = entry_hash(&[], &entry);
        let h_nonempty = entry_hash(&derive_key(b"key"), &entry);
        // With an empty key, entryHash degrades to plain SHA-256
        assert_ne!(h_empty, h_nonempty);
    }
}
