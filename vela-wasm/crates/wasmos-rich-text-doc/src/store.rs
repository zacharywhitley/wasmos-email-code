//! [`DatasetBackedStore`] — the D-018-dataset-backed reference
//! implementation of the WIT `rich-text-doc` interface.
//!
//! Composes on top of [`wasmos_dataset_duckdb::DuckDbDataset`]:
//! documents live as rows in a `rich_text_documents` DuckDB table;
//! writes flow through the dataset's [`wasmos_dataset_duckdb::Dataset::apply`]
//! verb; reads flow through [`wasmos_dataset_duckdb::Dataset::query`].
//! Schema DDL is issued via [`wasmos_dataset_duckdb::DuckDbDataset::execute_batch`].
//!
//! # Table shape
//!
//! ```sql
//! CREATE TABLE IF NOT EXISTS rich_text_documents (
//!     id                TEXT    PRIMARY KEY,
//!     title             TEXT    NOT NULL,
//!     serialized_state  BLOB    NOT NULL,
//!     version           BIGINT  NOT NULL,
//!     created_at_ms     BIGINT  NOT NULL,
//!     updated_at_ms     BIGINT  NOT NULL,
//!     updated_by        TEXT    NOT NULL
//! );
//! ```
//!
//! Column order matches the [`wasmos_dataset_duckdb::Dataset::apply`]
//! positional insert convention — inserts + updates pass cells in
//! the order above.
//!
//! # Concurrency
//!
//! [`DatasetBackedStore::apply_patch_to`] serializes on a per-store
//! `tokio::sync::Mutex<()>` (the `write_guard`) so a read-check-
//! update sequence stays strict-serializable in the reference impl.
//! A production provider that wants finer-grained locking would use
//! a per-document mutex or push the check into a database
//! transaction; the reference stays simple. Reads
//! ([`DatasetBackedStore::get_metadata_of`], [`DatasetBackedStore::load_state_of`],
//! [`DatasetBackedStore::list_documents`]) do NOT take the write
//! guard — they race with in-flight writes and may see either
//! pre- or post-mutation state (the dataset layer's own DuckDB
//! mutex serializes each read against each write atomically).

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;
use wasmos_dataset_duckdb::{
    ApplyOp, ApplySpec, Cell, ColumnValue, Dataset, DatasetError, DeleteSpec, DuckDbDataset,
    InsertSpec, ParameterValue, Query, QueryParams, Row, UpdateSpec,
};

use crate::document::Document;
use crate::error::{DocError, Result};
use crate::subscription::{SubscriberRegistry, Subscription};

/// Maximum UTF-8 byte length of a valid title. Anything longer is
/// rejected with [`DocError::InvalidTitle`]. Matches the "≤256 bytes"
/// clause documented in the WIT.
pub const MAX_TITLE_BYTES: usize = 256;

/// Maximum UTF-8 byte length of a valid document-id. Documents are
/// identified by opaque strings the store does not interpret; the
/// cap prevents a caller-supplied unbounded id from destabilising
/// the backing table. Matches the "≤256 bytes" clause documented in
/// the WIT.
pub const MAX_DOCUMENT_ID_BYTES: usize = 256;

/// The DDL the reference stores against. Idempotent — `INITIALIZED
/// IF NOT EXISTS` so a caller can safely call `init_schema` on every
/// startup.
pub(crate) const SCHEMA_DDL: &str = "\
    CREATE TABLE IF NOT EXISTS rich_text_documents (\
        id                TEXT    PRIMARY KEY,\
        title             TEXT    NOT NULL,\
        serialized_state  BLOB    NOT NULL,\
        version           BIGINT  NOT NULL,\
        created_at_ms     BIGINT  NOT NULL,\
        updated_at_ms     BIGINT  NOT NULL,\
        updated_by        TEXT    NOT NULL\
    );\
";

/// The table name every SELECT / INSERT / UPDATE / DELETE targets.
pub(crate) const TABLE_NAME: &str = "rich_text_documents";

/// Metadata describing one stored document. Mirrors the WIT record
/// `wasmos:rich-text-doc/rich-text-doc#document-metadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentMetadata {
    /// The document id.
    pub id: String,
    /// Caller-supplied title.
    pub title: String,
    /// Monotonic version counter. Starts at 0 on
    /// `create_document`; bumps by 1 on every accepted `apply_patch`.
    pub version: u64,
    /// Epoch-millis timestamp at first-create.
    pub created_at_ms: u64,
    /// Epoch-millis timestamp of the most recent accepted write.
    pub updated_at_ms: u64,
    /// Principal id of the last writer. Empty string when no
    /// principal is attached (in-memory fixture / unauthenticated
    /// harness — the reference records this shape by default).
    pub updated_by: String,
}

/// Wall-clock source. `System` uses `SystemTime::now()`; `Fixed`
/// returns the same millis on every call (used by the test suite
/// to make timestamp assertions deterministic).
#[derive(Debug, Clone)]
enum Clock {
    System,
    Fixed(Arc<Mutex<u64>>),
}

impl Clock {
    fn now_ms(&self) -> u64 {
        match self {
            Self::System => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            Self::Fixed(t) => *t.lock().expect("fixed clock mutex poisoned"),
        }
    }
}

/// Id generator. `Uuid` mints a fresh v4 UUID per call; `Sequential`
/// yields `doc-0`, `doc-1`, ... (used by tests so assertions can
/// name ids explicitly).
#[derive(Debug, Clone)]
enum IdSource {
    Uuid,
    Sequential(Arc<Mutex<u64>>),
}

impl IdSource {
    fn next(&self) -> String {
        match self {
            Self::Uuid => Uuid::new_v4().to_string(),
            Self::Sequential(counter) => {
                let mut c = counter.lock().expect("sequential-id mutex poisoned");
                let id = format!("doc-{c}");
                *c += 1;
                id
            }
        }
    }
}

/// The DuckDB-dataset-backed reference implementation. Cheap to
/// clone — every clone shares the underlying dataset + subscriber
/// registry + write guard, so two clones of the same store see the
/// same documents + fan patches to the same subscribers.
#[derive(Clone)]
pub struct DatasetBackedStore {
    dataset: Arc<DuckDbDataset>,
    subscribers: SubscriberRegistry,
    /// Serializes `apply_patch_to` operations so the SELECT-check-
    /// UPDATE sequence stays strict-serializable. Reads do NOT take
    /// this guard — they race with writes at the DuckDB level.
    write_guard: Arc<TokioMutex<()>>,
    clock: Clock,
    id_source: IdSource,
    /// The principal id recorded on every accepted write. Empty
    /// string by default (matches the WIT contract note that an
    /// unauthenticated store records the empty string).
    updated_by: Arc<Mutex<String>>,
}

impl DatasetBackedStore {
    /// Build a store against an in-memory DuckDB instance. Fresh
    /// state per call. The schema is created eagerly — a subsequent
    /// call to [`DatasetBackedStore::init_schema`] is a no-op
    /// (idempotent CREATE TABLE IF NOT EXISTS).
    pub fn in_memory() -> Result<Self> {
        let dataset = DuckDbDataset::in_memory().map_err(dataset_error_to_doc_error)?;
        Self::from_dataset(Arc::new(dataset))
    }

    /// Build a store on top of an existing [`DuckDbDataset`]. The
    /// caller retains ownership of the underlying dataset (cheap
    /// `Arc` share); the store issues DDL against it eagerly. Use
    /// this when the dataset is already threaded through other
    /// subsystems (a Vela host that runs BOTH `wasmos:dataset` and
    /// `wasmos:rich-text-doc` against the same DuckDB substrate).
    pub fn from_dataset(dataset: Arc<DuckDbDataset>) -> Result<Self> {
        let store = Self {
            dataset,
            subscribers: SubscriberRegistry::default(),
            write_guard: Arc::new(TokioMutex::new(())),
            clock: Clock::System,
            id_source: IdSource::Uuid,
            updated_by: Arc::new(Mutex::new(String::new())),
        };
        store.init_schema()?;
        Ok(store)
    }

    /// Builder — pin the wall-clock to a caller-supplied epoch-millis
    /// value. Used by tests so timestamp assertions are deterministic.
    #[must_use]
    pub fn with_fixed_clock(mut self, now_ms: u64) -> Self {
        self.clock = Clock::Fixed(Arc::new(Mutex::new(now_ms)));
        self
    }

    /// Advance the pinned fixed clock. Only meaningful together with
    /// [`DatasetBackedStore::with_fixed_clock`]; on a store built with
    /// the system clock this silently converts the clock to `Fixed`
    /// at the supplied reading.
    pub fn set_fixed_clock(&mut self, now_ms: u64) {
        self.clock = Clock::Fixed(Arc::new(Mutex::new(now_ms)));
    }

    /// Builder — replace the UUID id generator with a sequential
    /// counter yielding `doc-0`, `doc-1`, ... Used by tests so ids
    /// are predictable. Not for production.
    #[must_use]
    pub fn with_sequential_ids(mut self) -> Self {
        self.id_source = IdSource::Sequential(Arc::new(Mutex::new(0)));
        self
    }

    /// Builder — set the principal id recorded on every accepted
    /// write. Default is the empty string (the WIT-documented
    /// "no principal attached" shape).
    #[must_use]
    pub fn with_updated_by(self, principal: impl Into<String>) -> Self {
        *self.updated_by.lock().expect("updated-by mutex poisoned") = principal.into();
        self
    }

    /// Set the principal id in place. Useful for a store that
    /// rebinds identity across requests (the auth-carrying host
    /// updates the field per user session).
    pub fn set_updated_by(&self, principal: impl Into<String>) {
        *self.updated_by.lock().expect("updated-by mutex poisoned") = principal.into();
    }

    /// Ensure the `rich_text_documents` table exists. Idempotent
    /// (CREATE TABLE IF NOT EXISTS). Called eagerly by
    /// [`DatasetBackedStore::in_memory`] / [`DatasetBackedStore::from_dataset`];
    /// a caller reusing an already-initialized dataset can call it
    /// again safely.
    pub fn init_schema(&self) -> Result<()> {
        self.dataset
            .execute_batch(SCHEMA_DDL)
            .map_err(dataset_error_to_doc_error)
    }

    /// Build a [`Document`] handle bound to `id`. Does NOT probe
    /// the backing store for existence — subsequent verbs surface
    /// [`DocError::NotFound`] if the document does not exist.
    #[must_use]
    pub fn document(&self, id: impl Into<String>) -> Document {
        Document::new(id.into(), self.clone())
    }

    // -----------------------------------------------------------------
    // Store-level verbs — public via the RichTextDoc trait too.
    // -----------------------------------------------------------------

    /// Enumerate every document's metadata. Sorted by document id
    /// in ASCII byte order, ascending. Mirrors the WIT
    /// `list-documents` verb.
    pub async fn list_documents(&self) -> Result<Vec<DocumentMetadata>> {
        let sql = format!(
            "SELECT id, title, version, created_at_ms, updated_at_ms, updated_by \
             FROM {TABLE_NAME} ORDER BY id ASC"
        );
        let q = Query::new(sql);
        let payload = self
            .dataset
            .query(q)
            .await
            .map_err(dataset_error_to_doc_error)?;
        let mut out = Vec::with_capacity(payload.rows.len());
        for row in payload.rows {
            out.push(row_to_metadata_no_state(&row)?);
        }
        Ok(out)
    }

    /// Create a new document with `title`. Fresh v4-UUID id (or
    /// sequential per test config), `version = 0`, empty initial
    /// `serialized_state`. Mirrors the WIT `create-document` verb.
    pub async fn create_document(&self, title: impl Into<String>) -> Result<DocumentMetadata> {
        let title = title.into();
        validate_title(&title)?;
        let id = self.id_source.next();
        let now = self.clock.now_ms();
        let updated_by = self
            .updated_by
            .lock()
            .expect("updated-by mutex poisoned")
            .clone();
        let row = build_document_row(&id, &title, b"", 0, now, now, &updated_by);
        let spec = ApplySpec {
            table: TABLE_NAME.to_string(),
            op: ApplyOp::Insert(InsertSpec { rows: vec![row] }),
        };
        self.dataset
            .apply(spec)
            .await
            .map_err(dataset_error_to_doc_error)?;
        Ok(DocumentMetadata {
            id,
            title,
            version: 0,
            created_at_ms: now,
            updated_at_ms: now,
            updated_by,
        })
    }

    /// Remove a document. Returns [`DocError::NotFound`] if the
    /// document was not present. Every open subscription for the
    /// deleted id sees the terminal `Deleted` signal on its next
    /// `next().await`. Mirrors the WIT `delete-document` verb.
    pub async fn delete_document(&self, id: impl AsRef<str>) -> Result<()> {
        let id = id.as_ref();
        let where_ = Query {
            sql: "id = ?".into(),
            parameters: QueryParams::Positional(vec![ParameterValue::String(id.to_string())]),
        };
        let spec = ApplySpec {
            table: TABLE_NAME.to_string(),
            op: ApplyOp::Delete(DeleteSpec { where_ }),
        };
        let result = self
            .dataset
            .apply(spec)
            .await
            .map_err(dataset_error_to_doc_error)?;
        if result.affected_rows == 0 {
            return Err(DocError::NotFound(id.to_string()));
        }
        self.subscribers.drop_document(id);
        Ok(())
    }

    // -----------------------------------------------------------------
    // Per-document verbs — delegated from `Document` handle.
    // -----------------------------------------------------------------

    pub(crate) async fn get_metadata_of(&self, id: &str) -> Result<DocumentMetadata> {
        let row = self.fetch_metadata_row(id).await?;
        row_to_metadata_no_state(&row)
    }

    pub(crate) async fn load_state_of(&self, id: &str) -> Result<Vec<u8>> {
        let sql = format!("SELECT serialized_state FROM {TABLE_NAME} WHERE id = ?");
        let q = Query {
            sql,
            parameters: QueryParams::Positional(vec![ParameterValue::String(id.to_string())]),
        };
        let payload = self
            .dataset
            .query(q)
            .await
            .map_err(dataset_error_to_doc_error)?;
        let row = payload
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| DocError::NotFound(id.to_string()))?;
        match row.cells.into_iter().next() {
            Some(Cell::Blob(bytes)) => Ok(bytes),
            Some(Cell::String(s)) => Ok(s.into_bytes()),
            Some(Cell::Null) => Ok(Vec::new()),
            Some(other) => Err(DocError::Internal(format!(
                "unexpected serialized_state cell shape: {other:?}"
            ))),
            None => Err(DocError::Internal(
                "serialized_state row was empty".to_string(),
            )),
        }
    }

    pub(crate) async fn apply_patch_to(
        &self,
        id: &str,
        patch: Vec<u8>,
        expected_version: Option<u64>,
    ) -> Result<u64> {
        if patch.is_empty() {
            return Err(DocError::InvalidPatch(
                "patch bytes are empty; the reference requires the patch to \
                 carry the full new serialized state (Phase A convention)"
                    .to_string(),
            ));
        }
        // Serialize the whole check-update-fan cycle so a concurrent
        // apply_patch sees consistent state under the SELECT.
        let _g = self.write_guard.lock().await;

        // Look up current metadata to determine existence + current
        // version for the CAS check.
        let current = self.fetch_metadata_row(id).await?;
        let current_meta = row_to_metadata_no_state(&current)?;
        if let Some(v) = expected_version {
            if current_meta.version != v {
                return Err(DocError::Conflict(id.to_string()));
            }
        }
        let new_version = current_meta.version.saturating_add(1);
        let now = self.clock.now_ms();
        let updated_by = self
            .updated_by
            .lock()
            .expect("updated-by mutex poisoned")
            .clone();

        // UPDATE ... WHERE id = ? AND version = current
        // The compound WHERE preserves optimistic-concurrency even
        // against a hypothetical concurrent writer that slipped past
        // the write_guard (defense in depth).
        let where_ = Query {
            sql: "id = ? AND version = ?".into(),
            parameters: QueryParams::Positional(vec![
                ParameterValue::String(id.to_string()),
                #[allow(clippy::cast_precision_loss)]
                ParameterValue::Number(current_meta.version as f64),
            ]),
        };
        let set = vec![
            ColumnValue::new("serialized_state", ParameterValue::Blob(patch.clone())),
            ColumnValue::new(
                "version",
                #[allow(clippy::cast_precision_loss)]
                ParameterValue::Number(new_version as f64),
            ),
            ColumnValue::new(
                "updated_at_ms",
                #[allow(clippy::cast_precision_loss)]
                ParameterValue::Number(now as f64),
            ),
            ColumnValue::new("updated_by", ParameterValue::String(updated_by)),
        ];
        let spec = ApplySpec {
            table: TABLE_NAME.to_string(),
            op: ApplyOp::Update(UpdateSpec { set, where_ }),
        };
        let result = self
            .dataset
            .apply(spec)
            .await
            .map_err(dataset_error_to_doc_error)?;
        if result.affected_rows == 0 {
            // Concurrent race: another writer got in ahead of us
            // between the SELECT + UPDATE. Treat as conflict.
            return Err(DocError::Conflict(id.to_string()));
        }

        self.subscribers.fan_patch(id, patch);
        Ok(new_version)
    }

    pub(crate) fn subscribe_to(&self, id: &str) -> Subscription {
        let sender = self.subscribers.sender_for(id);
        let receiver = sender.subscribe();
        Subscription::new(id.to_string(), receiver)
    }

    /// Convenience for internal callers that need the metadata row
    /// verbatim. Returns [`DocError::NotFound`] on missing id.
    async fn fetch_metadata_row(&self, id: &str) -> Result<Row> {
        let sql = format!(
            "SELECT id, title, version, created_at_ms, updated_at_ms, updated_by \
             FROM {TABLE_NAME} WHERE id = ?"
        );
        let q = Query {
            sql,
            parameters: QueryParams::Positional(vec![ParameterValue::String(id.to_string())]),
        };
        let payload = self
            .dataset
            .query(q)
            .await
            .map_err(dataset_error_to_doc_error)?;
        payload
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| DocError::NotFound(id.to_string()))
    }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

/// Validate a title against the format contract:
/// - non-empty
/// - ≤ [`MAX_TITLE_BYTES`] UTF-8 bytes
pub(crate) fn validate_title(title: &str) -> Result<()> {
    if title.is_empty() {
        return Err(DocError::InvalidTitle("empty title".to_string()));
    }
    if title.len() > MAX_TITLE_BYTES {
        return Err(DocError::InvalidTitle(format!(
            "title exceeds {MAX_TITLE_BYTES}-byte limit: {} bytes",
            title.len()
        )));
    }
    Ok(())
}

/// Build one row matching the `rich_text_documents` column order.
/// Kept as a helper so create_document + potential future
/// import-shape verbs share one shape.
fn build_document_row(
    id: &str,
    title: &str,
    serialized_state: &[u8],
    version: u64,
    created_at_ms: u64,
    updated_at_ms: u64,
    updated_by: &str,
) -> Row {
    #[allow(clippy::cast_precision_loss)]
    Row {
        cells: vec![
            Cell::String(id.to_string()),
            Cell::String(title.to_string()),
            Cell::Blob(serialized_state.to_vec()),
            Cell::Number(version as f64),
            Cell::Number(created_at_ms as f64),
            Cell::Number(updated_at_ms as f64),
            Cell::String(updated_by.to_string()),
        ],
    }
}

/// Lift a metadata row (columns: id, title, version, created_at_ms,
/// updated_at_ms, updated_by — no serialized_state) into
/// [`DocumentMetadata`]. Fails with [`DocError::Internal`] on a
/// shape mismatch (the schema is fixed; a mismatch means the DDL
/// evolved out from under the code path).
fn row_to_metadata_no_state(row: &Row) -> Result<DocumentMetadata> {
    if row.cells.len() != 6 {
        return Err(DocError::Internal(format!(
            "metadata row has {} cells; expected 6",
            row.cells.len()
        )));
    }
    let id = cell_as_string(&row.cells[0], "id")?;
    let title = cell_as_string(&row.cells[1], "title")?;
    let version = cell_as_u64(&row.cells[2], "version")?;
    let created_at_ms = cell_as_u64(&row.cells[3], "created_at_ms")?;
    let updated_at_ms = cell_as_u64(&row.cells[4], "updated_at_ms")?;
    let updated_by = cell_as_string(&row.cells[5], "updated_by")?;
    Ok(DocumentMetadata {
        id,
        title,
        version,
        created_at_ms,
        updated_at_ms,
        updated_by,
    })
}

fn cell_as_string(cell: &Cell, name: &str) -> Result<String> {
    match cell {
        Cell::String(s) => Ok(s.clone()),
        Cell::Null => Ok(String::new()),
        other => Err(DocError::Internal(format!(
            "column {name} carried unexpected cell shape: {other:?}"
        ))),
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn cell_as_u64(cell: &Cell, name: &str) -> Result<u64> {
    match cell {
        Cell::Number(n) => Ok(*n as u64),
        Cell::Temporal(t) => Ok(*t),
        Cell::Null => Ok(0),
        other => Err(DocError::Internal(format!(
            "column {name} carried unexpected cell shape: {other:?}"
        ))),
    }
}

/// Map a [`DatasetError`] into a [`DocError`]. `WriteConflict`
/// against the id-unique constraint indicates a duplicate create
/// (we surface it as [`DocError::Internal`] because
/// `create_document` mints a fresh id via the id-source — a
/// conflict here is a bug, not a caller-recoverable error). Other
/// arms map by proximity.
fn dataset_error_to_doc_error(err: DatasetError) -> DocError {
    match err {
        DatasetError::ParseError(s) => DocError::Internal(format!("dataset parse error: {s}")),
        DatasetError::ExecutionError(s) => {
            DocError::Internal(format!("dataset execution error: {s}"))
        }
        DatasetError::Unsupported(s) => DocError::Internal(format!("dataset unsupported: {s}")),
        DatasetError::WriteConflict(s) => {
            DocError::Internal(format!("dataset write conflict: {s}"))
        }
        DatasetError::WriteForbidden(s) => DocError::PermissionDenied(s),
        DatasetError::UnknownTable(s) => DocError::Internal(format!(
            "dataset unknown table (was init_schema called?): {s}"
        )),
    }
}
