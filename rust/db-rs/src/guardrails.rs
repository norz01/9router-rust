//! The Rust port of `internal/db/guardrails.go`.
//! Guardrail policy and log management on Repo.

use crate::Repo;

use rand::RngCore;

use crate::Error;

/// Default guardrail tenant.
pub const DEFAULT_GUARDRAIL_TENANT: &str = "default";

/// Guardrail policy columns shared by every read and write.
pub(crate) const GUARDRAIL_POLICY_COLUMNS: &str =
    "id, tenant_id, scope, scope_id, name, enabled, config, created_at, updated_at";

/// GuardrailPolicy is one row of guardrail_policies.
#[derive(Debug, Clone)]
pub struct GuardrailPolicy {
    pub id: String,
    pub tenant_id: String,
    pub scope: String,
    pub scope_id: String,
    pub name: String,
    pub enabled: bool,
    pub config: String,
    pub created_at: String,
    pub updated_at: String,
}

/// GuardrailLog is one guardrail decision.
#[derive(Debug, Clone)]
pub struct GuardrailLog {
    pub id: String,
    pub tenant_id: String,
    pub request_id: String,
    pub api_key_id: String,
    pub provider: String,
    pub model: String,
    pub chain_id: String,
    pub detector: String,
    pub direction: String,
    pub action: String,
    pub severity: String,
    pub reason: String,
    pub findings: String,
    pub created_at: String,
}

impl Repo {
    /// ListGuardrailPolicies returns every enabled policy for a scope.
    pub fn list_guardrail_policies(
        &self,
        scope: &str,
        scope_id: &str,
    ) -> crate::Result<Vec<GuardrailPolicy>> {
        let result = self.db().query_params(
            format!("SELECT {GUARDRAIL_POLICY_COLUMNS} FROM guardrail_policies WHERE tenant_id = ? AND scope = ? AND scope_id = ? AND enabled = 1 ORDER BY id").as_str(),
            &[
                crate::JsonValue::String(DEFAULT_GUARDRAIL_TENANT.to_string()),
                crate::JsonValue::String(scope.to_string()),
                crate::JsonValue::String(scope_id.to_string()),
            ],
        )?;
        let mut out = Vec::new();
        for row in result.rows() {
            out.push(scan_guardrail_policy_row(row)?);
        }
        Ok(out)
    }

    /// ListGuardrailPoliciesForScope returns every enabled policy of one scope.
    pub fn list_guardrail_policies_for_scope(
        &self,
        scope: &str,
    ) -> crate::Result<Vec<GuardrailPolicy>> {
        let result = self.db().query_params(
            format!("SELECT {GUARDRAIL_POLICY_COLUMNS} FROM guardrail_policies WHERE tenant_id = ? AND scope = ? AND enabled = 1 ORDER BY scope_id, id").as_str(),
            &[
                crate::JsonValue::String(DEFAULT_GUARDRAIL_TENANT.to_string()),
                crate::JsonValue::String(scope.to_string()),
            ],
        )?;
        let mut out = Vec::new();
        for row in result.rows() {
            out.push(scan_guardrail_policy_row(row)?);
        }
        Ok(out)
    }

    /// GetGuardrailPolicy fetches one policy by id.
    pub fn get_guardrail_policy(&self, id: &str) -> crate::Result<Option<GuardrailPolicy>> {
        let result = self.db().query_params(
            format!("SELECT {GUARDRAIL_POLICY_COLUMNS} FROM guardrail_policies WHERE id = ?")
                .as_str(),
            &[crate::JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        Ok(Some(scan_guardrail_policy_row(row)?))
    }

    /// CreateGuardrailPolicy inserts a policy.
    pub fn create_guardrail_policy(&self, p: &GuardrailPolicy) -> crate::Result<()> {
        let id = if p.id.is_empty() {
            random_id()
        } else {
            p.id.clone()
        };
        let config = if p.config.is_empty() {
            "{}".to_string()
        } else {
            p.config.clone()
        };
        let now = crate::repos::now_utc();
        self.db().execute_params(
            "INSERT INTO guardrail_policies (id, tenant_id, scope, scope_id, name, enabled, config, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                crate::JsonValue::String(id.clone()),
                crate::JsonValue::String(DEFAULT_GUARDRAIL_TENANT.to_string()),
                crate::JsonValue::String(p.scope.clone()),
                crate::JsonValue::String(p.scope_id.clone()),
                crate::JsonValue::String(p.name.clone()),
                crate::JsonValue::from(if p.enabled { 1 } else { 0 }),
                crate::JsonValue::String(config),
                crate::JsonValue::String(now.clone()),
                crate::JsonValue::String(now.clone()),
            ],
        )?;
        let _ = now;
        Ok(())
    }

    /// UpdateGuardrailPolicy rewrites the mutable columns of an existing policy.
    pub fn update_guardrail_policy(&self, p: &GuardrailPolicy) -> crate::Result<()> {
        if p.id.is_empty() {
            return Err(Error::Db("update guardrail policy: missing id".to_string()));
        }
        let config = if p.config.is_empty() {
            "{}".to_string()
        } else {
            p.config.clone()
        };
        let now = crate::repos::now_utc();
        let _result = self.db().execute_params(
            "UPDATE guardrail_policies SET scope = ?, scope_id = ?, name = ?, enabled = ?, config = ?, updated_at = ? WHERE id = ? AND tenant_id = ?",
            &[
                crate::JsonValue::String(p.scope.clone()),
                crate::JsonValue::String(p.scope_id.clone()),
                crate::JsonValue::String(p.name.clone()),
                crate::JsonValue::from(if p.enabled { 1 } else { 0 }),
                crate::JsonValue::String(config),
                crate::JsonValue::String(now.clone()),
                crate::JsonValue::String(p.id.clone()),
                crate::JsonValue::String(DEFAULT_GUARDRAIL_TENANT.to_string()),
            ],
        )?;
        let _ = now;
        if self.db().changes() == 0 {
            return Err(Error::Db(format!(
                "update guardrail policy {}: not found",
                p.id
            )));
        }
        Ok(())
    }

    /// DeleteGuardrailPolicy removes a policy by id.
    pub fn delete_guardrail_policy(&self, id: &str) -> crate::Result<()> {
        let result = self.db().execute_params(
            "DELETE FROM guardrail_policies WHERE id = ? AND tenant_id = ?",
            &[
                crate::JsonValue::String(id.to_string()),
                crate::JsonValue::String(DEFAULT_GUARDRAIL_TENANT.to_string()),
            ],
        )?;
        let _ = result;
        Ok(())
    }

    /// InsertGuardrailLog writes one decision row.
    pub fn insert_guardrail_log(&self, l: &GuardrailLog) -> crate::Result<()> {
        let id = if l.id.is_empty() {
            random_id()
        } else {
            l.id.clone()
        };
        let findings = if l.findings.is_empty() {
            "[]".to_string()
        } else {
            l.findings.clone()
        };
        let now = crate::repos::now_utc();
        self.db().execute_params(
            "INSERT INTO guardrail_logs (id, tenant_id, request_id, api_key_id, provider, model, chain_id, detector, direction, action, severity, reason, findings, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                crate::JsonValue::String(id.clone()),
                crate::JsonValue::String(DEFAULT_GUARDRAIL_TENANT.to_string()),
                crate::JsonValue::String(l.request_id.clone()),
                crate::JsonValue::String(l.api_key_id.clone()),
                crate::JsonValue::String(l.provider.clone()),
                crate::JsonValue::String(l.model.clone()),
                crate::JsonValue::String(l.chain_id.clone()),
                crate::JsonValue::String(l.detector.clone()),
                crate::JsonValue::String(l.direction.clone()),
                crate::JsonValue::String(l.action.clone()),
                crate::JsonValue::String(l.severity.clone()),
                crate::JsonValue::String(l.reason.clone()),
                crate::JsonValue::String(findings),
                crate::JsonValue::String(now.clone()),
            ],
        )?;
        let _ = now;
        Ok(())
    }

    /// ListGuardrailLogs returns the newest decisions first, capped at limit.
    pub fn list_guardrail_logs(&self, limit: i32) -> crate::Result<Vec<GuardrailLog>> {
        let limit = if limit <= 0 || limit > 500 {
            100
        } else {
            limit
        };
        let result = self.db().query_params(
            "SELECT id, tenant_id, request_id, api_key_id, provider, model, chain_id, detector, direction, action, severity, reason, findings, created_at FROM guardrail_logs WHERE tenant_id = ? ORDER BY created_at DESC, id DESC LIMIT ?",
            &[
                crate::JsonValue::String(DEFAULT_GUARDRAIL_TENANT.to_string()),
                crate::JsonValue::from(limit),
            ],
        )?;
        let mut out = Vec::new();
        for row in result.rows() {
            out.push(scan_guardrail_log_row(row)?);
        }
        Ok(out)
    }
}

/// random_id returns a random hex id.
fn random_id() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// scan_guardrail_policy_row fills a GuardrailPolicy from a row.
fn scan_guardrail_policy_row(row: &[crate::GraphValue]) -> crate::Result<GuardrailPolicy> {
    let get_text = |i: usize| match &row[i] {
        crate::GraphValue::Text(s) => s.to_string(),
        _ => String::new(),
    };
    let get_i32 = |i: usize| match &row[i] {
        crate::GraphValue::Integer(n) => *n as i32,
        _ => 0,
    };

    Ok(GuardrailPolicy {
        id: get_text(0),
        tenant_id: get_text(1),
        scope: get_text(2),
        scope_id: get_text(3),
        name: get_text(4),
        enabled: get_i32(5) != 0,
        config: get_text(6),
        created_at: get_text(7),
        updated_at: get_text(8),
    })
}

/// scan_guardrail_log_row fills a GuardrailLog from a row.
fn scan_guardrail_log_row(row: &[crate::GraphValue]) -> crate::Result<GuardrailLog> {
    let get_text = |i: usize| match &row[i] {
        crate::GraphValue::Text(s) => s.to_string(),
        _ => String::new(),
    };

    Ok(GuardrailLog {
        id: get_text(0),
        tenant_id: get_text(1),
        request_id: get_text(2),
        api_key_id: get_text(3),
        provider: get_text(4),
        model: get_text(5),
        chain_id: get_text(6),
        detector: get_text(7),
        direction: get_text(8),
        action: get_text(9),
        severity: get_text(10),
        reason: get_text(11),
        findings: get_text(12),
        created_at: get_text(13),
    })
}
