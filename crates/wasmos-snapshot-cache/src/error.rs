use std::io;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("snapshot JSON codec error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("snapshot I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("snapshot key hex decode failed: {0}")]
    InvalidKey(String),
}
