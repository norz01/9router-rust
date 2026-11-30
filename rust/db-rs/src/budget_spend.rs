//! The Rust port of `internal/db/budget_spend.go`.
//! Per-period budget spend tracking on Repo.

use crate::Repo;

use budget_rs::Spend;

/// budgetSpendQuery sums cost and tokens for one key inside a window.
/// The predicate is the same OR across clientKey and apiKey the token-quota
/// reader uses; the timestamp floor is served by idx_uh_ts.
const BUDGET_SPEND_QUERY: &str = "SELECT \
    COALESCE(SUM(CAST(ROUND(COALESCE(cost, 0.0) * 1000000) AS INTEGER)), 0), \
    COALESCE(SUM(COALESCE(promptTokens,0) + COALESCE(completionTokens,0)), 0) \
FROM usageHistory \
WHERE (clientKey = ? OR apiKey = ? OR apiKey = ?)";

impl Repo {
    /// SpendForKeySince returns the key's cost and token spend since the given
    /// timestamp floor. An empty since reads the whole ledger.
    ///
    /// A key with no history is zero spend, not an error — that is a fresh key.
    pub fn spend_for_key_since(
        &self,
        _ctx: &(),
        raw_key: &str,
        since: &str,
    ) -> crate::Result<Spend> {
        if raw_key.is_empty() {
            return Ok(Spend::default());
        }
        let masked = handlerutil_rs::mask_api_key(raw_key);
        let mut query = BUDGET_SPEND_QUERY.to_string();
        let mut params: Vec<crate::JsonValue> = vec![
            crate::JsonValue::String(masked.clone()),
            crate::JsonValue::String(raw_key.to_string()),
            crate::JsonValue::String(masked),
        ];
        if !since.is_empty() {
            query.push_str(" AND timestamp >= ?");
            params.push(crate::JsonValue::String(since.to_string()));
        }
        let result = self.db().query_params(query.as_str(), &params)?;
        if result.row_count() == 0 {
            return Ok(Spend::default());
        }
        let row = &result.rows().next().unwrap();
        let micros = match &row[0] {
            crate::GraphValue::Integer(n) => *n,
            crate::GraphValue::Real(f) => *f as i64,
            _ => 0,
        };
        let tokens = match &row[1] {
            crate::GraphValue::Integer(n) => *n,
            crate::GraphValue::Real(f) => *f as i64,
            _ => 0,
        };
        Ok(Spend { micros, tokens })
    }
}
