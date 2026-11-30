//! The Rust port of `internal/handlers/batches/batches.go`.
//! Batch processing business logic (without HTTP routing).
//!
//! Ports CreateBatch, ListBatches, GetBatch, CancelBatch and batchToResponse
//! from the Go handler, using db-rs for persistence and handlerutil-rs for
//! JSON response building.

use db_rs::{
    Repo,
    batches::{Batch, BatchFilter},
};
use serde_json::{Map, Value};

/// CreateBatch creates a new batch processing job.
pub fn create_batch(
    repo: &Repo,
    input_file_id: &str,
    endpoint: &str,
    completion_window: &str,
    metadata: Option<&str>,
) -> Result<Batch, String> {
    repo.create_batch(input_file_id, endpoint, completion_window, metadata)
        .map_err(|e| format!("Failed to create batch: {e}"))
}

/// ListBatches returns batches matching the filter.
pub fn list_batches(repo: &Repo, filter: &BatchFilter) -> Result<Vec<Batch>, String> {
    repo.list_batches(filter)
        .map_err(|e| format!("Failed to list batches: {e}"))
}

/// GetBatch returns a batch by ID.
pub fn get_batch(repo: &Repo, batch_id: &str) -> Result<Option<Batch>, String> {
    repo.get_batch(batch_id)
        .map_err(|e| format!("Failed to get batch: {e}"))
}

/// CancelBatch marks a batch as cancelling.
pub fn cancel_batch(repo: &Repo, batch_id: &str) -> Result<(), String> {
    repo.cancel_batch(batch_id)
        .map_err(|e| format!("Failed to cancel batch: {e}"))
}

/// batchToResponse converts a Batch to a response map suitable for JSON serialization.
pub fn batch_to_response(batch: &Batch) -> Map<String, Value> {
    let mut resp = Map::new();
    resp.insert("id".to_string(), Value::String(batch.id.clone()));
    resp.insert("object".to_string(), Value::String("batch".to_string()));
    resp.insert(
        "input_file_id".to_string(),
        Value::String(batch.input_file_id.clone()),
    );
    resp.insert(
        "endpoint".to_string(),
        Value::String(batch.endpoint.clone()),
    );
    resp.insert(
        "completion_window".to_string(),
        Value::String(batch.completion_window.clone()),
    );
    resp.insert("status".to_string(), Value::String(batch.status.clone()));
    resp.insert("created_at".to_string(), Value::from(batch.created_at));

    if let Some(ref output_file_id) = batch.output_file_id {
        resp.insert(
            "output_file_id".to_string(),
            Value::String(output_file_id.clone()),
        );
    }
    if let Some(ref error_file_id) = batch.error_file_id {
        resp.insert(
            "error_file_id".to_string(),
            Value::String(error_file_id.clone()),
        );
    }
    if let Some(completed_at) = batch.completed_at {
        resp.insert("completed_at".to_string(), Value::from(completed_at));
    }
    if let Some(cancelled_at) = batch.cancelled_at {
        resp.insert("cancelled_at".to_string(), Value::from(cancelled_at));
    }
    if let Some(ref metadata) = batch.metadata
        && !metadata.is_empty()
    {
        resp.insert("metadata".to_string(), Value::String(metadata.clone()));
    }

    resp
}

/// CreateBatchResponse builds the full list response for a batch creation.
pub fn create_batch_response(batch: &Batch) -> Map<String, Value> {
    batch_to_response(batch)
}

/// ListBatchesResponse builds the full list response for batch listing.
pub fn list_batches_response(batches: &[Batch]) -> Map<String, Value> {
    let mut data = Vec::new();
    for batch in batches {
        data.push(Value::Object(batch_to_response(batch)));
    }

    let mut resp = Map::new();
    resp.insert("object".to_string(), Value::String("list".to_string()));
    resp.insert("data".to_string(), Value::Array(data));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_batch_to_response_minimal() {
        let batch = Batch {
            id: "batch_123".to_string(),
            input_file_id: "file_456".to_string(),
            endpoint: "/v1/chat/completions".to_string(),
            completion_window: "24h".to_string(),
            status: "validating".to_string(),
            output_file_id: None,
            error_file_id: None,
            created_at: 1000000,
            completed_at: None,
            cancelled_at: None,
            metadata: None,
        };
        let resp = batch_to_response(&batch);
        assert_eq!(resp.get("id").unwrap(), "batch_123");
        assert_eq!(resp.get("object").unwrap(), "batch");
        assert_eq!(resp.get("input_file_id").unwrap(), "file_456");
        assert_eq!(resp.get("endpoint").unwrap(), "/v1/chat/completions");
        assert_eq!(resp.get("completion_window").unwrap(), "24h");
        assert_eq!(resp.get("status").unwrap(), "validating");
        assert_eq!(resp.get("created_at").unwrap(), &Value::from(1000000));
        assert!(!resp.contains_key("output_file_id"));
        assert!(!resp.contains_key("error_file_id"));
        assert!(!resp.contains_key("completed_at"));
        assert!(!resp.contains_key("cancelled_at"));
        assert!(!resp.contains_key("metadata"));
    }

    #[test]
    fn test_batch_to_response_full() {
        let batch = Batch {
            id: "batch_123".to_string(),
            input_file_id: "file_456".to_string(),
            endpoint: "/v1/chat/completions".to_string(),
            completion_window: "24h".to_string(),
            status: "completed".to_string(),
            output_file_id: Some("file_out".to_string()),
            error_file_id: None,
            created_at: 1000000,
            completed_at: Some(2000000),
            cancelled_at: None,
            metadata: Some("{\"key\":\"val\"}".to_string()),
        };
        let resp = batch_to_response(&batch);
        assert_eq!(resp.get("output_file_id").unwrap(), "file_out");
        assert_eq!(resp.get("completed_at").unwrap(), &Value::from(2000000));
        assert_eq!(resp.get("metadata").unwrap(), "{\"key\":\"val\"}");
    }

    #[test]
    fn test_list_batches_response() {
        let batch1 = Batch {
            id: "batch_1".to_string(),
            input_file_id: "file_1".to_string(),
            endpoint: "/v1/chat/completions".to_string(),
            completion_window: "24h".to_string(),
            status: "completed".to_string(),
            output_file_id: None,
            error_file_id: None,
            created_at: 1000000,
            completed_at: None,
            cancelled_at: None,
            metadata: None,
        };
        let batch2 = Batch {
            id: "batch_2".to_string(),
            input_file_id: "file_2".to_string(),
            endpoint: "/v1/chat/completions".to_string(),
            completion_window: "24h".to_string(),
            status: "in_progress".to_string(),
            output_file_id: None,
            error_file_id: None,
            created_at: 2000000,
            completed_at: None,
            cancelled_at: None,
            metadata: None,
        };
        let batches = vec![batch1, batch2];
        let resp = list_batches_response(&batches);
        assert_eq!(resp.get("object").unwrap(), "list");
        let data = resp.get("data").unwrap().as_array().unwrap();
        assert_eq!(data.len(), 2);
        assert_eq!(data[0].get("id").unwrap(), "batch_1");
        assert_eq!(data[1].get("id").unwrap(), "batch_2");
    }
}
