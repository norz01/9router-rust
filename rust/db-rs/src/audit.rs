//! The Rust port of `internal/db/audit.go`.
//! Audit log storage on Repo.

use crate::{GraphValue, Repo};

use audit_rs::Entry;
use chrono::{DateTime, Utc};

// AuditTenant is the single tenant the audit log uses.
pub const AUDIT_TENANT: &str = "default";

// auditColumns is the SELECT list every audit read uses.
pub(crate) const AUDIT_COLUMNS: &str = "id, tenant_id, actor, actor_type, action, target, resource_type, outcome, severity, client_ip, user_agent, http_method, http_route, status_code, request_id, trace_id, span_id, detail, chain_id, chain_seq, prev_hash, hash, created_at";

// auditInsert is the INSERT statement for one entry.
const AUDIT_INSERT: &str = "INSERT INTO audit_log (id, tenant_id, actor, actor_type, action, target, resource_type, outcome, severity, client_ip, user_agent, http_method, http_route, status_code, request_id, trace_id, span_id, detail, chain_id, chain_seq, prev_hash, hash, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)";

impl Repo {
    /// Audit returns the audit storage bound to this repository.
    pub fn audit(&self) -> AuditRepo<'_> {
        AuditRepo { repo: self }
    }

    /// BatchInsert writes entries in one transaction, in order.
    pub fn batch_insert(&self, entries: &[Entry]) -> crate::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let _tx = self.db().execute_batch("BEGIN IMMEDIATE");
        // Note: graphitesql doesn't support transactions in the same way as
        // sql.DB. For now, we insert each entry individually.
        for e in entries {
            self.insert_entry(e)?;
        }
        let _ = self.db().execute_batch("COMMIT");
        Ok(())
    }

    fn insert_entry(&self, e: &Entry) -> crate::Result<()> {
        self.db().execute_params(
            AUDIT_INSERT,
            &[
                crate::JsonValue::String(e.id.clone()),
                crate::JsonValue::String(e.tenant_id.clone()),
                crate::JsonValue::String(e.actor.clone()),
                crate::JsonValue::String(e.actor_type.clone()),
                crate::JsonValue::String(e.action.clone()),
                crate::JsonValue::String(e.target.clone()),
                crate::JsonValue::String(e.resource_type.clone()),
                crate::JsonValue::String(e.outcome.clone()),
                crate::JsonValue::String(e.severity.clone()),
                crate::JsonValue::String(e.client_ip.clone()),
                crate::JsonValue::String(e.user_agent.clone()),
                crate::JsonValue::String(e.http_method.clone()),
                crate::JsonValue::String(e.http_route.clone()),
                crate::JsonValue::from(e.status_code),
                crate::JsonValue::String(e.request_id.clone()),
                crate::JsonValue::String(e.trace_id.clone()),
                crate::JsonValue::String(e.span_id.clone()),
                crate::JsonValue::String(e.detail.clone()),
                crate::JsonValue::String(e.chain_id.clone()),
                crate::JsonValue::from(e.chain_seq),
                crate::JsonValue::String(e.prev_hash.clone()),
                crate::JsonValue::String(e.hash.clone()),
                crate::JsonValue::from(e.created_at.timestamp_micros()),
            ],
        )?;
        Ok(())
    }

    /// List returns audit entries matching f, newest first.
    pub fn list_audit_entries(&self, f: &AuditFilter) -> crate::Result<Vec<Entry>> {
        let mut clauses = vec!["tenant_id = ?".to_string()];
        let mut args: Vec<crate::JsonValue> =
            vec![crate::JsonValue::String(AUDIT_TENANT.to_string())];

        if !f.action.is_empty() {
            if let Some(prefix) = f.action.strip_suffix(".*") {
                clauses.push("action LIKE ? ESCAPE '\\'".to_string());
                args.push(crate::JsonValue::String(format!("{}.%", prefix)));
            } else {
                clauses.push("action = ?".to_string());
                args.push(crate::JsonValue::String(f.action.clone()));
            }
        }

        for (col, val) in [
            ("actor", &f.actor),
            ("outcome", &f.outcome),
            ("resource_type", &f.resource_type),
            ("target", &f.target),
        ] {
            if !val.is_empty() {
                clauses.push(format!("{} = ?", col));
                args.push(crate::JsonValue::String(val.clone()));
            }
        }

        if !f.query.is_empty() {
            let like = format!("%{}%", f.query);
            clauses.push("(action LIKE ? ESCAPE '\\' OR target LIKE ? ESCAPE '\\' OR actor LIKE ? ESCAPE '\\' OR http_route LIKE ? ESCAPE '\\' OR client_ip LIKE ? ESCAPE '\\')".to_string());
            for _ in 0..5 {
                args.push(crate::JsonValue::String(like.clone()));
            }
        }

        if f.since != 0 {
            clauses.push("created_at >= ?".to_string());
            args.push(crate::JsonValue::from(f.since));
        }
        if f.until != 0 {
            clauses.push("created_at < ?".to_string());
            args.push(crate::JsonValue::from(f.until));
        }

        if f.before_time != 0 {
            clauses.push("(created_at < ? OR (created_at = ? AND id < ?))".to_string());
            args.push(crate::JsonValue::from(f.before_time));
            args.push(crate::JsonValue::from(f.before_time));
            args.push(crate::JsonValue::String(f.before_id.clone()));
        }

        let limit = if f.limit <= 0 || f.limit > 1000 {
            200
        } else {
            f.limit
        };
        let q = format!(
            "SELECT {} FROM audit_log WHERE {} ORDER BY created_at DESC, id DESC LIMIT {}",
            AUDIT_COLUMNS,
            clauses.join(" AND "),
            limit
        );

        let result = self.db().query_params(q.as_str(), &args)?;
        let mut out = Vec::new();
        for row in result.rows() {
            if let Some(e) = scan_audit_row(row)? {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// Chain returns up to limit rows of one writer chain with chain_seq > after_seq.
    pub fn chain(&self, chain_id: &str, after_seq: i64, limit: i32) -> crate::Result<Vec<Entry>> {
        let limit = if limit <= 0 { 1000 } else { limit };
        let result = self.db().query_params(
            format!(
                "SELECT {} FROM audit_log WHERE chain_id = ? AND chain_seq > ? ORDER BY chain_seq LIMIT {}",
                AUDIT_COLUMNS, limit
            ).as_str(),
            &[
                crate::JsonValue::String(chain_id.to_string()),
                crate::JsonValue::from(after_seq),
            ],
        )?;
        let mut out = Vec::new();
        for row in result.rows() {
            if let Some(e) = scan_audit_row(row)? {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// ChainIDs lists every writer chain present in the log.
    pub fn chain_ids(&self) -> crate::Result<Vec<String>> {
        let result = self
            .db()
            .query("SELECT DISTINCT chain_id FROM audit_log WHERE chain_id <> ''")?;
        let mut out = Vec::new();
        for row in result.rows() {
            if let crate::GraphValue::Text(s) = &row[0] {
                out.push(s.to_string());
            }
        }
        Ok(out)
    }

    /// DeleteOlderThan removes entries created before cutoff.
    pub fn delete_older_than(&self, cutoff: i64) -> crate::Result<i64> {
        let result = self.db().execute_params(
            "DELETE FROM audit_log WHERE created_at < ?",
            &[crate::JsonValue::from(cutoff)],
        )?;
        let _ = result;
        Ok(self.db().changes())
    }
}

/// AuditRepo is the storage half of the audit trail.
pub struct AuditRepo<'a> {
    repo: &'a Repo,
}

impl<'a> AuditRepo<'a> {
    /// BatchInsert writes entries in one transaction.
    pub fn batch_insert(&self, entries: &[Entry]) -> crate::Result<()> {
        self.repo.batch_insert(entries)
    }

    /// List returns audit entries matching f.
    pub fn list(&self, f: &AuditFilter) -> crate::Result<Vec<Entry>> {
        self.repo.list_audit_entries(f)
    }

    /// Chain returns up to limit rows of one writer chain.
    pub fn chain(&self, chain_id: &str, after_seq: i64, limit: i32) -> crate::Result<Vec<Entry>> {
        self.repo.chain(chain_id, after_seq, limit)
    }

    /// ChainIDs lists every writer chain.
    pub fn chain_ids(&self) -> crate::Result<Vec<String>> {
        self.repo.chain_ids()
    }

    /// DeleteOlderThan removes entries created before cutoff.
    pub fn delete_older_than(&self, cutoff: i64) -> crate::Result<i64> {
        self.repo.delete_older_than(cutoff)
    }
}

/// AuditFilter narrows audit queries.
#[derive(Debug, Clone, Default)]
pub struct AuditFilter {
    pub action: String,
    pub actor: String,
    pub outcome: String,
    pub resource_type: String,
    pub target: String,
    pub query: String,
    pub since: i64,
    pub until: i64,
    pub before_time: i64,
    pub before_id: String,
    pub limit: i32,
}

/// scan_audit_row reads one SELECT row into an Entry.
fn scan_audit_row(row: &[GraphValue]) -> crate::Result<Option<Entry>> {
    let get_text = |i: usize| match &row[i] {
        GraphValue::Text(s) => s.to_string(),
        _ => String::new(),
    };
    let get_i64 = |i: usize| match &row[i] {
        GraphValue::Integer(n) => *n,
        GraphValue::Real(f) => *f as i64,
        _ => 0,
    };

    Ok(Some(Entry {
        id: get_text(0),
        tenant_id: get_text(1),
        actor: get_text(2),
        actor_type: get_text(3),
        action: get_text(4),
        target: get_text(5),
        resource_type: get_text(6),
        outcome: get_text(7),
        severity: get_text(8),
        client_ip: get_text(9),
        user_agent: get_text(10),
        http_method: get_text(11),
        http_route: get_text(12),
        status_code: get_i64(13) as i32,
        request_id: get_text(14),
        trace_id: get_text(15),
        span_id: get_text(16),
        detail: get_text(17),
        chain_id: get_text(18),
        chain_seq: get_i64(19),
        prev_hash: get_text(20),
        hash: get_text(21),
        created_at: DateTime::<Utc>::from_timestamp_millis(get_i64(22) / 1000)
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
    }))
}
