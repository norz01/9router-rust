//! The Rust port of `internal/policy`.
//!
//! Resolves the effective policy for one API key: the reusable plan template
//! assigned to the key, overlaid with the key's own columns.

/// PlanSource loads one plan by id.
pub trait PlanSource: Send + Sync {
    fn get_plan(&self, id: &str) -> Result<Plan, String>;
}

/// EffectivePolicy is the resolved policy for one API key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EffectivePolicy {
    pub plan_id: String,
    pub rpm: i32,
    pub tpm: i32,
    /// Concurrency caps how many requests the key may have in flight.
    pub concurrency: i32,
    /// QueueTimeoutMs is a per-key wait budget for a free concurrency slot.
    pub queue_timeout_ms: i32,
    /// TokenQuota caps the key's cumulative prompt+completion tokens across
    /// its lifetime. It is never inherited from a plan: a plan's LimitTokens
    /// is a per-period budget, which is a different guarantee.
    pub token_quota: i32,
    /// LimitMicros is the per-period spend ceiling in USD micros (integer, so
    /// no float rounding can let a key overdraw).
    pub limit_micros: i64,
    /// LimitTokens is the per-period token ceiling.
    pub limit_tokens: i64,
    /// Period is the budget window: daily | weekly | monthly | total.
    pub period: String,
    /// AlertPct is the spend percentage at which a warning is raised.
    pub alert_pct: i32,
    /// HardCutoff refuses the request once the period budget is exhausted.
    pub hard_cutoff: bool,
    /// AllowedModels is the plan's model allowlist, if any. The model gate
    /// unions it with the key's own allowlist.
    pub allowed_models: Vec<String>,
}

/// Plan is a plan template loaded by plan id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub id: String,
    pub rpm_limit: i32,
    pub tpm_limit: i32,
    pub concurrency_limit: i32,
    pub limit_micros: i64,
    pub limit_tokens: i64,
    pub period: String,
    pub alert_pct: i32,
    pub hard_cutoff: bool,
    pub allowed_models: Vec<String>,
}

/// APIKey is one client API key row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct APIKey {
    pub plan_id: Option<String>,
    pub rate_limit_rpm: Option<i32>,
    pub rate_limit_tpm: Option<i32>,
    pub rate_limit_concurrency: Option<i32>,
    pub queue_timeout_ms: Option<i32>,
    pub token_quota: Option<i32>,
    pub limit_micros: i64,
    pub limit_tokens: i64,
    pub budget_period: String,
    pub alert_pct: i32,
    pub hard_cutoff: bool,
}

/// Resolve returns the effective policy for a key.
//
// A nil key resolves to the zero policy, and a nil PlanSource means the
// install has no plans wired, both of which leave the caller's global default
// in charge.
pub fn resolve(plans: Option<&dyn PlanSource>, key: Option<&APIKey>) -> EffectivePolicy {
    let mut out = EffectivePolicy::default();
    if key.is_none() {
        return out;
    }
    let key = key.unwrap();
    apply_plan(&mut out, plans, key.plan_id.as_deref());
    apply_key_overrides(&mut out, key);
    out
}

/// applyPlan fills the policy from the key's plan.
//
// A failed or missing plan read degrades to "no plan" rather than failing the
// request: a broken policy read must not refuse traffic the key has always
// been allowed to send. The model allowlist makes the same choice.
pub fn apply_plan(
    out: &mut EffectivePolicy,
    plans: Option<&dyn PlanSource>,
    plan_id: Option<&str>,
) {
    if plans.is_none() || plan_id.is_none() {
        return;
    }
    let id = plan_id.unwrap().trim();
    if id.is_empty() {
        return;
    }
    let plan = match plans.unwrap().get_plan(id) {
        Ok(p) => p,
        Err(_) => return,
    };
    out.plan_id = plan.id;
    out.rpm = plan.rpm_limit;
    out.tpm = plan.tpm_limit;
    out.concurrency = plan.concurrency_limit;
    out.limit_micros = plan.limit_micros;
    out.limit_tokens = plan.limit_tokens;
    out.period = plan.period;
    out.alert_pct = plan.alert_pct;
    out.hard_cutoff = plan.hard_cutoff;
    out.allowed_models = plan.allowed_models;
}

/// applyKeyOverrides lets the key's own columns win where they are set.
//
// Only a positive value overrides: 0 means "not set" in every one of these
// columns, which is what keeps a plan from being silently flattened by a key
// that never configured the field.
pub fn apply_key_overrides(out: &mut EffectivePolicy, key: &APIKey) {
    if let Some(v) = deref_int(key.rate_limit_rpm) {
        if v > 0 {
            out.rpm = v;
        }
    }
    if let Some(v) = deref_int(key.rate_limit_tpm) {
        if v > 0 {
            out.tpm = v;
        }
    }
    if let Some(v) = deref_int(key.rate_limit_concurrency) {
        if v > 0 {
            out.concurrency = v;
        }
    }
    if let Some(v) = deref_int(key.queue_timeout_ms) {
        if v > 0 {
            out.queue_timeout_ms = v;
        }
    }
    if let Some(v) = deref_int(key.token_quota) {
        if v > 0 {
            out.token_quota = v;
        }
    }
    if key.limit_micros > 0 {
        out.limit_micros = key.limit_micros;
    }
    if key.limit_tokens > 0 {
        out.limit_tokens = key.limit_tokens;
    }
    if !key.budget_period.is_empty() {
        out.period = key.budget_period.clone();
    }
    if key.alert_pct > 0 {
        out.alert_pct = key.alert_pct;
    }
    if key.hard_cutoff {
        out.hard_cutoff = true;
    }
}

/// derefInt reads a nullable int column, treating nil as 0 ("not set").
pub fn deref_int(v: Option<i32>) -> Option<i32> {
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestPlanSource {
        plans: std::collections::HashMap<String, Plan>,
    }

    impl TestPlanSource {
        fn new() -> Self {
            Self {
                plans: std::collections::HashMap::new(),
            }
        }

        fn add(&mut self, plan: Plan) {
            self.plans.insert(plan.id.clone(), plan);
        }
    }

    impl PlanSource for TestPlanSource {
        fn get_plan(&self, id: &str) -> Result<Plan, String> {
            self.plans
                .get(id)
                .cloned()
                .ok_or_else(|| format!("plan not found: {}", id))
        }
    }

    #[test]
    fn test_resolve_nil_key_returns_zero_policy() {
        let plans = TestPlanSource::new();
        let out = resolve(Some(&plans), None);
        assert_eq!(out, EffectivePolicy::default());
    }

    #[test]
    fn test_resolve_no_plans_wires_none() {
        let key = APIKey {
            plan_id: Some("plan-1".to_string()),
            ..Default::default()
        };
        let out = resolve(None, Some(&key));
        assert_eq!(out.plan_id, "");
        assert_eq!(out.rpm, 0);
    }

    #[test]
    fn test_resolve_plan_applies() {
        let mut plans = TestPlanSource::new();
        plans.add(Plan {
            id: "plan-1".to_string(),
            rpm_limit: 100,
            tpm_limit: 200,
            concurrency_limit: 3,
            limit_micros: 500000,
            limit_tokens: 1000,
            period: "daily".to_string(),
            alert_pct: 80,
            hard_cutoff: true,
            allowed_models: vec!["model-a".to_string(), "model-b".to_string()],
        });
        let key = APIKey {
            plan_id: Some("plan-1".to_string()),
            ..Default::default()
        };
        let out = resolve(Some(&plans), Some(&key));
        assert_eq!(out.plan_id, "plan-1");
        assert_eq!(out.rpm, 100);
        assert_eq!(out.tpm, 200);
        assert_eq!(out.concurrency, 3);
        assert_eq!(out.limit_micros, 500000);
        assert_eq!(out.limit_tokens, 1000);
        assert_eq!(out.period, "daily");
        assert_eq!(out.alert_pct, 80);
        assert!(out.hard_cutoff);
        assert_eq!(
            out.allowed_models,
            vec!["model-a".to_string(), "model-b".to_string()]
        );
    }

    #[test]
    fn test_resolve_key_overrides_plan() {
        let mut plans = TestPlanSource::new();
        plans.add(Plan {
            id: "plan-1".to_string(),
            rpm_limit: 100,
            tpm_limit: 200,
            concurrency_limit: 3,
            limit_micros: 500000,
            limit_tokens: 1000,
            period: "daily".to_string(),
            alert_pct: 80,
            hard_cutoff: false,
            allowed_models: vec!["model-a".to_string()],
        });
        let key = APIKey {
            plan_id: Some("plan-1".to_string()),
            rate_limit_rpm: Some(250),
            rate_limit_tpm: None,
            rate_limit_concurrency: None,
            queue_timeout_ms: None,
            token_quota: None,
            limit_micros: 0,
            limit_tokens: 0,
            budget_period: "weekly".to_string(),
            alert_pct: 0,
            hard_cutoff: false,
        };
        let out = resolve(Some(&plans), Some(&key));
        assert_eq!(out.rpm, 250); // key override wins
        assert_eq!(out.tpm, 200); // plan value kept
        assert_eq!(out.period, "weekly"); // key override wins
        assert_eq!(out.hard_cutoff, false);
    }

    #[test]
    fn test_resolve_missing_plan_degrades_to_zero() {
        let plans = TestPlanSource::new();
        let key = APIKey {
            plan_id: Some("missing".to_string()),
            rate_limit_rpm: Some(50),
            ..Default::default()
        };
        let out = resolve(Some(&plans), Some(&key));
        assert_eq!(out.plan_id, "");
        assert_eq!(out.rpm, 50); // key override still applies
    }

    #[test]
    fn test_deref_int() {
        assert_eq!(deref_int(None), None);
        assert_eq!(deref_int(Some(0)), Some(0));
        assert_eq!(deref_int(Some(42)), Some(42));
    }
}
