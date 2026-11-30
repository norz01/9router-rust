//! The Rust port of `internal/db/usage.go`.
//! Usage history tracking methods on Repo.

use crate::GraphValue;
use crate::Repo;
use std::collections::HashMap;

const USAGE_HISTORY_SINCE_QUERY: &str = "SELECT timestamp, COALESCE(provider, ''), COALESCE(model, ''), COALESCE(connectionId, ''), COALESCE(apiKey, ''), COALESCE(endpoint, ''), COALESCE(promptTokens, 0), COALESCE(completionTokens, 0), COALESCE(cost, 0.0), COALESCE(status, 'ok'), COALESCE(tokens, '{}') FROM usageHistory WHERE timestamp >= ? ORDER BY timestamp DESC";

const USAGE_HISTORY_BETWEEN_QUERY: &str = "SELECT timestamp, COALESCE(provider, ''), COALESCE(model, ''), COALESCE(connectionId, ''), COALESCE(apiKey, ''), COALESCE(endpoint, ''), COALESCE(promptTokens, 0), COALESCE(completionTokens, 0), COALESCE(cost, 0.0), COALESCE(status, 'ok'), COALESCE(tokens, '{}') FROM usageHistory WHERE timestamp > ? AND timestamp <= ? ORDER BY timestamp ASC";

const USAGE_HISTORY_RECENT_QUERY: &str = "SELECT timestamp, COALESCE(provider, ''), COALESCE(model, ''), COALESCE(connectionId, ''), COALESCE(apiKey, ''), COALESCE(endpoint, ''), COALESCE(promptTokens, 0), COALESCE(completionTokens, 0), COALESCE(cost, 0.0), COALESCE(status, 'ok'), COALESCE(tokens, '{}') FROM usageHistory ORDER BY timestamp DESC LIMIT ?";

impl Repo {
    /// GetUsageDaily returns the daily usage JSON data for a given date key.
    pub fn get_usage_daily(&self, date_key: &str) -> crate::Result<String> {
        let result = self.db().query_params(
            "SELECT data FROM usageDaily WHERE dateKey = ?",
            &[crate::JsonValue::String(date_key.to_string())],
        )?;
        if result.row_count() == 0 {
            return Err(crate::Error::NotFound(format!(
                "daily usage {date_key} not found"
            )));
        }
        let row = &result.rows().next().unwrap()[0];
        match row {
            GraphValue::Text(s) => Ok(s.to_string()),
            _ => Err(crate::Error::Db(format!(
                "daily usage {date_key}: unexpected type"
            ))),
        }
    }

    /// InsertUsageHistory logs a single request's token usage to the usageHistory table.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_usage_history(
        &self,
        provider: &str,
        model: &str,
        connection_id: &str,
        api_key: &str,
        endpoint: &str,
        prompt_tokens: i32,
        completion_tokens: i32,
        cost: f64,
        status: &str,
        _total_tokens: i32,
        meta: &str,
        tokens_json: &str,
        client_key: Option<&str>,
    ) -> crate::Result<()> {
        let attributed_to = client_key.unwrap_or("");
        let timestamp = now_utc_rfc3339();
        self.db().execute_params(
            "INSERT INTO usageHistory (timestamp, provider, model, connectionId, apiKey, clientKey, endpoint, promptTokens, completionTokens, cost, status, tokens, meta) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                crate::JsonValue::String(timestamp),
                crate::JsonValue::String(provider.to_string()),
                crate::JsonValue::String(model.to_string()),
                crate::JsonValue::String(connection_id.to_string()),
                crate::JsonValue::String(api_key.to_string()),
                crate::JsonValue::String(attributed_to.to_string()),
                crate::JsonValue::String(endpoint.to_string()),
                crate::JsonValue::from(prompt_tokens),
                crate::JsonValue::from(completion_tokens),
                crate::JsonValue::from(cost),
                crate::JsonValue::String(status.to_string()),
                crate::JsonValue::String(tokens_json.to_string()),
                crate::JsonValue::String(meta.to_string()),
            ],
        )?;
        Ok(())
    }

    /// UpsertUsageDaily inserts or replaces a daily usage aggregation record.
    pub fn upsert_usage_daily(&self, date_key: &str, data: &str) -> crate::Result<()> {
        self.db().execute_params(
            "INSERT OR REPLACE INTO usageDaily (dateKey, data) VALUES (?, ?)",
            &[
                crate::JsonValue::String(date_key.to_string()),
                crate::JsonValue::String(data.to_string()),
            ],
        )?;
        Ok(())
    }

    /// InsertRequestDetail logs a request detail record for the Recent Requests dashboard tab.
    pub fn insert_request_detail(
        &self,
        id: &str,
        provider: &str,
        model: &str,
        connection_id: &str,
        status: &str,
        data: &str,
    ) -> crate::Result<()> {
        let timestamp = now_utc_iso();
        self.db().execute_params(
            "INSERT OR IGNORE INTO requestDetails (id, timestamp, provider, model, connectionId, status, data) VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                crate::JsonValue::String(id.to_string()),
                crate::JsonValue::String(timestamp),
                crate::JsonValue::String(provider.to_string()),
                crate::JsonValue::String(model.to_string()),
                crate::JsonValue::String(connection_id.to_string()),
                crate::JsonValue::String(status.to_string()),
                crate::JsonValue::String(data.to_string()),
            ],
        )?;
        Ok(())
    }

    /// GetUsageHistorySince returns usage history records since the cutoff timestamp.
    pub fn get_usage_history_since(&self, cutoff: &str) -> crate::Result<Vec<UsageHistoryRow>> {
        let result = self.db().query_params(
            USAGE_HISTORY_SINCE_QUERY,
            &[crate::JsonValue::String(cutoff.to_string())],
        )?;
        let mut res = Vec::new();
        for row in result.rows() {
            res.push(scan_usage_history_row(row)?);
        }
        Ok(res)
    }

    /// GetUsageHistoryBetween returns rows in (since, until].
    pub fn get_usage_history_between(
        &self,
        since: &str,
        until: &str,
    ) -> crate::Result<Vec<UsageHistoryRow>> {
        let result = self.db().query_params(
            USAGE_HISTORY_BETWEEN_QUERY,
            &[
                crate::JsonValue::String(since.to_string()),
                crate::JsonValue::String(until.to_string()),
            ],
        )?;
        let mut res = Vec::new();
        for row in result.rows() {
            res.push(scan_usage_history_row(row)?);
        }
        Ok(res)
    }

    /// GetRecentUsageHistory returns the latest N usage history records.
    pub fn get_recent_usage_history(&self, limit: i32) -> crate::Result<Vec<UsageHistoryRow>> {
        let result = self
            .db()
            .query_params(USAGE_HISTORY_RECENT_QUERY, &[crate::JsonValue::from(limit)])?;
        let mut res = Vec::new();
        for row in result.rows() {
            res.push(scan_usage_history_row(row)?);
        }
        Ok(res)
    }

    /// GetUsageDailyRecent returns the most recent daily usage records up to limit.
    pub fn get_usage_daily_recent(&self, limit: i32) -> crate::Result<Vec<String>> {
        let result = self.db().query_params(
            "SELECT data FROM usageDaily ORDER BY dateKey DESC LIMIT ?",
            &[crate::JsonValue::from(limit)],
        )?;
        let mut res = Vec::new();
        for row in result.rows() {
            if let GraphValue::Text(s) = &row[0] {
                res.push(s.to_string());
            }
        }
        Ok(res)
    }

    /// GetUsageDailyRange returns the most recent daily usage rows up to limit, newest first.
    pub fn get_usage_daily_range(&self, limit: i32) -> crate::Result<Vec<UsageDailyRow>> {
        let result = self.db().query_params(
            "SELECT dateKey, data FROM usageDaily ORDER BY dateKey DESC LIMIT ?",
            &[crate::JsonValue::from(limit)],
        )?;
        let mut res = Vec::new();
        for row in result.rows() {
            res.push(UsageDailyRow {
                date_key: match &row[0] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                data: match &row[1] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
            });
        }
        Ok(res)
    }

    /// GetUsageHistoryWatermark returns the timestamp of the newest usageHistory row.
    pub fn get_usage_history_watermark(&self) -> crate::Result<String> {
        let result = self
            .db()
            .query("SELECT COALESCE(MAX(timestamp), '') FROM usageHistory")?;
        if result.row_count() == 0 {
            return Ok(String::new());
        }
        let row = &result.rows().next().unwrap()[0];
        match row {
            GraphValue::Text(s) => Ok(s.to_string()),
            _ => Ok(String::new()),
        }
    }

    /// GetUsageHistoryChartSince returns the chart projection of the usage history since the cutoff.
    pub fn get_usage_history_chart_since(&self, cutoff: &str) -> crate::Result<Vec<UsageChartRow>> {
        let result = self.db().query_params(
            "SELECT timestamp, COALESCE(model, ''), COALESCE(promptTokens, 0), COALESCE(completionTokens, 0), COALESCE(cost, 0.0) FROM usageHistory WHERE timestamp >= ?",
            &[crate::JsonValue::String(cutoff.to_string())],
        )?;
        let mut res = Vec::new();
        for row in result.rows() {
            res.push(UsageChartRow {
                timestamp: match &row[0] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                model: match &row[1] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                prompt_tokens: match &row[2] {
                    GraphValue::Integer(n) => *n as i32,
                    GraphValue::Real(f) => *f as i32,
                    _ => 0,
                },
                completion_tokens: match &row[3] {
                    GraphValue::Integer(n) => *n as i32,
                    GraphValue::Real(f) => *f as i32,
                    _ => 0,
                },
                cost: match &row[4] {
                    GraphValue::Real(f) => *f,
                    GraphValue::Integer(n) => *n as f64,
                    _ => 0.0,
                },
            });
        }
        Ok(res)
    }

    /// GetUsageGroupByProviderSince aggregates usageHistory per provider since the cutoff.
    pub fn get_usage_group_by_provider_since(
        &self,
        since: &str,
    ) -> crate::Result<Vec<UsageGroupRow>> {
        let result = self.db().query_params(
            "SELECT COALESCE(provider, ''), '', COUNT(*) AS requests, SUM(CASE WHEN status NOT IN ('ok', 'success') THEN 1 ELSE 0 END) AS errors, COALESCE(SUM(promptTokens), 0) AS promptTokens, COALESCE(SUM(completionTokens), 0) AS completionTokens, COALESCE(SUM(cost), 0) AS cost, MAX(timestamp) AS lastUsed FROM usageHistory WHERE timestamp >= ? GROUP BY COALESCE(provider, '')",
            &[crate::JsonValue::String(since.to_string())],
        )?;
        let mut res = Vec::new();
        for row in result.rows() {
            res.push(UsageGroupRow {
                provider: match &row[0] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                model: String::new(),
                requests: match &row[2] {
                    GraphValue::Integer(n) => *n as i32,
                    _ => 0,
                },
                errors: match &row[3] {
                    GraphValue::Integer(n) => *n as i32,
                    _ => 0,
                },
                prompt_tokens: match &row[4] {
                    GraphValue::Integer(n) => *n as i32,
                    GraphValue::Real(f) => *f as i32,
                    _ => 0,
                },
                completion_tokens: match &row[5] {
                    GraphValue::Integer(n) => *n as i32,
                    GraphValue::Real(f) => *f as i32,
                    _ => 0,
                },
                cost: match &row[6] {
                    GraphValue::Real(f) => *f,
                    GraphValue::Integer(n) => *n as f64,
                    _ => 0.0,
                },
                last_used: match &row[7] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
            });
        }
        Ok(res)
    }

    /// GetUsageGroupByModelSince aggregates usageHistory per provider+model since the cutoff.
    pub fn get_usage_group_by_model_since(&self, since: &str) -> crate::Result<Vec<UsageGroupRow>> {
        let result = self.db().query_params(
            "SELECT COALESCE(provider, ''), COALESCE(model, ''), COUNT(*) AS requests, SUM(CASE WHEN status NOT IN ('ok', 'success') THEN 1 ELSE 0 END) AS errors, COALESCE(SUM(promptTokens), 0) AS promptTokens, COALESCE(SUM(completionTokens), 0) AS completionTokens, COALESCE(SUM(cost), 0) AS cost, MAX(timestamp) AS lastUsed FROM usageHistory WHERE timestamp >= ? GROUP BY COALESCE(provider, ''), COALESCE(model, '')",
            &[crate::JsonValue::String(since.to_string())],
        )?;
        let mut res = Vec::new();
        for row in result.rows() {
            res.push(UsageGroupRow {
                provider: match &row[0] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                model: match &row[1] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                requests: match &row[2] {
                    GraphValue::Integer(n) => *n as i32,
                    _ => 0,
                },
                errors: match &row[3] {
                    GraphValue::Integer(n) => *n as i32,
                    _ => 0,
                },
                prompt_tokens: match &row[4] {
                    GraphValue::Integer(n) => *n as i32,
                    GraphValue::Real(f) => *f as i32,
                    _ => 0,
                },
                completion_tokens: match &row[5] {
                    GraphValue::Integer(n) => *n as i32,
                    GraphValue::Real(f) => *f as i32,
                    _ => 0,
                },
                cost: match &row[6] {
                    GraphValue::Real(f) => *f,
                    GraphValue::Integer(n) => *n as f64,
                    _ => 0.0,
                },
                last_used: match &row[7] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
            });
        }
        Ok(res)
    }

    /// GetUsageGroupByClientKeySince aggregates usageHistory per client key since the cutoff.
    pub fn get_usage_group_by_client_key_since(
        &self,
        since: &str,
    ) -> crate::Result<Vec<UsageClientKeyRow>> {
        let result = self.db().query_params(
            "SELECT COALESCE(clientKey, ''), COUNT(*) AS requests, SUM(CASE WHEN status NOT IN ('ok', 'success') THEN 1 ELSE 0 END) AS errors, COALESCE(SUM(promptTokens), 0) AS promptTokens, COALESCE(SUM(completionTokens), 0) AS completionTokens, COALESCE(SUM(cost), 0) AS cost, MAX(timestamp) AS lastUsed, COALESCE(SUM(CASE WHEN json_valid(tokens) THEN CASE WHEN json_extract(tokens, '$.cached_tokens') IS NOT NULL THEN COALESCE(json_extract(tokens, '$.cached_tokens'), 0) WHEN json_extract(tokens, '$.cache_read_input_tokens') IS NOT NULL THEN COALESCE(json_extract(tokens, '$.cache_read_input_tokens'), 0) WHEN json_extract(tokens, '$.prompt_tokens_details.cached_tokens') IS NOT NULL THEN COALESCE(json_extract(tokens, '$.prompt_tokens_details.cached_tokens'), 0) WHEN json_extract(tokens, '$.input_tokens_details.cached_tokens') IS NOT NULL THEN COALESCE(json_extract(tokens, '$.input_tokens_details.cached_tokens'), 0) WHEN json_extract(tokens, '$.prompt_eval_cached_count') IS NOT NULL THEN COALESCE(json_extract(tokens, '$.prompt_eval_cached_count'), 0) ELSE 0 END ELSE 0 END), 0) FROM usageHistory WHERE timestamp >= ? GROUP BY COALESCE(clientKey, '')",
            &[crate::JsonValue::String(since.to_string())],
        )?;
        let mut res = Vec::new();
        for row in result.rows() {
            res.push(UsageClientKeyRow {
                client_key: match &row[0] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                requests: match &row[1] {
                    GraphValue::Integer(n) => *n as i32,
                    _ => 0,
                },
                errors: match &row[2] {
                    GraphValue::Integer(n) => *n as i32,
                    _ => 0,
                },
                prompt_tokens: match &row[3] {
                    GraphValue::Integer(n) => *n as i32,
                    GraphValue::Real(f) => *f as i32,
                    _ => 0,
                },
                completion_tokens: match &row[4] {
                    GraphValue::Integer(n) => *n as i32,
                    GraphValue::Real(f) => *f as i32,
                    _ => 0,
                },
                cost: match &row[5] {
                    GraphValue::Real(f) => *f,
                    GraphValue::Integer(n) => *n as f64,
                    _ => 0.0,
                },
                last_used: match &row[6] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                cached_tokens: match &row[7] {
                    GraphValue::Integer(n) => *n as i32,
                    GraphValue::Real(f) => *f as i32,
                    _ => 0,
                },
            });
        }
        Ok(res)
    }

    /// GetUsageTopModelSince returns the model that consumed the most tokens since the cutoff.
    pub fn get_usage_top_model_since(
        &self,
        since: &str,
    ) -> crate::Result<(String, String, i64, bool)> {
        let result = self.db().query_params(
            "SELECT COALESCE(provider, ''), COALESCE(model, ''), SUM(COALESCE(promptTokens, 0) + COALESCE(completionTokens, 0)) FROM usageHistory WHERE timestamp >= ? GROUP BY COALESCE(provider, ''), COALESCE(model, '') ORDER BY 3 DESC, 1, 2 LIMIT 1",
            &[crate::JsonValue::String(since.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok((String::new(), String::new(), 0, false));
        }
        let row = &result.rows().next().unwrap();
        Ok((
            match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            },
            match &row[2] {
                GraphValue::Integer(n) => *n,
                GraphValue::Real(f) => *f as i64,
                _ => 0,
            },
            true,
        ))
    }

    /// GetUsageCacheHitTotalsSince returns the cached and total input tokens of the window.
    pub fn get_usage_cache_hit_totals_since(&self, since: &str) -> crate::Result<(i64, i64)> {
        let result = self.db().query_params(
            "WITH raw AS (SELECT COALESCE(promptTokens, 0) AS prompt_column, CASE WHEN json_valid(tokens) THEN COALESCE(json_extract(tokens, '$.cached_tokens'), 0) ELSE 0 END AS cached_primary, CASE WHEN json_valid(tokens) THEN COALESCE(json_extract(tokens, '$.cache_read_input_tokens'), 0) ELSE 0 END AS cached_read, CASE WHEN json_valid(tokens) THEN COALESCE(json_extract(tokens, '$.cache_creation_input_tokens'), 0) ELSE 0 END AS creation, CASE WHEN json_valid(tokens) THEN COALESCE(json_extract(tokens, '$.prompt_tokens'), 0) ELSE 0 END AS prompt_json FROM usageHistory WHERE timestamp >= ?), resolved AS (SELECT CASE WHEN cached_primary != 0 THEN cached_primary ELSE cached_read END AS cached, CASE WHEN prompt_column != 0 THEN prompt_column ELSE prompt_json END AS prompt, creation FROM raw), counted AS (SELECT cached, prompt, creation FROM resolved WHERE cached > 0 AND prompt > 0 AND NOT (cached = prompt AND creation <= 0)) SELECT COALESCE(SUM(cached), 0), COALESCE(SUM(MAX(prompt, cached + creation)), 0) FROM counted",
            &[crate::JsonValue::String(since.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok((0, 0));
        }
        let row = &result.rows().next().unwrap();
        Ok((
            match &row[0] {
                GraphValue::Integer(n) => *n,
                GraphValue::Real(f) => *f as i64,
                _ => 0,
            },
            match &row[1] {
                GraphValue::Integer(n) => *n,
                GraphValue::Real(f) => *f as i64,
                _ => 0,
            },
        ))
    }

    /// GetRequestDetailPerf returns the latency observation of every request detail.
    pub fn get_request_detail_perf(&self) -> crate::Result<Vec<RequestDetailPerfRow>> {
        let result = self.db().query(
            "SELECT COALESCE(provider, ''), COALESCE(model, ''), CASE WHEN json_valid(data) THEN CAST(COALESCE(json_extract(data, '$.latency.ttft'), 0) AS INTEGER) ELSE 0 END, CASE WHEN json_valid(data) THEN CAST(COALESCE(json_extract(data, '$.latency.total'), 0) AS INTEGER) ELSE 0 END, CASE WHEN json_valid(data) THEN CAST(COALESCE(json_extract(data, '$.tokens.completion_tokens'), 0) AS INTEGER) ELSE 0 END, CASE WHEN json_valid(data) THEN CAST(COALESCE(json_extract(data, '$.tokens.output_tokens'), 0) AS INTEGER) ELSE 0 END FROM requestDetails",
        )?;
        let mut res = Vec::new();
        for row in result.rows() {
            res.push(RequestDetailPerfRow {
                provider: match &row[0] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                model: match &row[1] {
                    GraphValue::Text(s) => s.to_string(),
                    _ => String::new(),
                },
                ttft_ms: match &row[2] {
                    GraphValue::Integer(n) => *n,
                    _ => 0,
                },
                total_ms: match &row[3] {
                    GraphValue::Integer(n) => *n,
                    _ => 0,
                },
                completion_tokens: match &row[4] {
                    GraphValue::Integer(n) => *n,
                    _ => 0,
                },
                output_tokens: match &row[5] {
                    GraphValue::Integer(n) => *n,
                    _ => 0,
                },
            });
        }
        Ok(res)
    }

    /// GetModelLatency aggregates request details into mean latency per provider/model.
    pub fn get_model_latency(&self) -> crate::Result<Vec<ModelLatencyAgg>> {
        let rows = self.get_request_detail_perf()?;
        type Acc = (i64, i64, i64, i64); // total, count, ttft, ttft_count
        let mut by_key: HashMap<String, Acc> = HashMap::new();
        for row in &rows {
            if row.total_ms <= 0 {
                continue;
            }
            let k = format!("{}|{}", row.provider, row.model);
            let a = by_key.entry(k.clone()).or_insert((0, 0, 0, 0));
            a.0 += row.total_ms;
            a.1 += 1;
            if row.ttft_ms > 0 {
                a.2 += row.ttft_ms;
                a.3 += 1;
            }
        }
        let mut out = Vec::new();
        for (k, (total, count, ttft, ttft_count)) in by_key {
            let (provider, model) = k.split_once('|').unwrap_or((&k, ""));
            out.push(ModelLatencyAgg {
                provider: provider.to_string(),
                model: model.to_string(),
                ttft_ms: if ttft_count > 0 { ttft / ttft_count } else { 0 },
                total_ms: if count > 0 { total / count } else { 0 },
                samples: count,
            });
        }
        Ok(out)
    }

    /// GetModelTPSSince computes aggregate generation throughput per model since cutoff.
    pub fn get_model_tps_since(
        &self,
        _ctx: &(),
        since: &str,
    ) -> crate::Result<HashMap<String, f64>> {
        let mut query = String::from(
            "SELECT COALESCE(provider, ''), COALESCE(model, ''), CASE WHEN json_valid(data) THEN CAST(COALESCE(json_extract(data, '$.latency.ttft'), 0) AS INTEGER) ELSE 0 END, CASE WHEN json_valid(data) THEN CAST(COALESCE(json_extract(data, '$.latency.total'), 0) AS INTEGER) ELSE 0 END, CASE WHEN json_valid(data) THEN CAST(COALESCE(json_extract(data, '$.tokens.completion_tokens'), 0) AS INTEGER) ELSE 0 END, CASE WHEN json_valid(data) THEN CAST(COALESCE(json_extract(data, '$.tokens.output_tokens'), 0) AS INTEGER) ELSE 0 END FROM requestDetails WHERE (status = 'success' OR status = 'ok')",
        );
        let mut params: Vec<crate::JsonValue> = Vec::new();
        if !since.is_empty() {
            query += " AND timestamp >= ?";
            params.push(crate::JsonValue::String(since.to_string()));
        }
        let result = self.db().query_params(query.as_str(), &params)?;
        type Acc = (i64, i64); // tokens_sum, dur_ms_sum
        let mut by_key: HashMap<String, Acc> = HashMap::new();
        for row in result.rows() {
            let provider: String = match &row[0] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let model: String = match &row[1] {
                GraphValue::Text(s) => s.to_string(),
                _ => String::new(),
            };
            let _ttft_ms: i64 = match &row[2] {
                GraphValue::Integer(n) => *n,
                _ => 0,
            };
            let total_ms: i64 = match &row[3] {
                GraphValue::Integer(n) => *n,
                _ => 0,
            };
            let comp_tokens: i64 = match &row[4] {
                GraphValue::Integer(n) => *n,
                _ => 0,
            };
            let out_tokens: i64 = match &row[5] {
                GraphValue::Integer(n) => *n,
                _ => 0,
            };
            if total_ms <= 0 {
                continue;
            }
            let mut tokens = comp_tokens;
            if tokens <= 0 {
                tokens = out_tokens;
            }
            if tokens <= 0 {
                continue;
            }
            let mut duration = total_ms;
            let _ttft_ms: i64 = 0; // we didn't select ttft in this query
            if _ttft_ms > 0 && total_ms > _ttft_ms && total_ms - _ttft_ms >= 50 {
                duration = total_ms - _ttft_ms;
            }
            if duration > 0
                && (tokens as f64) / (duration as f64) * 1000.0 > 300.0
                && total_ms >= 50
            {
                duration = total_ms;
            }
            if duration <= 0 {
                continue;
            }
            let keys: Vec<String> = if provider.is_empty() {
                vec![model.clone()]
            } else {
                vec![model.clone(), format!("{} ({})", model, provider)]
            };
            for k in keys {
                let a = by_key.entry(k).or_insert((0, 0));
                a.0 += tokens;
                a.1 += duration;
            }
        }
        let mut res = HashMap::new();
        for (k, (tokens_sum, dur_ms_sum)) in by_key {
            if dur_ms_sum > 0 && tokens_sum > 0 {
                let tps =
                    ((tokens_sum as f64) / (dur_ms_sum as f64 / 1000.0) * 10.0).round() / 10.0;
                res.insert(k, tps);
            }
        }
        Ok(res)
    }

    /// GetRequestDetailByID returns the full stored payload for one request.
    pub fn get_request_detail_by_id(&self, id: &str) -> crate::Result<String> {
        if id.is_empty() {
            return Err(crate::Error::Db("get request detail: empty id".to_string()));
        }
        let result = self.db().query_params(
            "SELECT data FROM requestDetails WHERE id = ?",
            &[crate::JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Err(crate::Error::NotFound(format!(
                "request detail {id} not found"
            )));
        }
        let row = &result.rows().next().unwrap()[0];
        match row {
            GraphValue::Text(s) => Ok(s.to_string()),
            _ => Err(crate::Error::Db(format!(
                "request detail {id}: unexpected type"
            ))),
        }
    }

    /// GetRequestDetailsErrorCountSince returns the count of failed requests since cutoff.
    pub fn get_request_details_error_count_since(
        &self,
        _ctx: &(),
        since: &str,
    ) -> crate::Result<i32> {
        let result = self.db().query_params(
            "SELECT COUNT(*) FROM requestDetails WHERE status = 'error' AND timestamp >= ?",
            &[crate::JsonValue::String(since.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(0);
        }
        let row = &result.rows().next().unwrap()[0];
        Ok(match row {
            GraphValue::Integer(n) => *n as i32,
            GraphValue::Real(f) => *f as i32,
            _ => 0,
        })
    }
}

/// scan_usage_history_row fills a UsageHistoryRow from a row shaped like USAGE_HISTORY_COLUMNS.
fn scan_usage_history_row(row: &[GraphValue]) -> crate::Result<UsageHistoryRow> {
    let get_text = |i: usize| match &row[i] {
        GraphValue::Text(s) => s.to_string(),
        _ => String::new(),
    };
    let get_i32 = |i: usize| match &row[i] {
        GraphValue::Integer(n) => *n as i32,
        GraphValue::Real(f) => *f as i32,
        _ => 0,
    };
    let get_f64 = |i: usize| match &row[i] {
        GraphValue::Real(f) => *f,
        GraphValue::Integer(n) => *n as f64,
        _ => 0.0,
    };

    Ok(UsageHistoryRow {
        timestamp: get_text(0),
        provider: get_text(1),
        model: get_text(2),
        connection_id: get_text(3),
        api_key: get_text(4),
        endpoint: get_text(5),
        prompt_tokens: get_i32(6),
        completion_tokens: get_i32(7),
        cost: get_f64(8),
        status: get_text(9),
        tokens: get_text(10),
    })
}

/// UsageHistoryRow represents a record from the usageHistory table.
#[derive(Debug, Clone)]
pub struct UsageHistoryRow {
    pub timestamp: String,
    pub provider: String,
    pub model: String,
    pub connection_id: String,
    pub api_key: String,
    pub endpoint: String,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub cost: f64,
    pub status: String,
    pub tokens: String,
}

/// UsageDailyRow is one usageDaily row: the local date key plus its aggregate payload.
#[derive(Debug, Clone)]
pub struct UsageDailyRow {
    pub date_key: String,
    pub data: String,
}

/// UsageGroupRow is one provider (or provider+model) aggregate over a time window.
#[derive(Debug, Clone)]
pub struct UsageGroupRow {
    pub provider: String,
    pub model: String,
    pub requests: i32,
    pub errors: i32,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub cost: f64,
    pub last_used: String,
}

/// UsageClientKeyRow is one client-API-key aggregate over a time window.
#[derive(Debug, Clone)]
pub struct UsageClientKeyRow {
    pub client_key: String,
    pub requests: i32,
    pub errors: i32,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub cached_tokens: i32,
    pub cost: f64,
    pub last_used: String,
}

/// RequestDetailPerfRow is one latency observation from the requestDetails ring.
#[derive(Debug, Clone)]
pub struct RequestDetailPerfRow {
    pub provider: String,
    pub model: String,
    pub ttft_ms: i64,
    pub total_ms: i64,
    pub completion_tokens: i64,
    pub output_tokens: i64,
}

/// ModelLatencyAgg is one model's mean responsiveness over the retained window.
#[derive(Debug, Clone)]
pub struct ModelLatencyAgg {
    pub provider: String,
    pub model: String,
    pub ttft_ms: i64,
    pub total_ms: i64,
    pub samples: i64,
}

/// UsageChartRow is one usageHistory row as the chart needs it.
#[derive(Debug, Clone)]
pub struct UsageChartRow {
    pub timestamp: String,
    pub model: String,
    pub prompt_tokens: i32,
    pub completion_tokens: i32,
    pub cost: f64,
}

/// RequestDetailListRow is one row of the Details table.
#[derive(Debug, Clone)]
pub struct RequestDetailListRow {
    pub id: String,
    pub timestamp: String,
    pub provider: String,
    pub model: String,
    pub connection_id: String,
    pub status: String,
    pub latency_ttft: i64,
    pub latency_total: i64,
    pub tokens_json: String,
    pub account: String,
    pub cost: f64,
    pub combo: String,
    pub protocol: String,
    pub loop_warning: String,
}

fn now_utc_rfc3339() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    crate::repos::secs_to_rfc3339(secs, 0)
}

fn now_utc_iso() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    crate::repos::secs_to_rfc3339(secs, 0)
}

impl UsageGroupRow {
    /// Fold collapses model-level group rows into provider-level rows.
    pub fn fold(rows: &[UsageGroupRow]) -> Vec<UsageGroupRow> {
        let mut index: HashMap<String, usize> = HashMap::with_capacity(rows.len());
        let mut out: Vec<UsageGroupRow> = Vec::with_capacity(rows.len());
        for row in rows {
            match index.get(&row.provider) {
                Some(&i) => {
                    let agg = &mut out[i];
                    agg.requests += row.requests;
                    agg.errors += row.errors;
                    agg.prompt_tokens += row.prompt_tokens;
                    agg.completion_tokens += row.completion_tokens;
                    agg.cost += row.cost;
                    if row.last_used > agg.last_used {
                        agg.last_used = row.last_used.clone();
                    }
                }
                None => {
                    index.insert(row.provider.clone(), out.len());
                    out.push(row.clone());
                }
            }
        }
        out
    }

    /// TopByTokens returns the row that consumed the most tokens.
    pub fn top_by_tokens(rows: &[UsageGroupRow]) -> Option<(String, String, i64)> {
        let mut best: Option<(String, String, i64)> = None;
        for row in rows {
            let total = row.prompt_tokens as i64 + row.completion_tokens as i64;
            let replace = match &best {
                None => true,
                Some((_, _, tokens)) => {
                    total > *tokens
                        || (total == *tokens
                            && (row.provider < best.as_ref().unwrap().0
                                || (row.provider == best.as_ref().unwrap().0
                                    && row.model < best.as_ref().unwrap().1)))
                }
            };
            if replace {
                best = Some((row.provider.clone(), row.model.clone(), total));
            }
        }
        best
    }
}
