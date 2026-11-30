//! The Rust port of `internal/db`.
//! SQLite database layer for the 9router gateway.
//!
//! Uses graphitesql (pure-Rust SQLite, no C compiler) for storage. The
//! database file format is identical to the Go implementation, so both
//! binaries can read/write ~/.9router/db/data.sqlite side-by-side.

use graphitesql::{
    Connection as GConnection, QueryResult as GQueryResult, Value as GValue, exec::eval::Params,
};
pub use serde_json::Value as JsonValue;
use std::path::Path;

// ---------------------------------------------------------------------------
// Error types
// ---------------------------------------------------------------------------

/// Database error type.
#[derive(Debug)]
pub enum Error {
    Db(String),
    Serialization(String),
    NotFound(String),
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Db(s) => write!(f, "database error: {}", s),
            Error::Serialization(s) => write!(f, "serialization error: {}", s),
            Error::NotFound(s) => write!(f, "not found: {}", s),
            Error::Io(e) => write!(f, "io error: {}", e),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// Result type for database operations.
pub type Result<T> = std::result::Result<T, Error>;

// ---------------------------------------------------------------------------
// Table definition
// ---------------------------------------------------------------------------

/// Table definition mirrors one entry of the upstream schema.
/// Column definitions are kept verbatim so a Go-bootstrapped database
/// stays readable/writable by the upstream Next.js application and vice versa.
#[derive(Debug, Clone)]
pub struct TableDef {
    pub name: String,
    pub columns: Vec<(String, String)>, // {name, definition}
    pub primary_key: String,            // extra table-level constraint
    pub indexes: Vec<String>,
}

/// Schema declaration: the upstream core tables in dependency-free order.
/// Additive-only: never drops, renames, or retypes anything.
pub fn schema() -> Vec<TableDef> {
    vec![
        TableDef {
            name: "settings".to_string(),
            columns: vec![
                ("id".to_string(), "INTEGER PRIMARY KEY CHECK (id = 1)".to_string()),
                ("data".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![],
        },
        TableDef {
            name: "_meta".to_string(),
            columns: vec![
                ("key".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("value".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![],
        },
        TableDef {
            name: "providerConnections".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("provider".to_string(), "TEXT NOT NULL".to_string()),
                ("authType".to_string(), "TEXT NOT NULL".to_string()),
                ("name".to_string(), "TEXT".to_string()),
                ("email".to_string(), "TEXT".to_string()),
                ("priority".to_string(), "INTEGER".to_string()),
                ("isActive".to_string(), "INTEGER DEFAULT 1".to_string()),
                ("data".to_string(), "TEXT NOT NULL".to_string()),
                ("createdAt".to_string(), "TEXT NOT NULL".to_string()),
                ("updatedAt".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_pc_provider ON providerConnections(provider)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_pc_provider_active ON providerConnections(provider, isActive)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_pc_priority ON providerConnections(provider, priority)".to_string(),
            ],
        },
        TableDef {
            name: "providerNodes".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("type".to_string(), "TEXT".to_string()),
                ("name".to_string(), "TEXT".to_string()),
                ("data".to_string(), "TEXT NOT NULL".to_string()),
                ("createdAt".to_string(), "TEXT NOT NULL".to_string()),
                ("updatedAt".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_pn_type ON providerNodes(type)".to_string(),
            ],
        },
        TableDef {
            name: "proxyPools".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("isActive".to_string(), "INTEGER DEFAULT 1".to_string()),
                ("testStatus".to_string(), "TEXT".to_string()),
                ("data".to_string(), "TEXT NOT NULL".to_string()),
                ("createdAt".to_string(), "TEXT NOT NULL".to_string()),
                ("updatedAt".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_pp_active ON proxyPools(isActive)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_pp_status ON proxyPools(testStatus)".to_string(),
            ],
        },
        TableDef {
            name: "kv".to_string(),
            columns: vec![
                ("scope".to_string(), "TEXT NOT NULL".to_string()),
                ("key".to_string(), "TEXT NOT NULL".to_string()),
                ("value".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: "PRIMARY KEY (scope, key)".to_string(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_kv_scope ON kv(scope)".to_string(),
            ],
        },
        TableDef {
            name: "apiKeys".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("key".to_string(), "TEXT UNIQUE NOT NULL".to_string()),
                ("name".to_string(), "TEXT".to_string()),
                ("machineId".to_string(), "TEXT".to_string()),
                ("isActive".to_string(), "INTEGER DEFAULT 1".to_string()),
                ("createdAt".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_ak_key ON apiKeys(key)".to_string(),
            ],
        },
        TableDef {
            name: "combos".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("name".to_string(), "TEXT UNIQUE NOT NULL".to_string()),
                ("kind".to_string(), "TEXT".to_string()),
                ("models".to_string(), "TEXT NOT NULL".to_string()),
                ("createdAt".to_string(), "TEXT NOT NULL".to_string()),
                ("updatedAt".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_combo_name ON combos(name)".to_string(),
            ],
        },
        TableDef {
            name: "usageHistory".to_string(),
            columns: vec![
                ("id".to_string(), "INTEGER PRIMARY KEY AUTOINCREMENT".to_string()),
                ("timestamp".to_string(), "TEXT NOT NULL".to_string()),
                ("provider".to_string(), "TEXT".to_string()),
                ("model".to_string(), "TEXT".to_string()),
                ("connectionId".to_string(), "TEXT".to_string()),
                ("apiKey".to_string(), "TEXT".to_string()),
                ("endpoint".to_string(), "TEXT".to_string()),
                ("promptTokens".to_string(), "INTEGER DEFAULT 0".to_string()),
                ("completionTokens".to_string(), "INTEGER DEFAULT 0".to_string()),
                ("cost".to_string(), "REAL DEFAULT 0".to_string()),
                ("status".to_string(), "TEXT".to_string()),
                ("tokens".to_string(), "TEXT".to_string()),
                ("meta".to_string(), "TEXT".to_string()),
                ("clientKey".to_string(), "TEXT DEFAULT ''".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_uh_ts ON usageHistory(timestamp DESC)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_uh_model ON usageHistory(model)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_uh_conn ON usageHistory(connectionId)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_uh_ts_prov ON usageHistory(timestamp DESC, provider)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_uh_ts_model ON usageHistory(timestamp DESC, model)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_uh_apikey_tok ON usageHistory(apiKey, id, promptTokens, completionTokens)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_uh_clientkey_tok ON usageHistory(clientKey, id, promptTokens, completionTokens)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_uh_prov_tok ON usageHistory(provider, id, promptTokens, completionTokens)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_uh_analytics ON usageHistory(timestamp, provider, model, status, promptTokens, completionTokens, cost)".to_string(),
            ],
        },
        TableDef {
            name: "upstream_leases".to_string(),
            columns: vec![
                ("scope".to_string(), "TEXT NOT NULL".to_string()),
                ("key".to_string(), "TEXT NOT NULL".to_string()),
                ("value".to_string(), "TEXT NOT NULL".to_string()),
                ("expires_at".to_string(), "TEXT NOT NULL".to_string()),
                ("updated_at".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: "PRIMARY KEY (scope, key)".to_string(),
            indexes: vec![],
        },
        TableDef {
            name: "files".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("filename".to_string(), "TEXT NOT NULL".to_string()),
                ("bytes".to_string(), "INTEGER NOT NULL".to_string()),
                ("purpose".to_string(), "TEXT NOT NULL".to_string()),
                ("created_at".to_string(), "INTEGER NOT NULL".to_string()),
                ("content".to_string(), "BLOB NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_files_purpose ON files(purpose)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_files_created ON files(created_at DESC)".to_string(),
            ],
        },
        TableDef {
            name: "plans".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("tenant_id".to_string(), "TEXT NOT NULL DEFAULT 'default'".to_string()),
                ("name".to_string(), "TEXT NOT NULL".to_string()),
                ("description".to_string(), "TEXT DEFAULT ''".to_string()),
                ("limit_micros".to_string(), "INTEGER NOT NULL DEFAULT 0".to_string()),
                ("limit_tokens".to_string(), "INTEGER NOT NULL DEFAULT 0".to_string()),
                ("rpm_limit".to_string(), "INTEGER NOT NULL DEFAULT 0".to_string()),
                ("tpm_limit".to_string(), "INTEGER NOT NULL DEFAULT 0".to_string()),
                ("concurrency_limit".to_string(), "INTEGER NOT NULL DEFAULT 0".to_string()),
                ("period".to_string(), "TEXT NOT NULL DEFAULT 'monthly'".to_string()),
                ("alert_pct".to_string(), "INTEGER NOT NULL DEFAULT 80".to_string()),
                ("hard_cutoff".to_string(), "INTEGER NOT NULL DEFAULT 1".to_string()),
                ("allowed_models".to_string(), "TEXT DEFAULT ''".to_string()),
                ("created_at".to_string(), "TEXT NOT NULL".to_string()),
                ("updated_at".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_plans_tenant ON plans(tenant_id)".to_string(),
            ],
        },
        TableDef {
            name: "api_key_model_access".to_string(),
            columns: vec![
                ("api_key_id".to_string(), "TEXT NOT NULL".to_string()),
                ("model".to_string(), "TEXT NOT NULL".to_string()),
                ("created_at".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: "PRIMARY KEY (api_key_id, model)".to_string(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_akma_key ON api_key_model_access(api_key_id)".to_string(),
            ],
        },
        TableDef {
            name: "guardrail_policies".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("tenant_id".to_string(), "TEXT NOT NULL DEFAULT 'default'".to_string()),
                ("scope".to_string(), "TEXT NOT NULL".to_string()),
                ("scope_id".to_string(), "TEXT NOT NULL DEFAULT ''".to_string()),
                ("name".to_string(), "TEXT NOT NULL".to_string()),
                ("enabled".to_string(), "INTEGER NOT NULL DEFAULT 1".to_string()),
                ("config".to_string(), "TEXT NOT NULL DEFAULT '{}'".to_string()),
                ("created_at".to_string(), "TEXT NOT NULL".to_string()),
                ("updated_at".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE UNIQUE INDEX IF NOT EXISTS idx_grp_scope ON guardrail_policies(tenant_id, scope, scope_id)".to_string(),
            ],
        },
        TableDef {
            name: "guardrail_logs".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("tenant_id".to_string(), "TEXT NOT NULL".to_string()),
                ("request_id".to_string(), "TEXT DEFAULT ''".to_string()),
                ("api_key_id".to_string(), "TEXT DEFAULT ''".to_string()),
                ("provider".to_string(), "TEXT DEFAULT ''".to_string()),
                ("model".to_string(), "TEXT DEFAULT ''".to_string()),
                ("chain_id".to_string(), "TEXT DEFAULT ''".to_string()),
                ("detector".to_string(), "TEXT NOT NULL".to_string()),
                ("direction".to_string(), "TEXT NOT NULL".to_string()),
                ("action".to_string(), "TEXT NOT NULL".to_string()),
                ("severity".to_string(), "TEXT DEFAULT ''".to_string()),
                ("reason".to_string(), "TEXT DEFAULT ''".to_string()),
                ("findings".to_string(), "TEXT DEFAULT '[]'".to_string()),
                ("created_at".to_string(), "TEXT NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_grl_ts ON guardrail_logs(created_at DESC)".to_string(),
            ],
        },
        TableDef {
            name: "compressionAnalytics".to_string(),
            columns: vec![
                ("timestamp".to_string(), "TEXT NOT NULL".to_string()),
                ("provider".to_string(), "TEXT NOT NULL".to_string()),
                ("model".to_string(), "TEXT NOT NULL".to_string()),
                ("mode".to_string(), "TEXT NOT NULL".to_string()),
                ("originalTokens".to_string(), "INTEGER NOT NULL".to_string()),
                ("compressedTokens".to_string(), "INTEGER NOT NULL".to_string()),
                ("tokensSaved".to_string(), "INTEGER NOT NULL".to_string()),
                ("durationMs".to_string(), "INTEGER NOT NULL DEFAULT 0".to_string()),
                ("requestId".to_string(), "TEXT".to_string()),
                ("actualPromptTokens".to_string(), "INTEGER DEFAULT 0".to_string()),
                ("actualCompletionTokens".to_string(), "INTEGER DEFAULT 0".to_string()),
                ("actualTotalTokens".to_string(), "INTEGER DEFAULT 0".to_string()),
                ("actualCacheReadTokens".to_string(), "INTEGER DEFAULT 0".to_string()),
                ("actualCacheWriteTokens".to_string(), "INTEGER DEFAULT 0".to_string()),
                ("estimatedUsdSaved".to_string(), "REAL DEFAULT 0".to_string()),
                ("skipReason".to_string(), "TEXT".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_ca_ts ON compressionAnalytics(timestamp DESC)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_ca_provider ON compressionAnalytics(provider)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_ca_model ON compressionAnalytics(model)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_ca_mode ON compressionAnalytics(mode)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_ca_req ON compressionAnalytics(requestId)".to_string(),
            ],
        },
        TableDef {
            name: "audit_log".to_string(),
            columns: vec![
                ("id".to_string(), "TEXT PRIMARY KEY".to_string()),
                ("tenant_id".to_string(), "TEXT NOT NULL".to_string()),
                ("actor".to_string(), "TEXT NOT NULL".to_string()),
                ("actor_type".to_string(), "TEXT NOT NULL".to_string()),
                ("action".to_string(), "TEXT NOT NULL".to_string()),
                ("target".to_string(), "TEXT NOT NULL".to_string()),
                ("resource_type".to_string(), "TEXT NOT NULL".to_string()),
                ("outcome".to_string(), "TEXT NOT NULL".to_string()),
                ("severity".to_string(), "TEXT NOT NULL".to_string()),
                ("client_ip".to_string(), "TEXT NOT NULL".to_string()),
                ("user_agent".to_string(), "TEXT NOT NULL".to_string()),
                ("http_method".to_string(), "TEXT NOT NULL".to_string()),
                ("http_route".to_string(), "TEXT NOT NULL".to_string()),
                ("status_code".to_string(), "INTEGER NOT NULL".to_string()),
                ("request_id".to_string(), "TEXT NOT NULL".to_string()),
                ("trace_id".to_string(), "TEXT NOT NULL".to_string()),
                ("span_id".to_string(), "TEXT NOT NULL".to_string()),
                ("detail".to_string(), "TEXT NOT NULL".to_string()),
                ("chain_id".to_string(), "TEXT NOT NULL".to_string()),
                ("chain_seq".to_string(), "INTEGER NOT NULL".to_string()),
                ("prev_hash".to_string(), "TEXT NOT NULL".to_string()),
                ("hash".to_string(), "TEXT NOT NULL".to_string()),
                ("created_at".to_string(), "INTEGER NOT NULL".to_string()),
            ],
            primary_key: String::new(),
            indexes: vec![
                "CREATE INDEX IF NOT EXISTS idx_audit_tenant_action_time ON audit_log(tenant_id, action, created_at)".to_string(),
                "CREATE INDEX IF NOT EXISTS idx_audit_chain_seq ON audit_log(chain_id, chain_seq)".to_string(),
            ],
        },
    ]
}

// ---------------------------------------------------------------------------
// Connection / Database
// ---------------------------------------------------------------------------

/// A database connection wrapping graphitesql::Connection.
/// graphitesql::Connection is !Send, so we wrap it in Mutex for
/// safe sharing across threads.
pub struct Database {
    inner: std::sync::Mutex<GConnection>,
}

impl Database {
    /// Open an existing database file for reading and writing.
    pub fn open(path: &Path) -> Result<Self> {
        let conn =
            GConnection::open(path.to_str().unwrap_or("")).map_err(|e| Error::Db(e.to_string()))?;
        Ok(Database {
            inner: std::sync::Mutex::new(conn),
        })
    }

    /// Open an existing database file read-only.
    pub fn open_readonly(path: &Path) -> Result<Self> {
        let conn = GConnection::open_readonly(path.to_str().unwrap_or(""))
            .map_err(|e| Error::Db(e.to_string()))?;
        Ok(Database {
            inner: std::sync::Mutex::new(conn),
        })
    }

    /// Create a new, empty database file.
    pub fn create(path: &Path) -> Result<Self> {
        let conn = GConnection::create(path.to_str().unwrap_or(""))
            .map_err(|e| Error::Db(e.to_string()))?;
        Ok(Database {
            inner: std::sync::Mutex::new(conn),
        })
    }

    /// Open an in-memory database.
    pub fn open_memory() -> Result<Self> {
        let conn = GConnection::open_memory().map_err(|e| Error::Db(e.to_string()))?;
        Ok(Database {
            inner: std::sync::Mutex::new(conn),
        })
    }

    /// Execute a single non-SELECT statement.
    pub fn execute(&self, sql: &str) -> Result<usize> {
        let mut conn = self.inner.lock().map_err(|e| Error::Db(e.to_string()))?;
        conn.execute(sql).map_err(|e| Error::Db(e.to_string()))
    }

    /// Execute a batch of semicolon-separated statements.
    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        let mut conn = self.inner.lock().map_err(|e| Error::Db(e.to_string()))?;
        conn.execute_batch(sql)
            .map_err(|e| Error::Db(e.to_string()))
    }

    /// Execute a SELECT query and return all rows.
    pub fn query(&self, sql: &str) -> Result<QueryResult> {
        let conn = self.inner.lock().map_err(|e| Error::Db(e.to_string()))?;
        let result = conn.query(sql).map_err(|e| Error::Db(e.to_string()))?;
        Ok(QueryResult { inner: result })
    }

    /// Execute a parameterized SELECT query.
    pub fn query_params(&self, sql: &str, params: &[JsonValue]) -> Result<QueryResult> {
        let conn = self.inner.lock().map_err(|e| Error::Db(e.to_string()))?;
        let gp = params_to_graphitesql(params);
        let result = conn
            .query_params(sql, &gp)
            .map_err(|e| Error::Db(e.to_string()))?;
        Ok(QueryResult { inner: result })
    }

    /// Execute a parameterized non-SELECT statement.
    pub fn execute_params(&self, sql: &str, params: &[JsonValue]) -> Result<usize> {
        let mut conn = self.inner.lock().map_err(|e| Error::Db(e.to_string()))?;
        let gp = params_to_graphitesql(params);
        conn.execute_params(sql, &gp)
            .map_err(|e| Error::Db(e.to_string()))
    }

    /// Get the last insert rowid.
    pub fn last_insert_rowid(&self) -> i64 {
        let conn = self
            .inner
            .lock()
            .map_err(|e| Error::Db(e.to_string()))
            .unwrap();
        conn.last_insert_rowid()
    }

    /// Get the number of rows affected by the last statement.
    pub fn changes(&self) -> i64 {
        let conn = self
            .inner
            .lock()
            .map_err(|e| Error::Db(e.to_string()))
            .unwrap();
        conn.changes()
    }

    /// Serialize the entire database to a byte vector.
    pub fn serialize(&self) -> Result<Vec<u8>> {
        let conn = self.inner.lock().map_err(|e| Error::Db(e.to_string()))?;
        conn.serialize().map_err(|e| Error::Db(e.to_string()))
    }

    /// Restore the database from a serialized image.
    pub fn restore_from(&mut self, bytes: &[u8]) -> Result<()> {
        let mut conn = self.inner.lock().map_err(|e| Error::Db(e.to_string()))?;
        conn.restore_from(bytes)
            .map_err(|e| Error::Db(e.to_string()))
    }
}

/// Query result wrapper.
#[derive(Debug, Clone)]
pub struct QueryResult {
    pub inner: GQueryResult,
}

impl QueryResult {
    /// Column labels.
    pub fn labels(&self) -> Vec<String> {
        self.inner.columns.clone()
    }

    /// Number of rows.
    pub fn row_count(&self) -> usize {
        self.inner.rows.len()
    }

    /// Iterate over rows.
    pub fn rows(&self) -> std::slice::Iter<'_, Vec<GValue>> {
        self.inner.rows.iter()
    }
}

/// Convert JSON values to graphitesql values.
fn params_to_graphitesql(params: &[JsonValue]) -> Params {
    let mut positional = Vec::with_capacity(params.len());
    for v in params {
        positional.push(json_to_graphitesql(v));
    }
    Params {
        positional,
        named: vec![],
    }
}

fn json_to_graphitesql(v: &JsonValue) -> GValue {
    match v {
        JsonValue::Null => GValue::Null,
        JsonValue::Bool(b) => GValue::Integer(if *b { 1 } else { 0 }),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                GValue::Integer(i)
            } else if let Some(f) = n.as_f64() {
                GValue::Real(f)
            } else {
                GValue::Null
            }
        }
        JsonValue::String(s) => GValue::Text(s.clone().into()),
        JsonValue::Array(_) | JsonValue::Object(_) => {
            GValue::Text(serde_json::to_string(v).unwrap_or_default().into())
        }
    }
}

// ---------------------------------------------------------------------------
// Core schema
// ---------------------------------------------------------------------------

/// Ensure the core schema exists in the database. Additive-only: never drops,
/// renames, or retypes anything. Also backfills Go-only additive columns
/// (lastUsedAt, consecutiveUseCount, sealed columns, rate limits, budget
/// columns, etc.) that the core schema does not declare but the runtime
/// queries depend on.
pub fn ensure_core_schema(db: &Database) -> Result<()> {
    for table in schema() {
        let cols: Vec<String> = table
            .columns
            .iter()
            .map(|(name, def)| format!("{} {}", name, def))
            .collect();
        let pk = if !table.primary_key.is_empty() {
            format!(", {}", table.primary_key)
        } else {
            String::new()
        };
        let sql = format!(
            "CREATE TABLE IF NOT EXISTS {} ({}{})",
            table.name,
            cols.join(", "),
            pk
        );
        db.execute(&sql)?;
        for idx in &table.indexes {
            db.execute(idx)?;
        }
    }
    // Backfill Go-only additive columns. SQLite forbids PRIMARY KEY / UNIQUE
    // inside ADD COLUMN, so those fragments are stripped — they only take
    // effect at CREATE TABLE time on fresh databases.
    for (table, column, definition) in &go_only_columns() {
        let safe = strip_column_constraints(definition.clone());
        if safe.is_empty() {
            continue;
        }
        // Check if column already exists via PRAGMA table_info
        let result = db.query(&format!("PRAGMA table_info({table})"))?;
        let exists = result.rows().any(|row| {
            if let GraphValue::Text(name) = &row[1] {
                name.as_str() == column.as_str()
            } else {
                false
            }
        });
        if !exists {
            db.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {safe}"))?;
        }
    }
    Ok(())
}

/// Go-only additive columns the Go runtime writes that upstream schema.js
/// does not declare. Added idempotently; upstream ignores them.
///
/// Format: (table, column, definition)
fn go_only_columns() -> Vec<(String, String, String)> {
    vec![
        // providerConnections round-robin bookkeeping
        (
            "providerConnections".to_string(),
            "lastUsedAt".to_string(),
            "TEXT".to_string(),
        ),
        (
            "providerConnections".to_string(),
            "consecutiveUseCount".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        // F-5 Credential Vault: sealed credential columns
        (
            "providerConnections".to_string(),
            "secretWrappedDEK".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "providerConnections".to_string(),
            "secretCiphertext".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "providerConnections".to_string(),
            "tokenWrappedDEK".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "providerConnections".to_string(),
            "tokenCiphertext".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "providerConnections".to_string(),
            "refreshWrappedDEK".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "providerConnections".to_string(),
            "refreshCiphertext".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        // F-1 Rate Limiting per-key
        (
            "apiKeys".to_string(),
            "rateLimitRPM".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "rateLimitTPM".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "rateLimitConcurrency".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        // F-1b Budget & queue
        (
            "apiKeys".to_string(),
            "tokenQuota".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "queueTimeoutMs".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        // Per-key context ceiling
        (
            "apiKeys".to_string(),
            "contextLimit".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        // F-6 Argon2id key hashing
        (
            "apiKeys".to_string(),
            "keyHash".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "lookupHash".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "keyDisplay".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        // F-14 Time-limit keys + resale metadata
        (
            "apiKeys".to_string(),
            "expiresAt".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "lastUsedAt".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "usedCount".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "metadata".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        // #365 Resettable token budget
        (
            "apiKeys".to_string(),
            "quotaResetId".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        // #365 Client attribution
        (
            "usageHistory".to_string(),
            "clientKey".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        // F-3 Plans
        (
            "apiKeys".to_string(),
            "planId".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        // F-2 Budget enforcement
        (
            "apiKeys".to_string(),
            "limitMicros".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "limitTokens".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "budgetPeriod".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "alertPct".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "apiKeys".to_string(),
            "hardCutoff".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        // Per-custom-provider capacity limits
        (
            "providerNodes".to_string(),
            "rpmLimit".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "providerNodes".to_string(),
            "tpmLimit".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "providerNodes".to_string(),
            "concurrencyLimit".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "providerNodes".to_string(),
            "tokenQuota".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "providerNodes".to_string(),
            "queueTimeoutMs".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "providerNodes".to_string(),
            "quotaResetId".to_string(),
            "INTEGER DEFAULT 0".to_string(),
        ),
        (
            "providerNodes".to_string(),
            "contractExpiresAt".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
        // Smart select combo match rules
        (
            "combos".to_string(),
            "matchRules".to_string(),
            "TEXT DEFAULT '[]'".to_string(),
        ),
        // Custom system prompt per combo
        (
            "combos".to_string(),
            "customPrompt".to_string(),
            "TEXT DEFAULT ''".to_string(),
        ),
    ]
}

/// Strip PRIMARY KEY / UNIQUE / AUTOINCREMENT fragments that SQLite forbids
/// inside ADD COLUMN. They only take effect at CREATE TABLE time.
fn strip_column_constraints(definition: String) -> String {
    let mut safe = definition;
    for frag in ["PRIMARY KEY AUTOINCREMENT", "PRIMARY KEY", "UNIQUE"] {
        safe = safe.replace(frag, "");
    }
    safe = safe.trim().to_string();
    // Collapse multiple spaces
    safe = safe.split_whitespace().collect::<Vec<_>>().join(" ");
    safe
}

// ---------------------------------------------------------------------------
// Re-exports for convenience
// ---------------------------------------------------------------------------

pub use graphitesql::{Error as GraphError, Value as GraphValue};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_open_and_schema() {
        let db = Database::open_memory().unwrap();
        ensure_core_schema(&db).unwrap();

        // Verify tables were created
        let result = db
            .query("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
            .unwrap();
        let mut table_names: Vec<String> = result
            .rows()
            .map(|row| match &row[0] {
                GValue::Text(s) => s.to_string(),
                _ => String::new(),
            })
            .collect();
        table_names.sort();
        assert!(table_names.contains(&"settings".to_string()));
        assert!(table_names.contains(&"_meta".to_string()));
        assert!(table_names.contains(&"providerConnections".to_string()));
        assert!(table_names.contains(&"providerNodes".to_string()));
        assert!(table_names.contains(&"proxyPools".to_string()));
    }

    #[test]
    fn test_insert_and_query() {
        let db = Database::open_memory().unwrap();
        ensure_core_schema(&db).unwrap();

        db.execute("INSERT INTO settings (id, data) VALUES (1, '{\"key\":\"value\"}')")
            .unwrap();

        let result = db.query("SELECT data FROM settings WHERE id = 1").unwrap();
        assert_eq!(result.row_count(), 1);
        let mut rows = result.rows();
        let row = rows.next().unwrap();
        let val = match &row[0] {
            GValue::Text(s) => s.to_string(),
            _ => panic!("expected text"),
        };
        assert_eq!(val, r#"{"key":"value"}"#);
    }

    #[test]
    fn test_last_insert_rowid() {
        let db = Database::open_memory().unwrap();
        ensure_core_schema(&db).unwrap();

        db.execute("INSERT INTO settings (id, data) VALUES (1, 'test')")
            .unwrap();
        assert_eq!(db.last_insert_rowid(), 1);
    }

    #[test]
    fn test_schema_structure() {
        let schema = schema();
        assert!(!schema.is_empty());
        let settings = schema.iter().find(|t| t.name == "settings").unwrap();
        assert_eq!(settings.columns.len(), 2);
        assert_eq!(settings.columns[0].0, "id");
    }

    #[test]
    fn test_params_conversion() {
        let params = vec![
            JsonValue::from(42i64),
            JsonValue::String("hello".to_string()),
            JsonValue::Null,
        ];
        let gp = params_to_graphitesql(&params);
        assert_eq!(gp.positional.len(), 3);
        match &gp.positional[0] {
            GValue::Integer(42) => {}
            _ => panic!("expected Integer(42)"),
        }
        match &gp.positional[1] {
            GValue::Text(s) if s == "hello" => {}
            _ => panic!("expected Text(\"hello\")"),
        }
        match &gp.positional[2] {
            GValue::Null => {}
            _ => panic!("expected Null"),
        }
    }
}
