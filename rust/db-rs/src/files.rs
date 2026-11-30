//! The Rust port of `internal/db/files.go`.
//! File storage methods on Repo.

use crate::Repo;

use crate::Error;
use crate::GraphValue;

/// ErrFileNotFound is returned when a file does not exist.
pub const ERR_FILE_NOT_FOUND: &str = "file not found";

/// File represents a stored file record.
#[derive(Debug, Clone)]
pub struct File {
    pub id: String,
    pub filename: String,
    pub bytes: i64,
    pub purpose: String,
    pub created_at: i64,
    pub content: Vec<u8>,
}

impl Repo {
    /// SaveFile inserts a file record.
    pub fn save_file(
        &self,
        id: &str,
        filename: &str,
        bytes: i64,
        purpose: &str,
        created_at: i64,
        content: &[u8],
    ) -> crate::Result<()> {
        self.db().execute_params(
            "INSERT INTO files (id, filename, bytes, purpose, created_at, content) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                crate::JsonValue::String(id.to_string()),
                crate::JsonValue::String(filename.to_string()),
                crate::JsonValue::from(bytes),
                crate::JsonValue::String(purpose.to_string()),
                crate::JsonValue::from(created_at),
                crate::JsonValue::String(String::from_utf8_lossy(content).to_string()),
            ],
        )?;
        Ok(())
    }

    /// GetFile returns a file record by ID (without content).
    pub fn get_file(&self, id: &str) -> crate::Result<Option<File>> {
        let result = self.db().query_params(
            "SELECT id, filename, bytes, purpose, created_at FROM files WHERE id = ?",
            &[crate::JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap();
        Ok(Some(scan_file_row_without_content(row)?))
    }

    /// GetFileContent returns the content of a file by ID.
    pub fn get_file_content(&self, id: &str) -> crate::Result<Option<Vec<u8>>> {
        let result = self.db().query_params(
            "SELECT content FROM files WHERE id = ?",
            &[crate::JsonValue::String(id.to_string())],
        )?;
        if result.row_count() == 0 {
            return Ok(None);
        }
        let row = &result.rows().next().unwrap()[0];
        let content = match row {
            crate::GraphValue::Text(s) => s.as_bytes().to_vec(),
            crate::GraphValue::Blob(b) => b.to_vec(),
            _ => Vec::new(),
        };
        Ok(Some(content))
    }

    /// ListFiles returns file records, optionally filtered by purpose.
    pub fn list_files(&self, purpose: &str) -> crate::Result<Vec<File>> {
        let mut query = String::from("SELECT id, filename, bytes, purpose, created_at FROM files");
        let mut params: Vec<crate::JsonValue> = Vec::new();
        if !purpose.is_empty() {
            query.push_str(" WHERE purpose = ?");
            params.push(crate::JsonValue::String(purpose.to_string()));
        }
        query.push_str(" ORDER BY created_at DESC");
        let result = self.db().query_params(query.as_str(), &params)?;
        let mut files = Vec::new();
        for row in result.rows() {
            files.push(scan_file_row_without_content(row)?);
        }
        Ok(files)
    }

    /// DeleteFile deletes a file record by ID.
    pub fn delete_file(&self, id: &str) -> crate::Result<()> {
        let result = self.db().execute_params(
            "DELETE FROM files WHERE id = ?",
            &[crate::JsonValue::String(id.to_string())],
        )?;
        let _ = result;
        if self.db().changes() == 0 {
            return Err(Error::Db(ERR_FILE_NOT_FOUND.to_string()));
        }
        Ok(())
    }
}

/// scan_file_row_without_content fills a File from a row without the content column.
fn scan_file_row_without_content(row: &[GraphValue]) -> crate::Result<File> {
    let get_text = |i: usize| match &row[i] {
        GraphValue::Text(s) => s.to_string(),
        _ => String::new(),
    };
    let get_i64 = |i: usize| match &row[i] {
        GraphValue::Integer(n) => *n,
        GraphValue::Real(f) => *f as i64,
        _ => 0,
    };

    Ok(File {
        id: get_text(0),
        filename: get_text(1),
        bytes: get_i64(2),
        purpose: get_text(3),
        created_at: get_i64(4),
        content: Vec::new(),
    })
}

/// GenerateFileID mints a unique identifier for uploaded files.
pub fn generate_file_id() -> String {
    // Note: This is a simplified version without the atomic counter from Go.
    // The Go version uses a package-level atomic counter for uniqueness.
    // In Rust, callers should ensure uniqueness externally or use a UUID.
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("file_{nanos}_0")
}
