//! The Rust port of `internal/db/plans.go`.
//! Plan (reusable policy template) management on Repo.

use crate::Repo;

use crate::Error;

/// Plan represents a reusable policy template that API keys can inherit from.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    pub description: String,
    pub limit_micros: i64,
    pub limit_tokens: i64,
    pub rpm_limit: i32,
    pub tpm_limit: i32,
    pub concurrency_limit: i32,
    pub period: String,
    pub alert_pct: i32,
    pub hard_cutoff: bool,
    pub allowed_models: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Budget period values a plan may declare.
pub const PLAN_PERIOD_DAILY: &str = "daily";
pub const PLAN_PERIOD_WEEKLY: &str = "weekly";
pub const PLAN_PERIOD_MONTHLY: &str = "monthly";
pub const PLAN_PERIOD_TOTAL: &str = "total";

/// IsValidPlanPeriod reports whether p is one of the four budget windows.
pub fn is_valid_plan_period(p: &str) -> bool {
    matches!(
        p,
        PLAN_PERIOD_DAILY | PLAN_PERIOD_WEEKLY | PLAN_PERIOD_MONTHLY | PLAN_PERIOD_TOTAL
    )
}

/// ErrNoPlansTable reports that this database has no plans table.
pub const ERR_NO_PLANS_TABLE: &str = "plans: table does not exist";

/// Plan table name.
const PLAN_TABLE: &str = "plans";
/// Plan SELECT columns.
const PLAN_SELECT_COLS: &str = "id, tenant_id, name, description, limit_micros, limit_tokens, rpm_limit, tpm_limit, concurrency_limit, period, alert_pct, hard_cutoff, allowed_models, created_at, updated_at";

impl Repo {
    /// CreatePlan inserts a new plan.
    pub fn create_plan(&self, p: &Plan) -> crate::Result<()> {
        let now = crate::repos::now_utc();
        self.db().execute_params(
            format!("INSERT INTO {PLAN_TABLE} (id, tenant_id, name, description, limit_micros, limit_tokens, rpm_limit, tpm_limit, concurrency_limit, period, alert_pct, hard_cutoff, allowed_models, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)").as_str(),
            &[
                crate::JsonValue::String(p.id.clone()),
                crate::JsonValue::String(p.tenant_id.clone()),
                crate::JsonValue::String(p.name.clone()),
                crate::JsonValue::String(p.description.clone()),
                crate::JsonValue::from(p.limit_micros),
                crate::JsonValue::from(p.limit_tokens),
                crate::JsonValue::from(p.rpm_limit),
                crate::JsonValue::from(p.tpm_limit),
                crate::JsonValue::from(p.concurrency_limit),
                crate::JsonValue::String(p.period.clone()),
                crate::JsonValue::from(p.alert_pct),
                crate::JsonValue::from(if p.hard_cutoff { 1 } else { 0 }),
                crate::JsonValue::String(p.allowed_models.join(",")),
                crate::JsonValue::String(now.clone()),
                crate::JsonValue::String(now),
            ],
        )?;
        let _ = now;
        Ok(())
    }

    /// GetPlan returns a single plan by id.
    pub fn get_plan(&self, id: &str) -> crate::Result<Option<Plan>> {
        if id.is_empty() {
            return Err(Error::Db("plans: get: empty id".to_string()));
        }
        let result = self.db().query_params(
            format!("SELECT {PLAN_SELECT_COLS} FROM {PLAN_TABLE} WHERE id = ?").as_str(),
            &[crate::JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        Ok(Some(scan_plan_row(row)?))
    }

    /// ListPlans returns all plans for a tenant, newest first.
    pub fn list_plans(&self, tenant_id: &str) -> crate::Result<Vec<Plan>> {
        let result = self.db().query_params(
            format!("SELECT {PLAN_SELECT_COLS} FROM {PLAN_TABLE} WHERE tenant_id = ? ORDER BY created_at DESC").as_str(),
            &[crate::JsonValue::String(tenant_id.to_string())],
        )?;
        let mut out = Vec::new();
        for row in result.rows() {
            out.push(scan_plan_row(row)?);
        }
        Ok(out)
    }

    /// SetApiKeyPlan assigns a plan to one key. An empty planID clears the assignment.
    pub fn set_api_key_plan(&self, key_id: &str, plan_id: &str) -> crate::Result<()> {
        if key_id.is_empty() {
            return Err(Error::Db("plans: set for key: empty key id".to_string()));
        }
        let _result = self.db().execute_params(
            "UPDATE api_keys SET plan_id = ? WHERE id = ?",
            &[
                crate::JsonValue::String(plan_id.to_string()),
                crate::JsonValue::String(key_id.to_string()),
            ],
        )?;
        Ok(())
    }

    /// UpdatePlan modifies an existing plan's mutable fields.
    pub fn update_plan(&self, p: &Plan) -> crate::Result<()> {
        if p.id.is_empty() {
            return Err(Error::Db("plans: update: empty id".to_string()));
        }
        let _result = self.db().execute_params(
            format!("UPDATE {PLAN_TABLE} SET name = ?, description = ?, limit_micros = ?, limit_tokens = ?, rpm_limit = ?, tpm_limit = ?, concurrency_limit = ?, period = ?, alert_pct = ?, hard_cutoff = ?, allowed_models = ?, updated_at = ? WHERE id = ?").as_str(),
            &[
                crate::JsonValue::String(p.name.clone()),
                crate::JsonValue::String(p.description.clone()),
                crate::JsonValue::from(p.limit_micros),
                crate::JsonValue::from(p.limit_tokens),
                crate::JsonValue::from(p.rpm_limit),
                crate::JsonValue::from(p.tpm_limit),
                crate::JsonValue::from(p.concurrency_limit),
                crate::JsonValue::String(p.period.clone()),
                crate::JsonValue::from(p.alert_pct),
                crate::JsonValue::from(if p.hard_cutoff { 1 } else { 0 }),
                crate::JsonValue::String(p.allowed_models.join(",")),
                crate::JsonValue::String(crate::repos::now_utc()),
                crate::JsonValue::String(p.id.clone()),
            ],
        )?;
        if self.db().changes() == 0 {
            return Err(Error::Db(format!("plans: update: no such plan {}", p.id)));
        }
        Ok(())
    }

    /// DeletePlan removes a plan.
    pub fn delete_plan(&self, id: &str) -> crate::Result<()> {
        if id.is_empty() {
            return Err(Error::Db("plans: delete: empty id".to_string()));
        }
        let _result = self.db().execute_params(
            format!("DELETE FROM {PLAN_TABLE} WHERE id = ?").as_str(),
            &[crate::JsonValue::String(id.to_string())],
        )?;
        Ok(())
    }

    /// CountPlanKeys returns the number of API keys assigned to a plan.
    pub fn count_plan_keys(&self, plan_id: &str) -> crate::Result<i64> {
        if plan_id.is_empty() {
            return Err(Error::Db("plans: count keys: empty plan id".to_string()));
        }
        let result = self.db().query_params(
            "SELECT COUNT(*) FROM api_keys WHERE plan_id = ?",
            &[crate::JsonValue::String(plan_id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(0);
        }
        let row = &result.rows().next().unwrap()[0];
        Ok(match row {
            crate::GraphValue::Integer(n) => *n,
            crate::GraphValue::Real(f) => *f as i64,
            _ => 0,
        })
    }

    /// GetPlansForKeys returns the plan for every key id in one query.
    pub fn get_plans_for_keys(
        &self,
        ids: &[String],
    ) -> crate::Result<std::collections::HashMap<String, Plan>> {
        let mut out: std::collections::HashMap<String, Plan> = std::collections::HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }

        let mut seen = std::collections::HashSet::new();
        let mut placeholders = Vec::new();
        let mut args: Vec<crate::JsonValue> = Vec::new();
        for id in ids {
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            out.insert(id.clone(), Plan::default());
            placeholders.push("?".to_string());
            args.push(crate::JsonValue::String(id.clone()));
        }
        if placeholders.is_empty() {
            return Ok(out);
        }

        let query = format!(
            "SELECT k.id, p.tenant_id, p.name, p.description, p.limit_micros, p.limit_tokens, p.rpm_limit, p.tpm_limit, p.concurrency_limit, p.period, p.alert_pct, p.hard_cutoff, p.allowed_models, p.created_at, p.updated_at \
             FROM api_keys k JOIN {PLAN_TABLE} p ON k.plan_id = p.id WHERE k.id IN ({})",
            placeholders.join(",")
        );
        let result = self.db().query_params(query.as_str(), &args)?;
        for row in result.rows() {
            let key_id = match &row[0] {
                crate::GraphValue::Text(s) => s.to_string(),
                _ => continue,
            };
            let p = scan_plan_row_prefixed(row, &key_id)?;
            out.insert(key_id, p);
        }
        Ok(out)
    }

    /// HasPlansTable reports whether the plans table exists.
    pub fn has_plans_table(&self) -> crate::Result<bool> {
        let result = self.db().query_params(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ? LIMIT 1",
            &[crate::JsonValue::String(PLAN_TABLE.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(false);
        }
        let row = &result.rows().next().unwrap()[0];
        let name = match row {
            crate::GraphValue::Text(s) => s.to_string(),
            _ => String::new(),
        };
        Ok(name == PLAN_TABLE)
    }
}

/// scan_plan_row scans one row into a Plan using the shared column order.
fn scan_plan_row(row: &[crate::GraphValue]) -> crate::Result<Plan> {
    let get_text = |i: usize| match &row[i] {
        crate::GraphValue::Text(s) => s.to_string(),
        _ => String::new(),
    };
    let get_i64 = |i: usize| match &row[i] {
        crate::GraphValue::Integer(n) => *n,
        crate::GraphValue::Real(f) => *f as i64,
        _ => 0,
    };
    let get_i32 = |i: usize| match &row[i] {
        crate::GraphValue::Integer(n) => *n as i32,
        crate::GraphValue::Real(f) => *f as i32,
        _ => 0,
    };

    let hard_cut: i32 = get_i32(11);
    let allowed_models_str = get_text(12);

    Ok(Plan {
        id: get_text(0),
        tenant_id: get_text(1),
        name: get_text(2),
        description: get_text(3),
        limit_micros: get_i64(4),
        limit_tokens: get_i64(5),
        rpm_limit: get_i32(6),
        tpm_limit: get_i32(7),
        concurrency_limit: get_i32(8),
        period: get_text(9),
        alert_pct: get_i32(10),
        hard_cutoff: hard_cut != 0,
        allowed_models: split_plan_models(&allowed_models_str),
        created_at: get_text(13),
        updated_at: get_text(14),
    })
}

/// scan_plan_row_prefixed scans a GetPlansForKeys join row: the key id first,
/// then the plan columns in the shared order.
fn scan_plan_row_prefixed(row: &[crate::GraphValue], key_id: &str) -> crate::Result<Plan> {
    let mut p = scan_plan_row(&row[1..])?;
    p.id = key_id.to_string();
    Ok(p)
}

/// split_plan_models splits a comma-separated allowlist into trimmed patterns.
fn split_plan_models(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(',')
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .collect()
}
