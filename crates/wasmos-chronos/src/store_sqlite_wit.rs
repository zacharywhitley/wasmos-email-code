//! WIT-imported SQLite-backed [`ChronosStore`] for `wasm32-wasip2`.
//!
//! When Chronos is built as a wasm-component (the S3 rollout world
//! from ADR-0015), the native SQLite substrate (`sqlite-component-core`
//! → `libsqlite3-sys`) is unusable — it compiles bundled C sources
//! via `cc-rs` and needs a WASI-flavoured clang sysroot on the build
//! host. Instead this module binds against SQLite as a WIT-imported
//! resource interface (`sqlink:wasm@0.1.0/high-level`, vendored under
//! `wit/deps/sqlink-wasm/high-level.wit`) so the C compile happens
//! once inside sqlink's runtime component and every consumer just
//! makes typed component calls. See `docs/design/chronos-wasm32-status.md`.
//!
//! # Two-store architecture
//!
//! - Native (`cfg(not(target_arch = "wasm32"))`): [`crate::store_sqlite::SqliteStore`]
//!   — direct in-process SQLite via `sqlite-component-core`.
//! - wasm32 (`cfg(target_arch = "wasm32")`): [`WitSqliteStore`] — SQLite
//!   accessed as a WIT-imported component resource.
//!
//! Both implement the same [`crate::store::ChronosStore`] trait and
//! share the same schema and JSON-blob encoding.
//!
//! # Realistic scope
//!
//! This landing is the first-cut wasm32 store — priority-1 methods
//! (`open`, `create_job`, `get_job`) are wired end-to-end against the
//! WIT resource ABI; the remaining `ChronosStore` methods are stubbed
//! with `SchedulerError::InternalError("todo: WitSqliteStore.<name>")`.
//! Filling them in follows the exact same pattern as the native
//! `store_sqlite.rs` — bind params, step, read columns, decode
//! JSON blobs — just against the WIT resource surface. The stub
//! deliberately returns an error rather than `todo!()` so a partial
//! deployment on wasm32 fails cleanly at the call site instead of
//! panicking.

#![cfg(target_arch = "wasm32")]

use std::sync::{Arc, Mutex};

use uuid::Uuid;

use crate::store::{
    ChronosStore, InsertResult, JobPage, JobsFilter, OccurrencePage,
};
use crate::types::{
    Datetime, Execution, ExecutionId, ExecutionResult, ExecutionState, Job, JobDetail, JobId,
    JobRevision, JobSpec, JobState, Occurrence, OccurrenceId, OccurrenceState, PageRequest,
    PrincipalRef, SchedulerError,
};

// ---------------------------------------------------------------------
// wit-bindgen generated bindings for `sqlink:wasm@0.1.0/high-level`
// ---------------------------------------------------------------------
//
// The inline world declares a single import of sqlink's high-level
// interface. Everything wit-bindgen emits (types, method wrappers,
// resource handles) lands under `bindings::sqlink::wasm::high_level`.
// The `path` argument is the workspace-shared WIT `deps/` tree so
// sqlink's package is resolvable without vendoring a second copy
// into the crate.

mod bindings {
    // The inline world is the *root* of the bindings, and `path`
    // supplies the sqlink package it depends on. wit-bindgen resolves
    // `sqlink:wasm/high-level@0.1.0` against the package declared in
    // `wit/deps/sqlink-wasm/high-level.wit`. We point at that specific
    // package directory rather than the workspace `wit/deps/` root
    // because `wit-parser::Resolve::push_path` treats its argument as
    // a single WIT package (files at the root plus an optional
    // `deps/` subdirectory) — not as a directory of many packages.
    wit_bindgen::generate!({
        inline: r#"
            package wasmos:chronos-wit-store@0.1.0;

            world wit-sqlite-store {
                import sqlink:wasm/high-level@0.1.0;
            }
        "#,
        path: "../../wit/deps/sqlink-wasm",
        // `generate_all` emits bindings for every interface in the
        // world's dependency closure — required because our world
        // imports `sqlink:wasm/high-level` without a `with:` override.
        generate_all,
    });
}

use bindings::sqlink::wasm::high_level::{
    Connection as WitConnection, DatabaseError as WitDatabaseError, OpenMode as WitOpenMode,
    Value as WitValue,
};

// ---------------------------------------------------------------------
// Schema — shared verbatim with the native store
// ---------------------------------------------------------------------
//
// Copied from `store_sqlite::SCHEMA_V1`. Kept as a local copy rather
// than re-exporting so this module compiles standalone on wasm32
// even when the native `store_sqlite` module is `cfg`-gated out.

/// Chronos v1 schema. DDL runs at bootstrap via
/// [`WitConnection::execute`]. `CREATE TABLE IF NOT EXISTS`
/// makes re-runs idempotent.
pub const SCHEMA_V1: &str = r"
CREATE TABLE IF NOT EXISTS chronos_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS chronos_jobs (
    job_id             TEXT PRIMARY KEY,
    namespace          TEXT NOT NULL,
    name               TEXT NOT NULL,
    revision           INTEGER NOT NULL,
    state              TEXT NOT NULL,
    schedule_payload   BLOB NOT NULL,
    target_payload     BLOB NOT NULL,
    identity_payload   BLOB NOT NULL,
    policy_payload     BLOB NOT NULL,
    placement_payload  BLOB NOT NULL,
    metadata_payload   BLOB NOT NULL,
    created_at         INTEGER NOT NULL,
    created_by_payload BLOB NOT NULL,
    updated_at         INTEGER NOT NULL,
    updated_by_payload BLOB NOT NULL,
    next_fire_at       INTEGER,
    UNIQUE(namespace, name)
);

CREATE INDEX IF NOT EXISTS chronos_jobs_due_idx
    ON chronos_jobs(state, next_fire_at);

CREATE TABLE IF NOT EXISTS chronos_job_revisions (
    job_id            TEXT NOT NULL,
    revision          INTEGER NOT NULL,
    schedule_payload  BLOB NOT NULL,
    target_payload    BLOB NOT NULL,
    identity_payload  BLOB NOT NULL,
    policy_payload    BLOB NOT NULL,
    placement_payload BLOB NOT NULL,
    effective_at      INTEGER NOT NULL,
    PRIMARY KEY(job_id, revision)
);

CREATE TABLE IF NOT EXISTS chronos_occurrences (
    occurrence_id    TEXT PRIMARY KEY,
    job_id           TEXT NOT NULL,
    job_revision     INTEGER NOT NULL,
    scheduled_at     INTEGER NOT NULL,
    eligible_at      INTEGER NOT NULL,
    deadline_at      INTEGER,
    state            TEXT NOT NULL,
    coalesced_count  INTEGER NOT NULL DEFAULT 1,
    created_at       INTEGER NOT NULL,
    UNIQUE(job_id, job_revision, scheduled_at)
);

CREATE INDEX IF NOT EXISTS chronos_occurrences_eligible_idx
    ON chronos_occurrences(state, eligible_at);

CREATE INDEX IF NOT EXISTS chronos_occurrences_job_idx
    ON chronos_occurrences(job_id, scheduled_at DESC);

CREATE TABLE IF NOT EXISTS chronos_executions (
    execution_id     TEXT PRIMARY KEY,
    occurrence_id    TEXT NOT NULL,
    job_id           TEXT NOT NULL,
    state            TEXT NOT NULL,
    attempt_count    INTEGER NOT NULL,
    started_at       INTEGER,
    completed_at     INTEGER,
    next_attempt_at  INTEGER,
    result_payload   BLOB,
    created_at       INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS chronos_executions_ready_idx
    ON chronos_executions(state, next_attempt_at);

CREATE INDEX IF NOT EXISTS chronos_executions_occurrence_idx
    ON chronos_executions(occurrence_id, attempt_count);

INSERT OR IGNORE INTO chronos_meta(key, value) VALUES ('schema_version', '1');
";

// ---------------------------------------------------------------------
// Datetime <-> INTEGER nanoseconds helpers (verbatim from native store)
// ---------------------------------------------------------------------

fn dt_to_ns(dt: Datetime) -> i64 {
    dt.seconds
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(dt.nanoseconds))
}

// ---------------------------------------------------------------------
// Error mapping
// ---------------------------------------------------------------------

/// SQLite extended result code for a UNIQUE constraint violation.
const SQLITE_CONSTRAINT_UNIQUE: i32 = 2067;
/// SQLite extended result code for a PRIMARY KEY constraint violation.
const SQLITE_CONSTRAINT_PRIMARYKEY: i32 = 1555;

fn convert_err(e: WitDatabaseError) -> SchedulerError {
    match e.extended_code {
        SQLITE_CONSTRAINT_UNIQUE | SQLITE_CONSTRAINT_PRIMARYKEY => {
            SchedulerError::Conflict(e.message)
        }
        _ => SchedulerError::StorageError(format!("sqlite: {}", e.message)),
    }
}

// ---------------------------------------------------------------------
// Serde helpers for JSON-blob columns
// ---------------------------------------------------------------------

fn to_blob<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, SchedulerError> {
    serde_json::to_vec(value)
        .map_err(|e| SchedulerError::InternalError(format!("serialize: {e}")))
}

fn from_blob<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, SchedulerError> {
    serde_json::from_slice(bytes)
        .map_err(|e| SchedulerError::InternalError(format!("deserialize: {e}")))
}

// ---------------------------------------------------------------------
// WIT value read helpers
// ---------------------------------------------------------------------

fn read_text(v: &WitValue) -> Result<String, SchedulerError> {
    match v {
        WitValue::Text(s) => Ok(s.clone()),
        other => Err(SchedulerError::InternalError(format!(
            "expected TEXT column, got {other:?}"
        ))),
    }
}

fn read_i64(v: &WitValue) -> Result<i64, SchedulerError> {
    match v {
        WitValue::Integer(i) => Ok(*i),
        other => Err(SchedulerError::InternalError(format!(
            "expected INTEGER column, got {other:?}"
        ))),
    }
}

fn read_i64_opt(v: &WitValue) -> Result<Option<i64>, SchedulerError> {
    match v {
        WitValue::Null => Ok(None),
        WitValue::Integer(i) => Ok(Some(*i)),
        other => Err(SchedulerError::InternalError(format!(
            "expected nullable INTEGER, got {other:?}"
        ))),
    }
}

fn read_blob(v: &WitValue) -> Result<Vec<u8>, SchedulerError> {
    match v {
        WitValue::Blob(b) => Ok(b.clone()),
        other => Err(SchedulerError::InternalError(format!(
            "expected BLOB column, got {other:?}"
        ))),
    }
}

fn ns_to_dt(ns: i64) -> Datetime {
    let seconds = ns.div_euclid(1_000_000_000);
    let nanos = ns.rem_euclid(1_000_000_000);
    Datetime {
        seconds,
        nanoseconds: u32::try_from(nanos).unwrap_or(0),
    }
}

fn parse_job_state(s: &str) -> Result<JobState, SchedulerError> {
    match s {
        "enabled" => Ok(JobState::Enabled),
        "paused" => Ok(JobState::Paused),
        "blocked" => Ok(JobState::Blocked),
        "exhausted" => Ok(JobState::Exhausted),
        "completed" => Ok(JobState::Completed),
        "failed" => Ok(JobState::Failed),
        "deleted" => Ok(JobState::Deleted),
        _ => Err(SchedulerError::InternalError(format!(
            "unknown job state '{s}'"
        ))),
    }
}

// ---------------------------------------------------------------------
// WitSqliteStore
// ---------------------------------------------------------------------

/// wasm32-only SQLite-backed [`ChronosStore`] consuming SQLite as a
/// WIT-imported component resource.
///
/// # Concurrency
///
/// The WIT `connection` resource is `!Send + !Sync` — component
/// resources are pinned to the instantiating instance. In a wasm-guest
/// world Chronos runs single-threaded (no `rt-multi-thread`), so the
/// `Mutex` here is really just interior mutability; contention is
/// impossible.
pub struct WitSqliteStore {
    conn: Arc<Mutex<WitConnection>>,
}

impl std::fmt::Debug for WitSqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WitSqliteStore").finish_non_exhaustive()
    }
}

// SAFETY: `wasm32-wasip2` is single-threaded — component instances
// have no OS threads and the wit-bindgen resource handle is
// intrinsically confined to the sole guest thread. The `Send + Sync`
// bound on [`ChronosStore`] is inherited from the async firing
// driver's native tokio runtime; in the wasm-guest world it degrades
// to interior mutability under a `Mutex`, and no cross-thread access
// is possible. Asserting the marker traits here lets the wasm build
// satisfy the trait bound without spuriously refactoring the trait.
// This is the sole `unsafe` in the crate — see the crate-level
// `unsafe_code` lint override in `lib.rs`.
#[allow(unsafe_code)]
unsafe impl Send for WitSqliteStore {}
#[allow(unsafe_code)]
unsafe impl Sync for WitSqliteStore {}

impl WitSqliteStore {
    /// Open a file-backed store via the WIT `connection` constructor.
    /// Runs the DDL. WAL journal mode is skipped — the sqlink runtime
    /// component chooses its own journal / VFS strategy, and the
    /// high-level surface does not expose PRAGMA plumbing.
    pub fn open(path: &str) -> Result<Self, SchedulerError> {
        let conn = WitConnection::new(path, WitOpenMode::ReadWriteCreate);
        Self::finish_open(conn)
    }

    /// Open an in-memory store (tests + ephemeral use).
    pub fn open_in_memory() -> Result<Self, SchedulerError> {
        let conn = WitConnection::new(":memory:", WitOpenMode::Memory);
        Self::finish_open(conn)
    }

    fn finish_open(conn: WitConnection) -> Result<Self, SchedulerError> {
        // The WIT `execute` takes a single statement at a time — the
        // low-level driver does not implement `sqlite3_exec`'s
        // multi-statement dispatch. Split on `;` and run each
        // non-empty piece. This is safe for [`SCHEMA_V1`] because it
        // contains no string literals with embedded semicolons.
        for stmt in SCHEMA_V1.split(';') {
            let trimmed = stmt.trim();
            if trimmed.is_empty() {
                continue;
            }
            conn.execute(trimmed).map_err(convert_err)?;
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, WitConnection>, SchedulerError> {
        self.conn
            .lock()
            .map_err(|_| SchedulerError::InternalError("wit sqlite store mutex poisoned".into()))
    }
}

// ---------------------------------------------------------------------
// Priority-1 method impls (create_job + get_job wired end-to-end)
// ---------------------------------------------------------------------

fn insert_job_wit(conn: &WitConnection, job: &Job) -> Result<(), SchedulerError> {
    let params: Vec<WitValue> = vec![
        WitValue::Text(job.id.to_string()),
        WitValue::Text(job.namespace.clone()),
        WitValue::Text(job.name.clone()),
        WitValue::Integer(job.revision as i64),
        WitValue::Text(job.state.to_string()),
        WitValue::Blob(to_blob(&job.schedule)?),
        WitValue::Blob(to_blob(&job.target)?),
        WitValue::Blob(to_blob(&job.identity)?),
        WitValue::Blob(to_blob(&job.policies)?),
        WitValue::Blob(to_blob(&job.placement)?),
        WitValue::Blob(to_blob(&job.metadata)?),
        WitValue::Integer(dt_to_ns(job.created_at)),
        WitValue::Blob(to_blob(&job.created_by)?),
        WitValue::Integer(dt_to_ns(job.updated_at)),
        WitValue::Blob(to_blob(&job.updated_by)?),
        match job.next_fire_at {
            Some(dt) => WitValue::Integer(dt_to_ns(dt)),
            None => WitValue::Null,
        },
    ];
    conn.execute_with_params(
        "INSERT INTO chronos_jobs
          (job_id, namespace, name, revision, state,
           schedule_payload, target_payload, identity_payload,
           policy_payload, placement_payload, metadata_payload,
           created_at, created_by_payload,
           updated_at, updated_by_payload,
           next_fire_at)
         VALUES (?1, ?2, ?3, ?4, ?5,
                 ?6, ?7, ?8, ?9, ?10, ?11,
                 ?12, ?13, ?14, ?15, ?16)",
        &params,
    )
    .map(|_| ())
    .map_err(convert_err)
}

fn insert_revision_wit(conn: &WitConnection, job: &Job) -> Result<(), SchedulerError> {
    let params: Vec<WitValue> = vec![
        WitValue::Text(job.id.to_string()),
        WitValue::Integer(job.revision as i64),
        WitValue::Blob(to_blob(&job.schedule)?),
        WitValue::Blob(to_blob(&job.target)?),
        WitValue::Blob(to_blob(&job.identity)?),
        WitValue::Blob(to_blob(&job.policies)?),
        WitValue::Blob(to_blob(&job.placement)?),
        WitValue::Integer(dt_to_ns(job.updated_at)),
    ];
    conn.execute_with_params(
        "INSERT INTO chronos_job_revisions
          (job_id, revision, schedule_payload, target_payload,
           identity_payload, policy_payload, placement_payload,
           effective_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        &params,
    )
    .map(|_| ())
    .map_err(convert_err)
}

fn read_job_wit(conn: &WitConnection, id: JobId) -> Result<Option<Job>, SchedulerError> {
    let params = vec![WitValue::Text(id.to_string())];
    let result = conn
        .query_with_params(
            "SELECT namespace, name, revision, state,
                    schedule_payload, target_payload, identity_payload,
                    policy_payload, placement_payload, metadata_payload,
                    created_at, created_by_payload,
                    updated_at, updated_by_payload,
                    next_fire_at
             FROM chronos_jobs WHERE job_id = ?1",
            &params,
        )
        .map_err(convert_err)?;
    let Some(row) = result.rows.into_iter().next() else {
        return Ok(None);
    };
    let cols = &row.columns;
    if cols.len() < 15 {
        return Err(SchedulerError::InternalError(format!(
            "chronos_jobs SELECT returned {} columns, expected 15",
            cols.len()
        )));
    }
    let namespace = read_text(&cols[0])?;
    let name = read_text(&cols[1])?;
    let revision = read_i64(&cols[2])? as u64;
    let state = parse_job_state(&read_text(&cols[3])?)?;
    let schedule = from_blob(&read_blob(&cols[4])?)?;
    let target = from_blob(&read_blob(&cols[5])?)?;
    let identity = from_blob(&read_blob(&cols[6])?)?;
    let policies = from_blob(&read_blob(&cols[7])?)?;
    let placement = from_blob(&read_blob(&cols[8])?)?;
    let metadata = from_blob(&read_blob(&cols[9])?)?;
    let created_at = ns_to_dt(read_i64(&cols[10])?);
    let created_by = from_blob(&read_blob(&cols[11])?)?;
    let updated_at = ns_to_dt(read_i64(&cols[12])?);
    let updated_by = from_blob(&read_blob(&cols[13])?)?;
    let next_fire_at = read_i64_opt(&cols[14])?.map(ns_to_dt);
    Ok(Some(Job {
        id,
        namespace,
        name,
        revision,
        state,
        schedule,
        target,
        identity,
        policies,
        placement,
        metadata,
        created_at,
        created_by,
        updated_at,
        updated_by,
        next_fire_at,
    }))
}

// ---------------------------------------------------------------------
// ChronosStore impl
// ---------------------------------------------------------------------

/// Convenience macro for the not-yet-implemented methods. Every stub
/// returns `SchedulerError::InternalError("todo: WitSqliteStore.<name>")`
/// rather than panicking so a partial deployment fails cleanly at the
/// call boundary. Follow-up commits fill each of these in against the
/// same WIT resource API the priority-1 helpers above use — see
/// `store_sqlite.rs` for the native reference implementation.
macro_rules! wit_store_todo {
    ($name:literal) => {
        Err(SchedulerError::InternalError(format!(
            "todo: WitSqliteStore.{} — see docs/design/chronos-wasm32-status.md",
            $name
        )))
    };
}

impl ChronosStore for WitSqliteStore {
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let conn = self.lock()?;
        conn.begin_transaction().map_err(convert_err)?;
        let id = Uuid::now_v7();
        let job_state = if spec.enabled {
            JobState::Enabled
        } else {
            JobState::Paused
        };
        let job = Job {
            id,
            namespace: spec.namespace,
            name: spec.name,
            revision: 1,
            state: job_state,
            schedule: spec.schedule,
            target: spec.target,
            identity: spec.identity,
            policies: spec.policies,
            placement: spec.placement,
            metadata: spec.metadata,
            created_at: now,
            created_by: created_by.clone(),
            updated_at: now,
            updated_by: created_by,
            next_fire_at: None,
        };
        let outcome = (|| -> Result<(), SchedulerError> {
            insert_job_wit(&conn, &job)?;
            insert_revision_wit(&conn, &job)?;
            Ok(())
        })();
        match outcome {
            Ok(()) => {
                conn.commit().map_err(convert_err)?;
                Ok(job)
            }
            Err(e) => {
                // Best-effort rollback. If the sqlink runtime has
                // already dropped the tx (e.g. because the constraint
                // violation auto-rolled back the statement) `rollback`
                // still succeeds against the enclosing transaction.
                let _ = conn.rollback();
                Err(e)
            }
        }
    }

    fn update_job(
        &self,
        _id: JobId,
        _expected_revision: u64,
        _spec: JobSpec,
        _updated_by: PrincipalRef,
        _now: Datetime,
    ) -> Result<Job, SchedulerError> {
        wit_store_todo!("update_job")
    }

    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        let conn = self.lock()?;
        read_job_wit(&conn, id)
    }

    fn get_job_detail(&self, _id: JobId) -> Result<Option<JobDetail>, SchedulerError> {
        wit_store_todo!("get_job_detail")
    }

    fn set_job_state(
        &self,
        _id: JobId,
        _expected_revision: u64,
        _new_state: JobState,
        _updated_by: PrincipalRef,
        _now: Datetime,
    ) -> Result<Job, SchedulerError> {
        wit_store_todo!("set_job_state")
    }

    fn delete_job(&self, _id: JobId, _expected_revision: u64) -> Result<(), SchedulerError> {
        wit_store_todo!("delete_job")
    }

    fn list_jobs(&self, _filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        wit_store_todo!("list_jobs")
    }

    fn scan_due_jobs(
        &self,
        _before: Datetime,
        _limit: u32,
    ) -> Result<Vec<Job>, SchedulerError> {
        wit_store_todo!("scan_due_jobs")
    }

    fn get_revision(
        &self,
        _job_id: JobId,
        _revision: u64,
    ) -> Result<Option<JobRevision>, SchedulerError> {
        wit_store_todo!("get_revision")
    }

    fn materialize_occurrences(
        &self,
        _job_id: JobId,
        _expected_revision: u64,
        _occurrences: Vec<Occurrence>,
        _new_next_fire: Option<Datetime>,
    ) -> Result<Vec<InsertResult>, SchedulerError> {
        wit_store_todo!("materialize_occurrences")
    }

    fn get_occurrence(
        &self,
        _id: OccurrenceId,
    ) -> Result<Option<Occurrence>, SchedulerError> {
        wit_store_todo!("get_occurrence")
    }

    fn list_occurrences(
        &self,
        _job_id: JobId,
        _page: PageRequest,
    ) -> Result<OccurrencePage, SchedulerError> {
        wit_store_todo!("list_occurrences")
    }

    fn set_occurrence_state(
        &self,
        _id: OccurrenceId,
        _state: OccurrenceState,
    ) -> Result<(), SchedulerError> {
        wit_store_todo!("set_occurrence_state")
    }

    fn coalesce_occurrence(
        &self,
        _id: OccurrenceId,
        _count_delta: u64,
    ) -> Result<Occurrence, SchedulerError> {
        wit_store_todo!("coalesce_occurrence")
    }

    fn scan_eligible_occurrences(
        &self,
        _before: Datetime,
        _limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        wit_store_todo!("scan_eligible_occurrences")
    }

    fn create_execution(
        &self,
        _occurrence_id: OccurrenceId,
        _job_id: JobId,
        _attempt_count: u32,
        _next_attempt_at: Option<Datetime>,
        _now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        wit_store_todo!("create_execution")
    }

    fn get_execution(
        &self,
        _id: ExecutionId,
    ) -> Result<Option<Execution>, SchedulerError> {
        wit_store_todo!("get_execution")
    }

    fn mark_execution_running(
        &self,
        _id: ExecutionId,
        _now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        wit_store_todo!("mark_execution_running")
    }

    fn complete_execution(
        &self,
        _id: ExecutionId,
        _state_val: ExecutionState,
        _result: ExecutionResult,
        _now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        wit_store_todo!("complete_execution")
    }

    fn scan_ready_executions(
        &self,
        _before: Datetime,
        _limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        wit_store_todo!("scan_ready_executions")
    }

    fn list_executions_for_occurrence(
        &self,
        _occurrence_id: OccurrenceId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        wit_store_todo!("list_executions_for_occurrence")
    }

    fn has_active_execution_for_job(
        &self,
        _job_id: JobId,
    ) -> Result<bool, SchedulerError> {
        wit_store_todo!("has_active_execution_for_job")
    }

    fn list_active_executions_for_job(
        &self,
        _job_id: JobId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        wit_store_todo!("list_active_executions_for_job")
    }

    fn count_active_executions_for_job(
        &self,
        _job_id: JobId,
    ) -> Result<usize, SchedulerError> {
        wit_store_todo!("count_active_executions_for_job")
    }

    fn scan_all_occurrences(
        &self,
        _limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        wit_store_todo!("scan_all_occurrences")
    }

    fn scan_all_executions(
        &self,
        _limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        wit_store_todo!("scan_all_executions")
    }

    fn scan_all_job_revisions(
        &self,
        _limit: u32,
    ) -> Result<Vec<JobRevision>, SchedulerError> {
        wit_store_todo!("scan_all_job_revisions")
    }

    fn delete_execution(&self, _id: ExecutionId) -> Result<(), SchedulerError> {
        wit_store_todo!("delete_execution")
    }

    fn delete_occurrence(&self, _id: OccurrenceId) -> Result<(), SchedulerError> {
        wit_store_todo!("delete_occurrence")
    }
}
