//! The Rust port of `internal/db/batches.go`.
//! Batch management methods on Repo.

use crate::{GraphValue, JsonValue, Repo};
use std::sync::atomic::{AtomicI64, Ordering};

use crate::Error;

/// Batch represents a batch processing job.
#[derive(Debug, Clone)]
pub struct Batch {
    pub id: String,
    pub input_file_id: String,
    pub endpoint: String,
    pub completion_window: String,
    pub status: String,
    pub output_file_id: Option<String>,
    pub error_file_id: Option<String>,
    pub created_at: i64,
    pub completed_at: Option<i64>,
    pub cancelled_at: Option<i64>,
    pub metadata: Option<String>,
}

/// BatchFilter for listing batches.
#[derive(Debug, Clone, Default)]
pub struct BatchFilter {
    pub limit: i32,
    pub after: String,
    pub status: String,
}

static BATCH_ID_SEQ: AtomicI64 = AtomicI64::new(0);

fn generate_batch_id() -> String {
    let seq = BATCH_ID_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("batch_{now}_{seq}")
}

impl Repo {
    /// CreateBatch inserts a new batch record.
    pub fn create_batch(
        &self,
        input_file_id: &str,
        endpoint: &str,
        completion_window: &str,
        metadata: Option<&str>,
    ) -> crate::Result<Batch> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let id = generate_batch_id();

        let batch = Batch {
            id: id.clone(),
            input_file_id: input_file_id.to_string(),
            endpoint: endpoint.to_string(),
            completion_window: completion_window.to_string(),
            status: "validating".to_string(),
            output_file_id: None,
            error_file_id: None,
            created_at: now,
            completed_at: None,
            cancelled_at: None,
            metadata: metadata.map(|s| s.to_string()),
        };

        self.db().execute_params(
            "INSERT INTO batches (id, input_file_id, endpoint, completion_window, status, created_at, metadata) VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                JsonValue::String(batch.id.clone()),
                JsonValue::String(batch.input_file_id.clone()),
                JsonValue::String(batch.endpoint.clone()),
                JsonValue::String(batch.completion_window.clone()),
                JsonValue::String(batch.status.clone()),
                JsonValue::from(batch.created_at),
                JsonValue::String(batch.metadata.clone().unwrap_or_default()),
            ],
        )?;
        Ok(batch)
    }

    /// GetBatch returns a batch by ID.
    pub fn get_batch(&self, id: &str) -> crate::Result<Option<Batch>> {
        let result = self.db().query_params(
            "SELECT id, input_file_id, endpoint, completion_window, status, output_file_id, error_file_id, created_at, completed_at, cancelled_at, metadata FROM batches WHERE id = ?",
            &[JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        Ok(Some(scan_batch_row(row)?))
    }

    /// ListBatches returns batches matching the filter.
    pub fn list_batches(&self, filter: &BatchFilter) -> crate::Result<Vec<Batch>> {
        let mut query = String::from(
            "SELECT id, input_file_id, endpoint, completion_window, status, output_file_id, error_file_id, created_at, completed_at, cancelled_at, metadata FROM batches",
        );
        let mut params: Vec<JsonValue> = Vec::new();
        let mut where_added = false;

        if !filter.status.is_empty() {
            query.push_str(" WHERE status = ?");
            params.push(JsonValue::String(filter.status.clone()));
            where_added = true;
        }

        if !filter.after.is_empty() {
            if where_added {
                query.push_str(" AND id > ?");
            } else {
                query.push_str(" WHERE id > ?");
            }
            params.push(JsonValue::String(filter.after.clone()));
        }

        query.push_str(" ORDER BY created_at DESC");

        if filter.limit > 0 {
            query.push_str(" LIMIT ?");
            params.push(JsonValue::from(filter.limit));
        }

        let result = self.db().query_params(query.as_str(), &params)?;
        let mut batches = Vec::new();
        for row in result.rows() {
            batches.push(scan_batch_row(row)?);
        }
        Ok(batches)
    }

    /// UpdateBatchStatus updates a batch's status and related fields.
    pub fn update_batch_status(
        &self,
        id: &str,
        status: &str,
        output_file_id: Option<&str>,
        error_file_id: Option<&str>,
    ) -> crate::Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;

        let (completed_at, cancelled_at) = match status {
            "completed" | "failed" | "expired" => (Some(now), None),
            "cancelled" => (None, Some(now)),
            _ => (None, None),
        };

        let result = self.db().execute_params(
            "UPDATE batches SET status = ?, output_file_id = ?, error_file_id = ?, completed_at = ?, cancelled_at = ? WHERE id = ?",
            &[
                JsonValue::String(status.to_string()),
                JsonValue::String(output_file_id.unwrap_or("").to_string()),
                JsonValue::String(error_file_id.unwrap_or("").to_string()),
                JsonValue::from(completed_at.unwrap_or(0)),
                JsonValue::from(cancelled_at.unwrap_or(0)),
                JsonValue::String(id.to_string()),
            ],
        )?;
        let _ = result;
        if self.db().changes() == 0 {
            return Err(Error::Db(format!("batch {id} not found")));
        }
        Ok(())
    }

    /// CancelBatch marks a batch as cancelling.
    pub fn cancel_batch(&self, id: &str) -> crate::Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let result = self.db().execute_params(
            "UPDATE batches SET status = 'cancelling', cancelled_at = ? WHERE id = ? AND status IN ('validating', 'in_progress', 'finalizing')",
            &[
                JsonValue::from(now),
                JsonValue::String(id.to_string()),
            ],
        )?;
        let _ = result;
        if self.db().changes() == 0 {
            return Err(Error::Db(format!(
                "batch {id} not found or not cancellable"
            )));
        }
        Ok(())
    }
}

/// scan_batch_row fills a Batch from a database row.
fn scan_batch_row(row: &[GraphValue]) -> crate::Result<Batch> {
    let get_text = |i: usize| match &row[i] {
        GraphValue::Text(s) => s.to_string(),
        _ => String::new(),
    };
    let get_i64 = |i: usize| match &row[i] {
        GraphValue::Integer(n) => *n,
        GraphValue::Real(f) => *f as i64,
        _ => 0,
    };
    let get_option_text = |i: usize| match &row[i] {
        GraphValue::Text(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    };
    let get_option_i64 = |i: usize| match &row[i] {
        GraphValue::Integer(n) if *n != 0 => Some(*n),
        _ => None,
    };

    Ok(Batch {
        id: get_text(0),
        input_file_id: get_text(1),
        endpoint: get_text(2),
        completion_window: get_text(3),
        status: get_text(4),
        output_file_id: get_option_text(5),
        error_file_id: get_option_text(6),
        created_at: get_i64(7),
        completed_at: get_option_i64(8),
        cancelled_at: get_option_i64(9),
        metadata: get_option_text(10),
    })
}
