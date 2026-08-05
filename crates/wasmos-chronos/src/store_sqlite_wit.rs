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

#![cfg(target_arch = "wasm32")]

use std::sync::{Arc, Mutex};

use uuid::Uuid;

use crate::store::{
    ChronosStore, InsertResult, JobPage, JobsFilter, OccurrencePage,
};
use crate::types::{
    Datetime, Execution, ExecutionId, ExecutionResult, ExecutionState, Job, JobDetail, JobId,
    JobPolicies, JobRevision, JobSpec, JobState, JobSummary, Occurrence, OccurrenceId,
    OccurrenceState, OccurrenceSummary, PageInfo, PageRequest, PrincipalRef, SchedulerError,
};

// ---------------------------------------------------------------------
// wit-bindgen generated bindings for `sqlink:wasm@0.1.0/high-level`
// ---------------------------------------------------------------------

mod bindings {
    wit_bindgen::generate!({
        inline: r#"
            package wasmos:chronos-wit-store@0.1.0;

            world wit-sqlite-store {
                import sqlink:wasm/high-level@0.1.0;
            }
        "#,
        path: "../../wit/deps/sqlink-wasm",
        generate_all,
    });
}

use bindings::sqlink::wasm::high_level::{
    Connection as WitConnection, DatabaseError as WitDatabaseError, OpenMode as WitOpenMode,
    Row as WitRow, Value as WitValue,
};

// ---------------------------------------------------------------------
// Schema — shared verbatim with the native store
// ---------------------------------------------------------------------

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
// Datetime <-> INTEGER nanoseconds helpers
// ---------------------------------------------------------------------

fn dt_to_ns(dt: Datetime) -> i64 {
    dt.seconds
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(dt.nanoseconds))
}

fn ns_to_dt(ns: i64) -> Datetime {
    let seconds = ns.div_euclid(1_000_000_000);
    let nanos = ns.rem_euclid(1_000_000_000);
    Datetime {
        seconds,
        nanoseconds: u32::try_from(nanos).unwrap_or(0),
    }
}

fn opt_dt_to_ns(dt: Option<Datetime>) -> Option<i64> {
    dt.map(dt_to_ns)
}

fn wit_opt_ns(v: Option<Datetime>) -> WitValue {
    match v {
        Some(dt) => WitValue::Integer(dt_to_ns(dt)),
        None => WitValue::Null,
    }
}

// ---------------------------------------------------------------------
// Error mapping
// ---------------------------------------------------------------------

const SQLITE_CONSTRAINT_UNIQUE: i32 = 2067;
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

fn read_uuid(v: &WitValue) -> Result<Uuid, SchedulerError> {
    let s = read_text(v)?;
    Uuid::parse_str(&s).map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))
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

fn parse_occurrence_state(s: &str) -> Result<OccurrenceState, SchedulerError> {
    match s {
        "pending" => Ok(OccurrenceState::Pending),
        "eligible" => Ok(OccurrenceState::Eligible),
        "claimed" => Ok(OccurrenceState::Claimed),
        "running" => Ok(OccurrenceState::Running),
        "retry-wait" => Ok(OccurrenceState::RetryWait),
        "succeeded" => Ok(OccurrenceState::Succeeded),
        "failed" => Ok(OccurrenceState::Failed),
        "skipped" => Ok(OccurrenceState::Skipped),
        "cancelled" => Ok(OccurrenceState::Cancelled),
        "expired" => Ok(OccurrenceState::Expired),
        "blocked" => Ok(OccurrenceState::Blocked),
        _ => Err(SchedulerError::InternalError(format!(
            "unknown occurrence state '{s}'"
        ))),
    }
}

fn occurrence_state_str(s: OccurrenceState) -> &'static str {
    match s {
        OccurrenceState::Pending => "pending",
        OccurrenceState::Eligible => "eligible",
        OccurrenceState::Claimed => "claimed",
        OccurrenceState::Running => "running",
        OccurrenceState::RetryWait => "retry-wait",
        OccurrenceState::Succeeded => "succeeded",
        OccurrenceState::Failed => "failed",
        OccurrenceState::Skipped => "skipped",
        OccurrenceState::Cancelled => "cancelled",
        OccurrenceState::Expired => "expired",
        OccurrenceState::Blocked => "blocked",
    }
}

fn parse_execution_state(s: &str) -> Result<ExecutionState, SchedulerError> {
    match s {
        "pending" => Ok(ExecutionState::Pending),
        "claimed" => Ok(ExecutionState::Claimed),
        "running" => Ok(ExecutionState::Running),
        "succeeded" => Ok(ExecutionState::Succeeded),
        "failed" => Ok(ExecutionState::Failed),
        "cancelled" => Ok(ExecutionState::Cancelled),
        "expired" => Ok(ExecutionState::Expired),
        _ => Err(SchedulerError::InternalError(format!(
            "unknown execution state '{s}'"
        ))),
    }
}

fn execution_state_str(s: ExecutionState) -> &'static str {
    match s {
        ExecutionState::Pending => "pending",
        ExecutionState::Claimed => "claimed",
        ExecutionState::Running => "running",
        ExecutionState::Succeeded => "succeeded",
        ExecutionState::Failed => "failed",
        ExecutionState::Cancelled => "cancelled",
        ExecutionState::Expired => "expired",
    }
}

// ---------------------------------------------------------------------
// Job summary/spec builders
// ---------------------------------------------------------------------

fn build_summary(job: &Job) -> JobSummary {
    JobSummary {
        id: job.id,
        namespace: job.namespace.clone(),
        name: job.name.clone(),
        revision: job.revision,
        state: job.state,
        next_fire_at: job.next_fire_at,
        created_at: job.created_at,
        updated_at: job.updated_at,
    }
}

fn build_spec(job: &Job) -> JobSpec {
    JobSpec {
        namespace: job.namespace.clone(),
        name: job.name.clone(),
        schedule: job.schedule.clone(),
        target: job.target.clone(),
        identity: job.identity.clone(),
        policies: job.policies.clone(),
        placement: job.placement.clone(),
        metadata: job.metadata.clone(),
        enabled: matches!(job.state, JobState::Enabled),
    }
}

// ---------------------------------------------------------------------
// Transaction RAII guard
// ---------------------------------------------------------------------

struct WitTx<'a> {
    conn: &'a WitConnection,
    committed: bool,
}

impl<'a> WitTx<'a> {
    fn begin(conn: &'a WitConnection) -> Result<Self, SchedulerError> {
        conn.begin_transaction().map_err(convert_err)?;
        Ok(Self {
            conn,
            committed: false,
        })
    }

    fn commit(mut self) -> Result<(), SchedulerError> {
        self.conn.commit().map_err(convert_err)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for WitTx<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.conn.rollback();
        }
    }
}

// ---------------------------------------------------------------------
// WitSqliteStore
// ---------------------------------------------------------------------

/// wasm32-only SQLite-backed [`ChronosStore`] consuming SQLite as a
/// WIT-imported component resource.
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
// is possible.
#[allow(unsafe_code)]
unsafe impl Send for WitSqliteStore {}
#[allow(unsafe_code)]
unsafe impl Sync for WitSqliteStore {}

impl WitSqliteStore {
    pub fn open(path: &str) -> Result<Self, SchedulerError> {
        let conn = WitConnection::new(path, WitOpenMode::ReadWriteCreate);
        Self::finish_open(conn)
    }

    pub fn open_in_memory() -> Result<Self, SchedulerError> {
        let conn = WitConnection::new(":memory:", WitOpenMode::Memory);
        Self::finish_open(conn)
    }

    fn finish_open(conn: WitConnection) -> Result<Self, SchedulerError> {
        // WIT `execute` runs one statement at a time; SCHEMA_V1
        // contains no string literals with embedded semicolons, so
        // splitting on `;` is safe.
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
// Row decoders
// ---------------------------------------------------------------------

fn decode_execution_row(row: &WitRow) -> Result<Execution, SchedulerError> {
    let cols = &row.columns;
    if cols.len() < 9 {
        return Err(SchedulerError::InternalError(format!(
            "chronos_executions SELECT returned {} columns, expected 9",
            cols.len()
        )));
    }
    let id = read_uuid(&cols[0])?;
    let occurrence_id = read_uuid(&cols[1])?;
    let job_id = read_uuid(&cols[2])?;
    let state = parse_execution_state(&read_text(&cols[3])?)?;
    let attempt_count = u32::try_from(read_i64(&cols[4])?).unwrap_or(0);
    let started_at = read_i64_opt(&cols[5])?.map(ns_to_dt);
    let completed_at = read_i64_opt(&cols[6])?.map(ns_to_dt);
    let next_attempt_at = read_i64_opt(&cols[7])?.map(ns_to_dt);
    let result = match &cols[8] {
        WitValue::Null => None,
        WitValue::Blob(b) => Some(from_blob::<ExecutionResult>(b)?),
        other => {
            return Err(SchedulerError::InternalError(format!(
                "expected nullable BLOB for result_payload, got {other:?}"
            )));
        }
    };
    Ok(Execution {
        id,
        occurrence_id,
        job_id,
        state,
        attempt_count,
        assigned_worker: None,
        claim_id: None,
        started_at,
        completed_at,
        next_attempt_at,
        result,
    })
}

fn decode_occurrence_row_full(row: &WitRow) -> Result<Occurrence, SchedulerError> {
    let cols = &row.columns;
    if cols.len() < 9 {
        return Err(SchedulerError::InternalError(format!(
            "chronos_occurrences SELECT returned {} columns, expected 9",
            cols.len()
        )));
    }
    Ok(Occurrence {
        id: read_uuid(&cols[0])?,
        job_id: read_uuid(&cols[1])?,
        job_revision: read_i64(&cols[2])? as u64,
        scheduled_at: ns_to_dt(read_i64(&cols[3])?),
        eligible_at: ns_to_dt(read_i64(&cols[4])?),
        deadline_at: read_i64_opt(&cols[5])?.map(ns_to_dt),
        state: parse_occurrence_state(&read_text(&cols[6])?)?,
        coalesced_count: read_i64(&cols[7])? as u64,
        created_at: ns_to_dt(read_i64(&cols[8])?),
    })
}

// ---------------------------------------------------------------------
// Insert / read helpers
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
        wit_opt_ns(job.next_fire_at),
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
    Ok(Some(Job {
        id,
        namespace: read_text(&cols[0])?,
        name: read_text(&cols[1])?,
        revision: read_i64(&cols[2])? as u64,
        state: parse_job_state(&read_text(&cols[3])?)?,
        schedule: from_blob(&read_blob(&cols[4])?)?,
        target: from_blob(&read_blob(&cols[5])?)?,
        identity: from_blob(&read_blob(&cols[6])?)?,
        policies: from_blob::<JobPolicies>(&read_blob(&cols[7])?)?,
        placement: from_blob(&read_blob(&cols[8])?)?,
        metadata: from_blob(&read_blob(&cols[9])?)?,
        created_at: ns_to_dt(read_i64(&cols[10])?),
        created_by: from_blob(&read_blob(&cols[11])?)?,
        updated_at: ns_to_dt(read_i64(&cols[12])?),
        updated_by: from_blob(&read_blob(&cols[13])?)?,
        next_fire_at: read_i64_opt(&cols[14])?.map(ns_to_dt),
    }))
}

fn read_execution_wit(
    conn: &WitConnection,
    id: ExecutionId,
) -> Result<Option<Execution>, SchedulerError> {
    let params = vec![WitValue::Text(id.to_string())];
    let result = conn
        .query_with_params(
            "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                    started_at, completed_at, next_attempt_at, result_payload
             FROM chronos_executions WHERE execution_id = ?1",
            &params,
        )
        .map_err(convert_err)?;
    match result.rows.into_iter().next() {
        None => Ok(None),
        Some(row) => Ok(Some(decode_execution_row(&row)?)),
    }
}

// ---------------------------------------------------------------------
// ChronosStore impl
// ---------------------------------------------------------------------

impl ChronosStore for WitSqliteStore {
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let conn = self.lock()?;
        let tx = WitTx::begin(&conn)?;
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
        insert_job_wit(&conn, &job)?;
        insert_revision_wit(&conn, &job)?;
        tx.commit()?;
        Ok(job)
    }

    fn update_job(
        &self,
        id: JobId,
        expected_revision: u64,
        spec: JobSpec,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let conn = self.lock()?;
        let tx = WitTx::begin(&conn)?;
        let existing = read_job_wit(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        if matches!(
            existing.state,
            JobState::Completed | JobState::Failed | JobState::Deleted
        ) {
            return Err(SchedulerError::Conflict(format!(
                "job {} is in terminal state {} and cannot be updated",
                id, existing.state
            )));
        }
        let new_state = if spec.enabled {
            JobState::Enabled
        } else {
            JobState::Paused
        };
        let new_revision = existing.revision + 1;
        let new_job = Job {
            id,
            namespace: spec.namespace,
            name: spec.name,
            revision: new_revision,
            state: new_state,
            schedule: spec.schedule,
            target: spec.target,
            identity: spec.identity,
            policies: spec.policies,
            placement: spec.placement,
            metadata: spec.metadata,
            created_at: existing.created_at,
            created_by: existing.created_by,
            updated_at: now,
            updated_by,
            next_fire_at: existing.next_fire_at,
        };
        conn.execute_with_params(
            "DELETE FROM chronos_jobs WHERE job_id = ?1",
            &[WitValue::Text(id.to_string())],
        )
        .map_err(convert_err)?;
        insert_job_wit(&conn, &new_job)?;
        insert_revision_wit(&conn, &new_job)?;
        tx.commit()?;
        Ok(new_job)
    }

    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        let conn = self.lock()?;
        read_job_wit(&conn, id)
    }

    fn get_job_detail(&self, id: JobId) -> Result<Option<JobDetail>, SchedulerError> {
        let conn = self.lock()?;
        let Some(job) = read_job_wit(&conn, id)? else {
            return Ok(None);
        };
        Ok(Some(JobDetail {
            summary: build_summary(&job),
            spec: build_spec(&job),
            blocked_reason: None,
        }))
    }

    fn set_job_state(
        &self,
        id: JobId,
        expected_revision: u64,
        new_state: JobState,
        updated_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let conn = self.lock()?;
        let tx = WitTx::begin(&conn)?;
        let existing = read_job_wit(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        let updated = Job {
            state: new_state,
            revision: existing.revision + 1,
            updated_at: now,
            updated_by,
            ..existing
        };
        let params: Vec<WitValue> = vec![
            WitValue::Text(new_state.to_string()),
            WitValue::Integer(updated.revision as i64),
            WitValue::Integer(dt_to_ns(now)),
            WitValue::Blob(to_blob(&updated.updated_by)?),
            WitValue::Text(id.to_string()),
        ];
        conn.execute_with_params(
            "UPDATE chronos_jobs
             SET state = ?1, revision = ?2,
                 updated_at = ?3, updated_by_payload = ?4
             WHERE job_id = ?5",
            &params,
        )
        .map_err(convert_err)?;
        insert_revision_wit(&conn, &updated)?;
        tx.commit()?;
        Ok(updated)
    }

    fn delete_job(&self, id: JobId, expected_revision: u64) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let tx = WitTx::begin(&conn)?;
        let existing = read_job_wit(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        conn.execute_with_params(
            "DELETE FROM chronos_jobs WHERE job_id = ?1",
            &[WitValue::Text(id.to_string())],
        )
        .map_err(convert_err)?;
        tx.commit()?;
        Ok(())
    }

    fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        let conn = self.lock()?;
        let mut sql = String::from(
            "SELECT job_id, namespace, name, revision, state,
                    created_at, updated_at, next_fire_at
             FROM chronos_jobs WHERE 1=1",
        );
        let mut params: Vec<WitValue> = Vec::new();
        if let Some(ns) = &filter.namespace {
            params.push(WitValue::Text(ns.clone()));
            sql.push_str(&format!(" AND namespace = ?{}", params.len()));
        }
        if let Some(state) = filter.state {
            params.push(WitValue::Text(state.to_string()));
            sql.push_str(&format!(" AND state = ?{}", params.len()));
        }
        sql.push_str(" ORDER BY namespace, name");
        let result = conn
            .query_with_params(&sql, &params)
            .map_err(convert_err)?;
        let mut all: Vec<JobSummary> = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            let cols = &row.columns;
            if cols.len() < 8 {
                return Err(SchedulerError::InternalError(format!(
                    "chronos_jobs list SELECT returned {} columns, expected 8",
                    cols.len()
                )));
            }
            all.push(JobSummary {
                id: read_uuid(&cols[0])?,
                namespace: read_text(&cols[1])?,
                name: read_text(&cols[2])?,
                revision: read_i64(&cols[3])? as u64,
                state: parse_job_state(&read_text(&cols[4])?)?,
                created_at: ns_to_dt(read_i64(&cols[5])?),
                updated_at: ns_to_dt(read_i64(&cols[6])?),
                next_fire_at: read_i64_opt(&cols[7])?.map(ns_to_dt),
            });
        }
        let page = filter.page.unwrap_or(PageRequest {
            cursor: None,
            limit: 50,
        });
        let start = page
            .cursor
            .as_ref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0);
        let limit = usize::try_from(page.limit).unwrap_or(usize::MAX);
        let end = start.saturating_add(limit).min(all.len());
        let slice = &all[start.min(all.len())..end];
        let next_cursor = if end < all.len() {
            Some(end.to_string())
        } else {
            None
        };
        Ok(JobPage {
            jobs: slice.to_vec(),
            page: PageInfo { next_cursor },
        })
    }

    fn scan_due_jobs(&self, before: Datetime, limit: u32) -> Result<Vec<Job>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![
            WitValue::Integer(dt_to_ns(before)),
            WitValue::Integer(i64::from(limit)),
        ];
        let result = conn
            .query_with_params(
                "SELECT job_id
                 FROM chronos_jobs
                 WHERE state = 'enabled' AND next_fire_at IS NOT NULL
                       AND next_fire_at <= ?1
                 ORDER BY next_fire_at ASC LIMIT ?2",
                &params,
            )
            .map_err(convert_err)?;
        let mut ids: Vec<JobId> = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            ids.push(read_uuid(&row.columns[0])?);
        }
        let mut jobs = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(job) = read_job_wit(&conn, id)? {
                jobs.push(job);
            }
        }
        Ok(jobs)
    }

    fn get_revision(
        &self,
        job_id: JobId,
        revision: u64,
    ) -> Result<Option<JobRevision>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![
            WitValue::Text(job_id.to_string()),
            WitValue::Integer(revision as i64),
        ];
        let result = conn
            .query_with_params(
                "SELECT schedule_payload, target_payload, identity_payload,
                        policy_payload, placement_payload, effective_at
                 FROM chronos_job_revisions
                 WHERE job_id = ?1 AND revision = ?2",
                &params,
            )
            .map_err(convert_err)?;
        let Some(row) = result.rows.into_iter().next() else {
            return Ok(None);
        };
        let cols = &row.columns;
        if cols.len() < 6 {
            return Err(SchedulerError::InternalError(format!(
                "chronos_job_revisions SELECT returned {} columns, expected 6",
                cols.len()
            )));
        }
        Ok(Some(JobRevision {
            job_id,
            revision,
            schedule: from_blob(&read_blob(&cols[0])?)?,
            target: from_blob(&read_blob(&cols[1])?)?,
            identity: from_blob(&read_blob(&cols[2])?)?,
            policies: from_blob(&read_blob(&cols[3])?)?,
            placement: from_blob(&read_blob(&cols[4])?)?,
            effective_at: ns_to_dt(read_i64(&cols[5])?),
        }))
    }

    fn materialize_occurrences(
        &self,
        job_id: JobId,
        expected_revision: u64,
        occurrences: Vec<Occurrence>,
        new_next_fire: Option<Datetime>,
    ) -> Result<Vec<InsertResult>, SchedulerError> {
        let conn = self.lock()?;
        let tx = WitTx::begin(&conn)?;
        let existing = read_job_wit(&conn, job_id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {job_id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {} (planner cursor stale)",
                job_id, existing.revision, expected_revision
            )));
        }
        let mut results = Vec::with_capacity(occurrences.len());
        for occ in &occurrences {
            let params: Vec<WitValue> = vec![
                WitValue::Text(occ.id.to_string()),
                WitValue::Text(occ.job_id.to_string()),
                WitValue::Integer(occ.job_revision as i64),
                WitValue::Integer(dt_to_ns(occ.scheduled_at)),
                WitValue::Integer(dt_to_ns(occ.eligible_at)),
                wit_opt_ns(occ.deadline_at),
                WitValue::Text(occurrence_state_str(occ.state).to_string()),
                WitValue::Integer(occ.coalesced_count as i64),
                WitValue::Integer(dt_to_ns(occ.created_at)),
            ];
            let exec = conn
                .execute_with_params(
                    "INSERT OR IGNORE INTO chronos_occurrences
                      (occurrence_id, job_id, job_revision,
                       scheduled_at, eligible_at, deadline_at,
                       state, coalesced_count, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    &params,
                )
                .map_err(convert_err)?;
            results.push(if exec.changes == 1 {
                InsertResult::Inserted
            } else {
                InsertResult::AlreadyExists
            });
        }
        let params: Vec<WitValue> = vec![
            match opt_dt_to_ns(new_next_fire) {
                Some(v) => WitValue::Integer(v),
                None => WitValue::Null,
            },
            WitValue::Text(job_id.to_string()),
        ];
        conn.execute_with_params(
            "UPDATE chronos_jobs SET next_fire_at = ?1 WHERE job_id = ?2",
            &params,
        )
        .map_err(convert_err)?;
        tx.commit()?;
        Ok(results)
    }

    fn get_occurrence(&self, id: OccurrenceId) -> Result<Option<Occurrence>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Text(id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT job_id, job_revision, scheduled_at, eligible_at,
                        deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences WHERE occurrence_id = ?1",
                &params,
            )
            .map_err(convert_err)?;
        let Some(row) = result.rows.into_iter().next() else {
            return Ok(None);
        };
        let cols = &row.columns;
        if cols.len() < 8 {
            return Err(SchedulerError::InternalError(format!(
                "chronos_occurrences SELECT returned {} columns, expected 8",
                cols.len()
            )));
        }
        Ok(Some(Occurrence {
            id,
            job_id: read_uuid(&cols[0])?,
            job_revision: read_i64(&cols[1])? as u64,
            scheduled_at: ns_to_dt(read_i64(&cols[2])?),
            eligible_at: ns_to_dt(read_i64(&cols[3])?),
            deadline_at: read_i64_opt(&cols[4])?.map(ns_to_dt),
            state: parse_occurrence_state(&read_text(&cols[5])?)?,
            coalesced_count: read_i64(&cols[6])? as u64,
            created_at: ns_to_dt(read_i64(&cols[7])?),
        }))
    }

    fn list_occurrences(
        &self,
        job_id: JobId,
        page: PageRequest,
    ) -> Result<OccurrencePage, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Text(job_id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT occurrence_id, job_revision, scheduled_at, eligible_at,
                        state, coalesced_count
                 FROM chronos_occurrences
                 WHERE job_id = ?1
                 ORDER BY scheduled_at DESC",
                &params,
            )
            .map_err(convert_err)?;
        let mut all: Vec<OccurrenceSummary> = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            let cols = &row.columns;
            if cols.len() < 6 {
                return Err(SchedulerError::InternalError(format!(
                    "occurrence list SELECT returned {} columns, expected 6",
                    cols.len()
                )));
            }
            all.push(OccurrenceSummary {
                id: read_uuid(&cols[0])?,
                job_id,
                job_revision: read_i64(&cols[1])? as u64,
                scheduled_at: ns_to_dt(read_i64(&cols[2])?),
                eligible_at: ns_to_dt(read_i64(&cols[3])?),
                state: parse_occurrence_state(&read_text(&cols[4])?)?,
                coalesced_count: read_i64(&cols[5])? as u64,
            });
        }
        let start = page
            .cursor
            .as_ref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0);
        let limit = usize::try_from(page.limit).unwrap_or(usize::MAX);
        let end = start.saturating_add(limit).min(all.len());
        let slice = &all[start.min(all.len())..end];
        let next_cursor = if end < all.len() {
            Some(end.to_string())
        } else {
            None
        };
        Ok(OccurrencePage {
            occurrences: slice.to_vec(),
            page: PageInfo { next_cursor },
        })
    }

    fn set_occurrence_state(
        &self,
        id: OccurrenceId,
        state: OccurrenceState,
    ) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let params = vec![
            WitValue::Text(occurrence_state_str(state).to_string()),
            WitValue::Text(id.to_string()),
        ];
        let exec = conn
            .execute_with_params(
                "UPDATE chronos_occurrences SET state = ?1 WHERE occurrence_id = ?2",
                &params,
            )
            .map_err(convert_err)?;
        if exec.changes == 0 {
            return Err(SchedulerError::NotFound(format!("occurrence {id}")));
        }
        Ok(())
    }

    fn coalesce_occurrence(
        &self,
        id: OccurrenceId,
        count_delta: u64,
    ) -> Result<Occurrence, SchedulerError> {
        let conn = self.lock()?;
        let delta_i64 = i64::try_from(count_delta).unwrap_or(i64::MAX);
        let params = vec![
            WitValue::Integer(delta_i64),
            WitValue::Text(id.to_string()),
        ];
        let exec = conn
            .execute_with_params(
                "UPDATE chronos_occurrences
                 SET coalesced_count = coalesced_count + ?1
                 WHERE occurrence_id = ?2",
                &params,
            )
            .map_err(convert_err)?;
        if exec.changes == 0 {
            return Err(SchedulerError::NotFound(format!("occurrence {id}")));
        }
        // Read back the updated row under the same lock hold.
        let params = vec![WitValue::Text(id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT job_id, job_revision, scheduled_at, eligible_at,
                        deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences WHERE occurrence_id = ?1",
                &params,
            )
            .map_err(convert_err)?;
        let Some(row) = result.rows.into_iter().next() else {
            return Err(SchedulerError::NotFound(format!(
                "occurrence {id} after coalesce"
            )));
        };
        let cols = &row.columns;
        if cols.len() < 8 {
            return Err(SchedulerError::InternalError(format!(
                "chronos_occurrences readback returned {} columns, expected 8",
                cols.len()
            )));
        }
        Ok(Occurrence {
            id,
            job_id: read_uuid(&cols[0])?,
            job_revision: read_i64(&cols[1])? as u64,
            scheduled_at: ns_to_dt(read_i64(&cols[2])?),
            eligible_at: ns_to_dt(read_i64(&cols[3])?),
            deadline_at: read_i64_opt(&cols[4])?.map(ns_to_dt),
            state: parse_occurrence_state(&read_text(&cols[5])?)?,
            coalesced_count: read_i64(&cols[6])? as u64,
            created_at: ns_to_dt(read_i64(&cols[7])?),
        })
    }

    fn scan_eligible_occurrences(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![
            WitValue::Integer(dt_to_ns(before)),
            WitValue::Integer(i64::from(limit)),
        ];
        let result = conn
            .query_with_params(
                "SELECT occurrence_id, job_id, job_revision, scheduled_at,
                        eligible_at, deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences
                 WHERE state = 'pending' AND eligible_at <= ?1
                 ORDER BY eligible_at ASC LIMIT ?2",
                &params,
            )
            .map_err(convert_err)?;
        let mut out = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            out.push(decode_occurrence_row_full(row)?);
        }
        Ok(out)
    }

    fn create_execution(
        &self,
        occurrence_id: OccurrenceId,
        job_id: JobId,
        attempt_count: u32,
        next_attempt_at: Option<Datetime>,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        let conn = self.lock()?;
        let exec = Execution {
            id: Uuid::now_v7(),
            occurrence_id,
            job_id,
            state: ExecutionState::Pending,
            attempt_count,
            assigned_worker: None,
            claim_id: None,
            started_at: None,
            completed_at: None,
            next_attempt_at,
            result: None,
        };
        let params: Vec<WitValue> = vec![
            WitValue::Text(exec.id.to_string()),
            WitValue::Text(occurrence_id.to_string()),
            WitValue::Text(job_id.to_string()),
            WitValue::Text(execution_state_str(ExecutionState::Pending).to_string()),
            WitValue::Integer(i64::from(attempt_count)),
            wit_opt_ns(next_attempt_at),
            WitValue::Integer(dt_to_ns(now)),
        ];
        conn.execute_with_params(
            "INSERT INTO chronos_executions
              (execution_id, occurrence_id, job_id, state, attempt_count,
               started_at, completed_at, next_attempt_at, result_payload,
               created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, NULL, ?7)",
            &params,
        )
        .map_err(convert_err)?;
        Ok(exec)
    }

    fn insert_execution(&self, exec: Execution) -> Result<InsertResult, SchedulerError> {
        // ADR-0015 §S7 accept-path INSERT — WIT-side twin of
        // `SqliteStore::insert_execution`. Same idempotency semantics:
        // a PK collision on `execution_id` returns
        // `InsertResult::AlreadyExists` rather than surfacing the
        // constraint violation. Same S1 field-drop story for
        // `assigned_worker` + `claim_id` (no columns).
        let conn = self.lock()?;
        let created_at = exec
            .started_at
            .or(exec.next_attempt_at)
            .unwrap_or(Datetime::from_unix_secs(0));
        let params: Vec<WitValue> = vec![
            WitValue::Text(exec.id.to_string()),
            WitValue::Text(exec.occurrence_id.to_string()),
            WitValue::Text(exec.job_id.to_string()),
            WitValue::Text(execution_state_str(exec.state).to_string()),
            WitValue::Integer(i64::from(exec.attempt_count)),
            wit_opt_ns(exec.started_at),
            wit_opt_ns(exec.completed_at),
            wit_opt_ns(exec.next_attempt_at),
            match &exec.result {
                Some(r) => WitValue::Blob(to_blob(r)?),
                None => WitValue::Null,
            },
            WitValue::Integer(dt_to_ns(created_at)),
        ];
        match conn.execute_with_params(
            "INSERT INTO chronos_executions
              (execution_id, occurrence_id, job_id, state, attempt_count,
               started_at, completed_at, next_attempt_at, result_payload,
               created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            &params,
        ) {
            Ok(_) => Ok(InsertResult::Inserted),
            Err(e) => match convert_err(e) {
                SchedulerError::Conflict(_) => Ok(InsertResult::AlreadyExists),
                other => Err(other),
            },
        }
    }

    fn get_execution(&self, id: ExecutionId) -> Result<Option<Execution>, SchedulerError> {
        let conn = self.lock()?;
        read_execution_wit(&conn, id)
    }

    fn mark_execution_running(
        &self,
        id: ExecutionId,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![
            WitValue::Integer(dt_to_ns(now)),
            WitValue::Text(id.to_string()),
        ];
        let exec = conn
            .execute_with_params(
                "UPDATE chronos_executions
                 SET state = 'running', started_at = ?1
                 WHERE execution_id = ?2",
                &params,
            )
            .map_err(convert_err)?;
        if exec.changes == 0 {
            return Err(SchedulerError::NotFound(format!("execution {id}")));
        }
        read_execution_wit(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id} after mark_running")))
    }

    fn complete_execution(
        &self,
        id: ExecutionId,
        state_val: ExecutionState,
        result: ExecutionResult,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        if !matches!(
            state_val,
            ExecutionState::Succeeded
                | ExecutionState::Failed
                | ExecutionState::Cancelled
                | ExecutionState::Expired
        ) {
            return Err(SchedulerError::InvalidPolicy(format!(
                "complete_execution requires a terminal state, got {state_val:?}"
            )));
        }
        let conn = self.lock()?;
        let params = vec![
            WitValue::Text(execution_state_str(state_val).to_string()),
            WitValue::Integer(dt_to_ns(now)),
            WitValue::Blob(to_blob(&result)?),
            WitValue::Text(id.to_string()),
        ];
        let exec = conn
            .execute_with_params(
                "UPDATE chronos_executions
                 SET state = ?1, completed_at = ?2, result_payload = ?3
                 WHERE execution_id = ?4",
                &params,
            )
            .map_err(convert_err)?;
        if exec.changes == 0 {
            return Err(SchedulerError::NotFound(format!("execution {id}")));
        }
        read_execution_wit(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id} after complete")))
    }

    fn scan_ready_executions(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![
            WitValue::Integer(dt_to_ns(before)),
            WitValue::Integer(i64::from(limit)),
        ];
        let result = conn
            .query_with_params(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 WHERE state = 'pending'
                       AND (next_attempt_at IS NULL OR next_attempt_at <= ?1)
                 ORDER BY next_attempt_at ASC NULLS FIRST
                 LIMIT ?2",
                &params,
            )
            .map_err(convert_err)?;
        let mut out = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            out.push(decode_execution_row(row)?);
        }
        Ok(out)
    }

    fn list_executions_for_occurrence(
        &self,
        occurrence_id: OccurrenceId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Text(occurrence_id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 WHERE occurrence_id = ?1
                 ORDER BY attempt_count ASC",
                &params,
            )
            .map_err(convert_err)?;
        let mut out = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            out.push(decode_execution_row(row)?);
        }
        Ok(out)
    }

    fn has_active_execution_for_job(
        &self,
        job_id: JobId,
    ) -> Result<bool, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Text(job_id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT 1 FROM chronos_executions
                 WHERE job_id = ?1
                       AND state IN ('pending', 'claimed', 'running')
                 LIMIT 1",
                &params,
            )
            .map_err(convert_err)?;
        Ok(!result.rows.is_empty())
    }

    fn list_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Text(job_id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 WHERE job_id = ?1
                       AND state IN ('pending', 'claimed', 'running')",
                &params,
            )
            .map_err(convert_err)?;
        let mut out = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            out.push(decode_execution_row(row)?);
        }
        Ok(out)
    }

    fn count_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<usize, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Text(job_id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT COUNT(*) FROM chronos_executions
                 WHERE job_id = ?1
                       AND state IN ('pending', 'claimed', 'running')",
                &params,
            )
            .map_err(convert_err)?;
        match result.rows.into_iter().next() {
            Some(row) => {
                let n = read_i64(&row.columns[0])?;
                Ok(usize::try_from(n).unwrap_or(0))
            }
            None => Ok(0),
        }
    }

    fn scan_all_occurrences(
        &self,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Integer(i64::from(limit))];
        let result = conn
            .query_with_params(
                "SELECT occurrence_id, job_id, job_revision, scheduled_at,
                        eligible_at, deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences
                 ORDER BY scheduled_at DESC LIMIT ?1",
                &params,
            )
            .map_err(convert_err)?;
        let mut out = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            out.push(decode_occurrence_row_full(row)?);
        }
        Ok(out)
    }

    fn scan_all_executions(
        &self,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Integer(i64::from(limit))];
        let result = conn
            .query_with_params(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 ORDER BY started_at DESC NULLS LAST, created_at DESC
                 LIMIT ?1",
                &params,
            )
            .map_err(convert_err)?;
        let mut out = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            out.push(decode_execution_row(row)?);
        }
        Ok(out)
    }

    fn scan_all_job_revisions(
        &self,
        limit: u32,
    ) -> Result<Vec<JobRevision>, SchedulerError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Integer(i64::from(limit))];
        let result = conn
            .query_with_params(
                "SELECT job_id, revision, schedule_payload, target_payload,
                        identity_payload, policy_payload, placement_payload,
                        effective_at
                 FROM chronos_job_revisions
                 ORDER BY effective_at DESC, job_id DESC, revision DESC
                 LIMIT ?1",
                &params,
            )
            .map_err(convert_err)?;
        let mut out = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            let cols = &row.columns;
            if cols.len() < 8 {
                return Err(SchedulerError::InternalError(format!(
                    "chronos_job_revisions SELECT returned {} columns, expected 8",
                    cols.len()
                )));
            }
            out.push(JobRevision {
                job_id: read_uuid(&cols[0])?,
                revision: read_i64(&cols[1])? as u64,
                schedule: from_blob(&read_blob(&cols[2])?)?,
                target: from_blob(&read_blob(&cols[3])?)?,
                identity: from_blob(&read_blob(&cols[4])?)?,
                policies: from_blob(&read_blob(&cols[5])?)?,
                placement: from_blob(&read_blob(&cols[6])?)?,
                effective_at: ns_to_dt(read_i64(&cols[7])?),
            });
        }
        Ok(out)
    }

    fn delete_execution(&self, id: ExecutionId) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let tx = WitTx::begin(&conn)?;
        // Precondition: refuse to delete an active execution.
        let params = vec![WitValue::Text(id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT state FROM chronos_executions WHERE execution_id = ?1",
                &params,
            )
            .map_err(convert_err)?;
        let Some(row) = result.rows.into_iter().next() else {
            return Err(SchedulerError::NotFound(format!("execution {id}")));
        };
        let state = parse_execution_state(&read_text(&row.columns[0])?)?;
        if matches!(
            state,
            ExecutionState::Pending | ExecutionState::Claimed | ExecutionState::Running
        ) {
            return Err(SchedulerError::Conflict(format!(
                "execution {id} is in active state {state:?}; retention refuses to delete live work"
            )));
        }
        conn.execute_with_params(
            "DELETE FROM chronos_executions WHERE execution_id = ?1",
            &[WitValue::Text(id.to_string())],
        )
        .map_err(convert_err)?;
        tx.commit()?;
        Ok(())
    }

    fn delete_occurrence(&self, id: OccurrenceId) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let tx = WitTx::begin(&conn)?;
        let params = vec![WitValue::Text(id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT state FROM chronos_occurrences WHERE occurrence_id = ?1",
                &params,
            )
            .map_err(convert_err)?;
        let Some(row) = result.rows.into_iter().next() else {
            return Err(SchedulerError::NotFound(format!("occurrence {id}")));
        };
        let state = parse_occurrence_state(&read_text(&row.columns[0])?)?;
        if matches!(
            state,
            OccurrenceState::Pending
                | OccurrenceState::Eligible
                | OccurrenceState::Claimed
                | OccurrenceState::Running
                | OccurrenceState::RetryWait
        ) {
            return Err(SchedulerError::Conflict(format!(
                "occurrence {id} is in active state {state:?}; retention refuses to delete live work"
            )));
        }
        conn.execute_with_params(
            "DELETE FROM chronos_executions WHERE occurrence_id = ?1",
            &[WitValue::Text(id.to_string())],
        )
        .map_err(convert_err)?;
        conn.execute_with_params(
            "DELETE FROM chronos_occurrences WHERE occurrence_id = ?1",
            &[WitValue::Text(id.to_string())],
        )
        .map_err(convert_err)?;
        tx.commit()?;
        Ok(())
    }
}
