//! The Rust port of `internal/dbtest`.
//!
//! Returns the SQL schema statements used by 9router-go tests.
//! Matches the canonical schema shared with the Next.js dashboard.

/// SchemaStatements returns all CREATE TABLE statements used by 9router-go tests.
pub fn schema_statements() -> Result<Vec<String>, String> {
    Ok(vec![
        "CREATE TABLE apiKeys (\
            id TEXT PRIMARY KEY,\
            key TEXT UNIQUE NOT NULL,\
            name TEXT,\
            machineId TEXT,\
            isActive INTEGER DEFAULT 1,\
            createdAt TEXT NOT NULL\
        )".to_string(),
        "CREATE TABLE providerConnections (\
            id TEXT PRIMARY KEY,\
            provider TEXT NOT NULL,\
            authType TEXT NOT NULL,\
            name TEXT,\
            email TEXT,\
            priority INTEGER,\
            isActive INTEGER DEFAULT 1,\
            data TEXT NOT NULL,\
            createdAt TEXT NOT NULL,\
            updatedAt TEXT NOT NULL\
        )".to_string(),
        "CREATE TABLE kv (\
            scope TEXT NOT NULL,\
            key TEXT NOT NULL,\
            value TEXT NOT NULL,\
            PRIMARY KEY (scope, key)\
        )".to_string(),
        "CREATE TABLE combos (\
            id TEXT PRIMARY KEY,\
            name TEXT UNIQUE NOT NULL,\
            kind TEXT,\
            models TEXT NOT NULL,\
            createdAt TEXT NOT NULL,\
            updatedAt TEXT NOT NULL\
        )".to_string(),
        "CREATE TABLE settings (\
            id INTEGER PRIMARY KEY CHECK (id = 1),\
            data TEXT NOT NULL\
        )".to_string(),
        "CREATE TABLE providerNodes (\
            id TEXT PRIMARY KEY,\
            type TEXT,\
            name TEXT,\
            data TEXT NOT NULL,\
            createdAt TEXT NOT NULL,\
            updatedAt TEXT NOT NULL\
        )".to_string(),
        "CREATE TABLE IF NOT EXISTS usageHistory (\
            id INTEGER PRIMARY KEY AUTOINCREMENT,\
            timestamp TEXT,\
            provider TEXT,\
            model TEXT,\
            connectionId TEXT,\
            apiKey TEXT,\
            endpoint TEXT,\
            promptTokens INTEGER,\
            completionTokens INTEGER,\
            cost REAL,\
            status TEXT,\
            tokens TEXT,\
            meta TEXT\
        )".to_string(),
        "CREATE TABLE IF NOT EXISTS usageDaily (\
            dateKey TEXT PRIMARY KEY,\
            data TEXT NOT NULL\
        )".to_string(),
        "CREATE TABLE IF NOT EXISTS requestDetails (\
            id TEXT PRIMARY KEY,\
            timestamp TEXT,\
            provider TEXT,\
            model TEXT,\
            connectionId TEXT,\
            status TEXT,\
            data TEXT\
        )".to_string(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_schema_statements() {
        let stmts = schema_statements().expect("SchemaStatements");
        assert_eq!(stmts.len(), 9);
        // apiKeys table
        assert!(stmts[0].contains("CREATE TABLE apiKeys"));
        assert!(stmts[0].contains("id TEXT PRIMARY KEY"));
        assert!(stmts[0].contains("key TEXT UNIQUE NOT NULL"));
        // providerConnections table
        assert!(stmts[1].contains("CREATE TABLE providerConnections"));
        assert!(stmts[1].contains("provider TEXT NOT NULL"));
        // kv table
        assert!(stmts[2].contains("CREATE TABLE kv"));
        assert!(stmts[2].contains("PRIMARY KEY (scope, key)"));
        // combos table
        assert!(stmts[3].contains("CREATE TABLE combos"));
        // settings table
        assert!(stmts[4].contains("CREATE TABLE settings"));
        assert!(stmts[4].contains("CHECK (id = 1)"));
        // providerNodes table
        assert!(stmts[5].contains("CREATE TABLE providerNodes"));
        // usageHistory table
        assert!(stmts[6].contains("CREATE TABLE IF NOT EXISTS usageHistory"));
        assert!(stmts[6].contains("id INTEGER PRIMARY KEY AUTOINCREMENT"));
        // usageDaily table
        assert!(stmts[7].contains("CREATE TABLE IF NOT EXISTS usageDaily"));
        // requestDetails table
        assert!(stmts[8].contains("CREATE TABLE IF NOT EXISTS requestDetails"));
    }

    #[test]
    fn test_no_empty_statements() {
        let stmts = schema_statements().expect("SchemaStatements");
        for stmt in &stmts {
            assert!(!stmt.trim().is_empty(), "empty statement found");
        }
    }
}
