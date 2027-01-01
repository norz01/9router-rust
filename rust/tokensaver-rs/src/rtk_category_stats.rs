//! RTK per-filter savings counters.
//! Port of `internal/tokensaver/rtk_category_stats.go`.

/// RTKCategoryCount is one filter's savings over the tool outputs of a request.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct RTKCategoryCount {
    pub count: i64,
    pub tokens_saved: i64,
    pub compressed_outputs: i64,
}

/// RTKCategoryCounts sums RTK savings per filter for one request.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct RTKCategoryCounts(pub std::collections::HashMap<String, RTKCategoryCount>);

impl RTKCategoryCounts {
    pub fn add(&mut self, filter: &str, saved_tokens: i64) {
        let entry = self.0.entry(filter.to_string()).or_default();
        entry.count += 1;
        entry.compressed_outputs += 1;
        entry.tokens_saved += saved_tokens;
    }

    pub fn merge(&mut self, other: RTKCategoryCounts) {
        if other.0.is_empty() {
            return;
        }
        for (filter, entry) in other.0 {
            let cur = self.0.entry(filter.clone()).or_default();
            cur.count += entry.count;
            cur.compressed_outputs += entry.compressed_outputs;
            cur.tokens_saved += entry.tokens_saved;
        }
    }
}
