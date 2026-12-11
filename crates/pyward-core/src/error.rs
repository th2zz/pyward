use thiserror::Error;

/// Unified error type returned by `pyward-core`.
#[derive(Debug, Error)]
pub enum PywardError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Cache serialization error: {0}")]
    Cache(#[from] postcard::Error),

    #[error("Invalid path: {0}")]
    InvalidPath(String),

    #[error("SQL query error: {0}")]
    SqlQuery(String),

    #[error("Parse error in {file_path}: {message}")]
    Parse { file_path: String, message: String },

    #[error("Rule validation error: {0}")]
    RuleValidation(String),

    #[error("Diff error: {0}")]
    Diff(String),
}
