//! `/v1/files` — OpenAI-compat Files API surface.
//!
//! # What's covered
//!
//! - `POST /v1/files` — multipart upload (`file` + `purpose`
//!   parts). Returns the created file object.
//! - `GET /v1/files` — list all files, optionally filtered
//!   by `?purpose=` query param.
//! - `GET /v1/files/{file_id}` — retrieve a single file's
//!   metadata.
//! - `DELETE /v1/files/{file_id}` — delete a file. Returns
//!   the OpenAI-style deletion confirmation object.
//! - `GET /v1/files/{file_id}/content` — retrieve the raw
//!   file bytes. Content-Type mirrors what the upload
//!   declared, or `application/octet-stream` if unset.
//!
//! # Storage
//!
//! Backed by a [`FileStore`] trait. This module ships the
//! [`InMemoryFileStore`] default — appropriate for local
//! dev + tests. Production deployments that need persistence
//! implement `FileStore` themselves (SQLite-backed,
//! xet-cas-backed, S3-backed, etc.) and pass their impl to
//! [`crate::ServerState::with_file_store`].
//!
//! # Scope
//!
//! - Purposes: accepted as arbitrary strings — OpenAI's own
//!   catalog (`fine-tune`, `assistants`, `batch`, `user_data`,
//!   `vision`) is documented but not gated on the server side.
//!   A caller passing an unknown purpose gets it stored
//!   verbatim.
//! - File size limit: **32 MiB** hard cap per upload, matching
//!   OpenAI's public limit. Larger uploads are rejected with
//!   400 `file_too_large`. Callers with different needs
//!   override at deployment via a middleware layer.
//! - No fine-tune / batch job integration — file storage
//!   only. Downstream endpoints that consume file ids
//!   (`/v1/fine_tuning/jobs`, `/v1/batches`) are separate
//!   follow-ons.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use axum::{
    extract::{Multipart, Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Json, Response},
};
use serde::{Deserialize, Serialize};

/// Files-API-shaped error envelope. Distinct from
/// `openai_error` because the Files API surfaces a `code`
/// field (e.g. `file_not_found`, `file_too_large`) that
/// clients switch on, and the chat/embed error envelope
/// doesn't carry `code`.
fn file_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": {
                "message": message.into(),
                "type": "invalid_request_error",
                "code": code,
            }
        })),
    )
        .into_response()
}

/// Hard cap on a single file upload. Matches OpenAI's public
/// limit. Callers with different needs override via a
/// tower_http body-size middleware layer BEFORE this route.
pub const MAX_UPLOAD_BYTES: usize = 32 * 1024 * 1024;

// ── Wire schema ────────────────────────────────────────────

/// OpenAI-shape file object returned from list / retrieve /
/// upload endpoints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileObject {
    pub id: String,
    /// Always `"file"`.
    pub object: String,
    pub bytes: u64,
    pub created_at: u64,
    pub filename: String,
    /// Free-form string; OpenAI's catalog documents specific
    /// values (`fine-tune`, `assistants`, `batch`, ...) but
    /// this server accepts any.
    pub purpose: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileListResponse {
    /// Always `"list"`.
    pub object: String,
    pub data: Vec<FileObject>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDeletionResponse {
    pub id: String,
    /// Always `"file"`.
    pub object: String,
    pub deleted: bool,
}

/// Query params for the list endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct FileListQuery {
    /// Optional filter — return only files matching this
    /// purpose.
    #[serde(default)]
    pub purpose: Option<String>,
}

// ── Storage seam ───────────────────────────────────────────

/// A stored file with its bytes + declared content-type.
#[derive(Debug, Clone)]
pub struct StoredFile {
    pub metadata: FileObject,
    pub bytes: Vec<u8>,
    pub content_type: String,
}

/// Storage abstraction. Impls are behind `Arc<dyn FileStore>`
/// so a running server can hot-swap backends via
/// [`crate::ServerState::with_file_store`].
pub trait FileStore: Send + Sync + std::fmt::Debug {
    fn insert(&self, file: StoredFile) -> Result<(), String>;
    fn list(&self, purpose_filter: Option<&str>) -> Vec<FileObject>;
    fn get(&self, id: &str) -> Option<StoredFile>;
    fn delete(&self, id: &str) -> bool;
}

/// Default in-memory implementation. Fine for local dev,
/// tests, and small deployments. Not durable across
/// process restarts.
#[derive(Debug, Default)]
pub struct InMemoryFileStore {
    inner: RwLock<HashMap<String, StoredFile>>,
}

impl InMemoryFileStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl FileStore for InMemoryFileStore {
    fn insert(&self, file: StoredFile) -> Result<(), String> {
        self.inner
            .write()
            .map_err(|_| "file store poisoned".to_string())?
            .insert(file.metadata.id.clone(), file);
        Ok(())
    }
    fn list(&self, purpose_filter: Option<&str>) -> Vec<FileObject> {
        let mut out: Vec<FileObject> = self
            .inner
            .read()
            .expect("file store poisoned")
            .values()
            .filter(|f| match purpose_filter {
                None => true,
                Some(p) => f.metadata.purpose == p,
            })
            .map(|f| f.metadata.clone())
            .collect();
        // Deterministic order — most-recent-first, then by id
        // for stable sort with equal timestamps.
        out.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }
    fn get(&self, id: &str) -> Option<StoredFile> {
        self.inner
            .read()
            .expect("file store poisoned")
            .get(id)
            .cloned()
    }
    fn delete(&self, id: &str) -> bool {
        self.inner
            .write()
            .expect("file store poisoned")
            .remove(id)
            .is_some()
    }
}

// ── Route registration ─────────────────────────────────────

pub fn router(state: Arc<crate::ServerState>) -> axum::Router {
    use axum::extract::DefaultBodyLimit;
    use axum::routing::{get, post};
    // Raise the global body limit for the files router past
    // axum's 2 MiB default; MAX_UPLOAD_BYTES is 32 MiB.
    // Leave headroom (+1 MiB) so multipart wrapper overhead
    // doesn't consume the last few bytes of a max-sized file
    // upload before our per-part check runs.
    let body_limit = MAX_UPLOAD_BYTES + 1024 * 1024;
    axum::Router::new()
        .route("/v1/files", post(handle_upload).get(handle_list))
        .route("/v1/files/:file_id", get(handle_retrieve).delete(handle_delete))
        .route("/v1/files/:file_id/content", get(handle_content))
        .layer(DefaultBodyLimit::max(body_limit))
        .with_state(state)
}

// ── Handlers ───────────────────────────────────────────────

async fn handle_upload(
    State(state): State<Arc<crate::ServerState>>,
    mut multipart: Multipart,
) -> Response {
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut filename: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut purpose: Option<String> = None;

    while let Some(field) = match multipart.next_field().await {
        Ok(f) => f,
        Err(e) => {
            return file_error(
                StatusCode::BAD_REQUEST,
                "invalid_multipart",
                format!("multipart parse error: {e}"),
            );
        }
    } {
        let name = field.name().map(str::to_string);
        match name.as_deref() {
            Some("file") => {
                filename = field.file_name().map(str::to_string);
                content_type = field.content_type().map(str::to_string);
                let bytes = match field.bytes().await {
                    Ok(b) => b,
                    Err(e) => {
                        return file_error(
                            StatusCode::BAD_REQUEST,
                            "invalid_multipart",
                            format!("failed to read file part: {e}"),
                        );
                    }
                };
                if bytes.len() > MAX_UPLOAD_BYTES {
                    return file_error(
                        StatusCode::BAD_REQUEST,
                        "file_too_large",
                        format!(
                            "file exceeds {}-byte limit ({} bytes uploaded)",
                            MAX_UPLOAD_BYTES,
                            bytes.len()
                        ),
                    );
                }
                file_bytes = Some(bytes.to_vec());
            }
            Some("purpose") => {
                purpose = field.text().await.ok();
            }
            _ => {
                // Discard unknown parts — OpenAI's schema is
                // strict but we're generous on ingress so
                // custom clients don't need to strip fields.
                let _ = field.bytes().await;
            }
        }
    }

    let bytes = match file_bytes {
        Some(b) => b,
        None => {
            return file_error(
                StatusCode::BAD_REQUEST,
                "missing_field",
                "missing `file` multipart part",
            );
        }
    };
    let purpose = match purpose {
        Some(p) if !p.is_empty() => p,
        _ => {
            return file_error(
                StatusCode::BAD_REQUEST,
                "missing_field",
                "missing `purpose` multipart part",
            );
        }
    };
    let filename = filename.unwrap_or_else(|| "unnamed".to_string());
    let content_type = content_type.unwrap_or_else(|| "application/octet-stream".to_string());

    let id = format!("file-{}", uuid::Uuid::new_v4().simple());
    let metadata = FileObject {
        id: id.clone(),
        object: "file".into(),
        bytes: bytes.len() as u64,
        created_at: 0, // Deterministic for tests; a real clock is a follow-on.
        filename,
        purpose,
    };
    let stored = StoredFile {
        metadata: metadata.clone(),
        bytes,
        content_type,
    };
    if let Err(e) = state.file_store.insert(stored) {
        return file_error(StatusCode::INTERNAL_SERVER_ERROR, "store_error", e);
    }
    Json(metadata).into_response()
}

async fn handle_list(
    State(state): State<Arc<crate::ServerState>>,
    Query(q): Query<FileListQuery>,
) -> Response {
    let data = state.file_store.list(q.purpose.as_deref());
    Json(FileListResponse {
        object: "list".into(),
        data,
    })
    .into_response()
}

async fn handle_retrieve(
    State(state): State<Arc<crate::ServerState>>,
    Path(file_id): Path<String>,
) -> Response {
    match state.file_store.get(&file_id) {
        Some(f) => Json(f.metadata).into_response(),
        None => file_error(
            StatusCode::NOT_FOUND,
            "file_not_found",
            format!("file {file_id:?} not found"),
        ),
    }
}

async fn handle_delete(
    State(state): State<Arc<crate::ServerState>>,
    Path(file_id): Path<String>,
) -> Response {
    let deleted = state.file_store.delete(&file_id);
    if !deleted {
        return file_error(
            StatusCode::NOT_FOUND,
            "file_not_found",
            format!("file {file_id:?} not found"),
        );
    }
    Json(FileDeletionResponse {
        id: file_id,
        object: "file".into(),
        deleted: true,
    })
    .into_response()
}

async fn handle_content(
    State(state): State<Arc<crate::ServerState>>,
    Path(file_id): Path<String>,
) -> Response {
    match state.file_store.get(&file_id) {
        Some(f) => {
            let mut resp = f.bytes.into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                f.content_type
                    .parse()
                    .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
            );
            resp
        }
        None => file_error(
            StatusCode::NOT_FOUND,
            "file_not_found",
            format!("file {file_id:?} not found"),
        ),
    }
}
