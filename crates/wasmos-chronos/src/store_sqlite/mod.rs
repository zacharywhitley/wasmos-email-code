//! SQLite-backed [`ChronosStore`] via SQLink's
//! [`sqlite_component_core`].
//!
//! See ADR-0015 §Persistence and design/chronos-addendum §44.3 for
//! why Chronos persists to SQLite (rather than to `wasmos:host/kv`
//! like `wasmos-scheduler` Slice-S3 plans). The short answer:
//! Chronos needs atomic multi-row transactions (occurrence-insert +
//! cursor-advance), unique constraints, and `ORDER BY LIMIT` range
//! scans — none of which KV provides naturally.
//!
//! # Schema
//!
//! [`SCHEMA_V1`] holds the DDL for `chronos_meta`, `chronos_jobs`,
//! `chronos_job_revisions`, and `chronos_occurrences`. Execution /
//! attempt / claim tables land in S1b3 alongside the dispatcher. All
//! Chronos-specific types serialize as JSON blobs (schedule, target,
//! identity, policies, placement, metadata, created_by, updated_by);
//! query-relevant fields (namespace, name, state, next_fire_at) are
//! separate columns with indexes.
//!
//! Datetimes are stored as `INTEGER` nanoseconds since Unix epoch —
//! signed to represent pre-epoch instants. `i64` gives ±292 years
//! around 1970, plenty for scheduling.
//!
//! # Constraint discrimination
//!
//! The audit noted the workspace's existing message-substring
//! matching (`wasmos::sql::map_sqlite_err`) is documented as
//! "brittle in principle". Chronos does not copy that pattern — it
//! matches on SQLite's stable `extended_code` (`SQLITE_CONSTRAINT_
//! UNIQUE = 2067`, etc.).
//!
//! # Concurrency
//!
//! `Connection` is `Send + !Sync`. We wrap in `Arc<Mutex<Connection>>`;
//! coarse locking matches [`crate::store::InMemoryStore`] and gives
//! us the same atomicity contract. Multi-connection reader/writer
//! splits are a future optimization if planner+dispatcher contention
//! becomes real.

use std::sync::{Arc, Mutex};

use sqlite_component_core::db::{
    Connection, Error as SqliteError, OpenFlags, StepResult, Value as SqliteValue,
};
use uuid::Uuid;

use crate::store::{
    ChronosStore, InsertResult, JobPage, JobsFilter, OccurrencePage,
};
use crate::types::{
    Datetime, Execution, ExecutionId, ExecutionResult, ExecutionState, Job, JobDetail, JobId,
    JobPolicies, JobRevision, JobSpec, JobState, JobSummary, Occurrence, OccurrenceId,
    OccurrenceState, OccurrenceSummary, PageInfo, PageRequest, PrincipalRef, SchedulerError,
};

/// SQLite extended result code for a UNIQUE constraint violation.
const SQLITE_CONSTRAINT_UNIQUE: i32 = 2067;
/// SQLite extended result code for a PRIMARY KEY constraint violation.
const SQLITE_CONSTRAINT_PRIMARYKEY: i32 = 1555;

/// Chronos v1 schema. DDL runs at bootstrap via
/// [`Connection::execute_batch`]. `CREATE TABLE IF NOT EXISTS`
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
// SqliteStore
// ---------------------------------------------------------------------

/// SQLite-backed [`ChronosStore`].
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore").finish_non_exhaustive()
    }
}

impl SqliteStore {
    /// Open a file-backed store. Runs the DDL and enables WAL on
    /// native (skipped on wasm32-wasip2 where `memvfs` lacks WAL).
    pub fn open(path: &str) -> Result<Self, SchedulerError> {
        sqlite_component_core::db::init_wasivfs()
            .map_err(|e| SchedulerError::StorageError(format!("wasivfs init: {e}")))?;
        let conn = Connection::open(path, OpenFlags::DEFAULT).map_err(convert_err)?;
        Self::finish_open(conn, /* wal */ true)
    }

    /// Open an in-memory store (tests + ephemeral use).
    pub fn open_in_memory() -> Result<Self, SchedulerError> {
        let conn = Connection::open_in_memory().map_err(convert_err)?;
        // WAL is meaningless on :memory: — skip.
        Self::finish_open(conn, /* wal */ false)
    }

    fn finish_open(conn: Connection, enable_wal: bool) -> Result<Self, SchedulerError> {
        // 5s busy-retry.
        let _ = conn.busy_timeout(5_000);
        if enable_wal {
            // Best-effort: not all VFSes support WAL (memvfs doesn't).
            // A failure here just falls back to rollback-journal mode.
            let _ = conn.execute_batch("PRAGMA journal_mode=WAL;");
        }
        conn.execute_batch("PRAGMA foreign_keys=ON;")
            .map_err(convert_err)?;
        conn.execute_batch(SCHEMA_V1).map_err(convert_err)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, SchedulerError> {
        self.conn
            .lock()
            .map_err(|_| SchedulerError::InternalError("sqlite store mutex poisoned".into()))
    }
}

// ---------------------------------------------------------------------
// Transaction RAII guard
// ---------------------------------------------------------------------

struct Tx<'a> {
    conn: &'a Connection,
    committed: bool,
}

impl<'a> Tx<'a> {
    fn begin(conn: &'a Connection) -> Result<Self, SchedulerError> {
        conn.execute_batch("BEGIN;").map_err(convert_err)?;
        Ok(Self {
            conn,
            committed: false,
        })
    }

    fn commit(mut self) -> Result<(), SchedulerError> {
        self.conn.execute_batch("COMMIT;").map_err(convert_err)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for Tx<'_> {
    fn drop(&mut self) {
        if !self.committed {
            // Best-effort rollback. If the connection is already in a
            // broken state SQLite will refuse; log-worthy but not
            // panic-worthy.
            let _ = self.conn.execute_batch("ROLLBACK;");
        }
    }
}

// ---------------------------------------------------------------------
// Error mapping
// ---------------------------------------------------------------------

fn convert_err(e: SqliteError) -> SchedulerError {
    match e.extended_code {
        SQLITE_CONSTRAINT_UNIQUE | SQLITE_CONSTRAINT_PRIMARYKEY => {
            SchedulerError::Conflict(e.message)
        }
        _ => SchedulerError::StorageError(format!("sqlite: {}", e.message)),
    }
}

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
// Column read helpers
// ---------------------------------------------------------------------

fn read_text(v: SqliteValue) -> Result<String, SchedulerError> {
    match v {
        SqliteValue::Text(s) => Ok(s),
        other => Err(SchedulerError::InternalError(format!(
            "expected TEXT column, got {other:?}"
        ))),
    }
}

fn read_i64(v: SqliteValue) -> Result<i64, SchedulerError> {
    match v {
        SqliteValue::Integer(i) => Ok(i),
        other => Err(SchedulerError::InternalError(format!(
            "expected INTEGER column, got {other:?}"
        ))),
    }
}

fn read_i64_opt(v: SqliteValue) -> Result<Option<i64>, SchedulerError> {
    match v {
        SqliteValue::Null => Ok(None),
        SqliteValue::Integer(i) => Ok(Some(i)),
        other => Err(SchedulerError::InternalError(format!(
            "expected nullable INTEGER, got {other:?}"
        ))),
    }
}

fn read_blob(v: SqliteValue) -> Result<Vec<u8>, SchedulerError> {
    match v {
        SqliteValue::Blob(b) => Ok(b),
        other => Err(SchedulerError::InternalError(format!(
            "expected BLOB column, got {other:?}"
        ))),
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

fn read_execution(
    conn: &Connection,
    id: ExecutionId,
) -> Result<Option<Execution>, SchedulerError> {
    let mut stmt = conn
        .prepare(
            "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                    started_at, completed_at, next_attempt_at, result_payload
             FROM chronos_executions WHERE execution_id = ?1",
        )
        .map_err(convert_err)?;
    stmt.bind_text_ref(1, &id.to_string())
        .map_err(convert_err)?;
    match stmt.step().map_err(convert_err)? {
        StepResult::Done => Ok(None),
        StepResult::Row => Ok(Some(read_execution_row(&stmt)?)),
    }
}

fn read_execution_row(
    stmt: &sqlite_component_core::db::Statement<'_>,
) -> Result<Execution, SchedulerError> {
    let id_str = read_text(stmt.column_value(0))?;
    let id = Uuid::parse_str(&id_str)
        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
    let occ_id_str = read_text(stmt.column_value(1))?;
    let occurrence_id = Uuid::parse_str(&occ_id_str)
        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
    let job_id_str = read_text(stmt.column_value(2))?;
    let job_id = Uuid::parse_str(&job_id_str)
        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
    let state = parse_execution_state(&read_text(stmt.column_value(3))?)?;
    let attempt_count = u32::try_from(read_i64(stmt.column_value(4))?).unwrap_or(0);
    let started_at = read_i64_opt(stmt.column_value(5))?.map(ns_to_dt);
    let completed_at = read_i64_opt(stmt.column_value(6))?.map(ns_to_dt);
    let next_attempt_at = read_i64_opt(stmt.column_value(7))?.map(ns_to_dt);
    let result = match stmt.column_value(8) {
        SqliteValue::Null => None,
        SqliteValue::Blob(b) => Some(from_blob::<ExecutionResult>(&b)?),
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

// ---------------------------------------------------------------------
// Insert / build helpers
// ---------------------------------------------------------------------

fn insert_job(conn: &Connection, job: &Job) -> Result<(), SchedulerError> {
    let mut stmt = conn
        .prepare(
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
        )
        .map_err(convert_err)?;
    let id_str = job.id.to_string();
    let state_str = job.state.to_string();
    let schedule = to_blob(&job.schedule)?;
    let target = to_blob(&job.target)?;
    let identity = to_blob(&job.identity)?;
    let policy = to_blob(&job.policies)?;
    let placement = to_blob(&job.placement)?;
    let metadata = to_blob(&job.metadata)?;
    let created_by = to_blob(&job.created_by)?;
    let updated_by = to_blob(&job.updated_by)?;
    stmt.bind_text_ref(1, &id_str).map_err(convert_err)?;
    stmt.bind_text_ref(2, &job.namespace).map_err(convert_err)?;
    stmt.bind_text_ref(3, &job.name).map_err(convert_err)?;
    stmt.bind(4, &SqliteValue::Integer(job.revision as i64))
        .map_err(convert_err)?;
    stmt.bind_text_ref(5, &state_str).map_err(convert_err)?;
    stmt.bind_blob_ref(6, &schedule).map_err(convert_err)?;
    stmt.bind_blob_ref(7, &target).map_err(convert_err)?;
    stmt.bind_blob_ref(8, &identity).map_err(convert_err)?;
    stmt.bind_blob_ref(9, &policy).map_err(convert_err)?;
    stmt.bind_blob_ref(10, &placement).map_err(convert_err)?;
    stmt.bind_blob_ref(11, &metadata).map_err(convert_err)?;
    stmt.bind(12, &SqliteValue::Integer(dt_to_ns(job.created_at)))
        .map_err(convert_err)?;
    stmt.bind_blob_ref(13, &created_by).map_err(convert_err)?;
    stmt.bind(14, &SqliteValue::Integer(dt_to_ns(job.updated_at)))
        .map_err(convert_err)?;
    stmt.bind_blob_ref(15, &updated_by).map_err(convert_err)?;
    match job.next_fire_at {
        Some(dt) => stmt
            .bind(16, &SqliteValue::Integer(dt_to_ns(dt)))
            .map_err(convert_err)?,
        None => stmt.bind(16, &SqliteValue::Null).map_err(convert_err)?,
    }
    match stmt.step().map_err(convert_err)? {
        StepResult::Done => Ok(()),
        StepResult::Row => Err(SchedulerError::InternalError(
            "INSERT unexpectedly returned Row".into(),
        )),
    }
}

fn insert_revision(conn: &Connection, job: &Job) -> Result<(), SchedulerError> {
    let mut stmt = conn
        .prepare(
            "INSERT INTO chronos_job_revisions
              (job_id, revision, schedule_payload, target_payload,
               identity_payload, policy_payload, placement_payload,
               effective_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .map_err(convert_err)?;
    let id_str = job.id.to_string();
    let schedule = to_blob(&job.schedule)?;
    let target = to_blob(&job.target)?;
    let identity = to_blob(&job.identity)?;
    let policy = to_blob(&job.policies)?;
    let placement = to_blob(&job.placement)?;
    stmt.bind_text_ref(1, &id_str).map_err(convert_err)?;
    stmt.bind(2, &SqliteValue::Integer(job.revision as i64))
        .map_err(convert_err)?;
    stmt.bind_blob_ref(3, &schedule).map_err(convert_err)?;
    stmt.bind_blob_ref(4, &target).map_err(convert_err)?;
    stmt.bind_blob_ref(5, &identity).map_err(convert_err)?;
    stmt.bind_blob_ref(6, &policy).map_err(convert_err)?;
    stmt.bind_blob_ref(7, &placement).map_err(convert_err)?;
    stmt.bind(8, &SqliteValue::Integer(dt_to_ns(job.updated_at)))
        .map_err(convert_err)?;
    match stmt.step().map_err(convert_err)? {
        StepResult::Done => Ok(()),
        StepResult::Row => Err(SchedulerError::InternalError(
            "revision INSERT returned Row".into(),
        )),
    }
}

fn read_job(conn: &Connection, id: JobId) -> Result<Option<Job>, SchedulerError> {
    let mut stmt = conn
        .prepare(
            "SELECT namespace, name, revision, state,
                    schedule_payload, target_payload, identity_payload,
                    policy_payload, placement_payload, metadata_payload,
                    created_at, created_by_payload,
                    updated_at, updated_by_payload,
                    next_fire_at
             FROM chronos_jobs WHERE job_id = ?1",
        )
        .map_err(convert_err)?;
    let id_str = id.to_string();
    stmt.bind_text_ref(1, &id_str).map_err(convert_err)?;
    match stmt.step().map_err(convert_err)? {
        StepResult::Done => Ok(None),
        StepResult::Row => {
            let namespace = read_text(stmt.column_value(0))?;
            let name = read_text(stmt.column_value(1))?;
            let revision = read_i64(stmt.column_value(2))? as u64;
            let state_str = read_text(stmt.column_value(3))?;
            let state = parse_job_state(&state_str)?;
            let schedule = from_blob(&read_blob(stmt.column_value(4))?)?;
            let target = from_blob(&read_blob(stmt.column_value(5))?)?;
            let identity = from_blob(&read_blob(stmt.column_value(6))?)?;
            let policies: JobPolicies = from_blob(&read_blob(stmt.column_value(7))?)?;
            let placement = from_blob(&read_blob(stmt.column_value(8))?)?;
            let metadata = from_blob(&read_blob(stmt.column_value(9))?)?;
            let created_at = ns_to_dt(read_i64(stmt.column_value(10))?);
            let created_by = from_blob(&read_blob(stmt.column_value(11))?)?;
            let updated_at = ns_to_dt(read_i64(stmt.column_value(12))?);
            let updated_by = from_blob(&read_blob(stmt.column_value(13))?)?;
            let next_fire_at = read_i64_opt(stmt.column_value(14))?.map(ns_to_dt);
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
    }
}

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
// ChronosStore impl
// ---------------------------------------------------------------------

impl ChronosStore for SqliteStore {
    fn create_job(
        &self,
        spec: JobSpec,
        created_by: PrincipalRef,
        now: Datetime,
    ) -> Result<Job, SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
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
        insert_job(&conn, &job)?;
        insert_revision(&conn, &job)?;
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
        let tx = Tx::begin(&conn)?;
        let existing = read_job(&conn, id)?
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
        // DELETE + INSERT is simpler than the full UPDATE with 16
        // SET clauses; SQLite handles it just as fast on a small
        // table and the (namespace, name) UNIQUE constraint check
        // happens on the INSERT side.
        let mut del = conn
            .prepare("DELETE FROM chronos_jobs WHERE job_id = ?1")
            .map_err(convert_err)?;
        del.bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        let _ = del.step().map_err(convert_err)?;
        insert_job(&conn, &new_job)?;
        insert_revision(&conn, &new_job)?;
        tx.commit()?;
        Ok(new_job)
    }

    fn get_job(&self, id: JobId) -> Result<Option<Job>, SchedulerError> {
        let conn = self.lock()?;
        read_job(&conn, id)
    }

    fn get_job_detail(&self, id: JobId) -> Result<Option<JobDetail>, SchedulerError> {
        let conn = self.lock()?;
        let Some(job) = read_job(&conn, id)? else {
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
        let tx = Tx::begin(&conn)?;
        let existing = read_job(&conn, id)?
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
        let mut stmt = conn
            .prepare(
                "UPDATE chronos_jobs
                 SET state = ?1, revision = ?2,
                     updated_at = ?3, updated_by_payload = ?4
                 WHERE job_id = ?5",
            )
            .map_err(convert_err)?;
        let state_str = new_state.to_string();
        let updated_by_blob = to_blob(&updated.updated_by)?;
        let id_str = id.to_string();
        stmt.bind_text_ref(1, &state_str).map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(updated.revision as i64))
            .map_err(convert_err)?;
        stmt.bind(3, &SqliteValue::Integer(dt_to_ns(now)))
            .map_err(convert_err)?;
        stmt.bind_blob_ref(4, &updated_by_blob).map_err(convert_err)?;
        stmt.bind_text_ref(5, &id_str).map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        insert_revision(&conn, &updated)?;
        tx.commit()?;
        Ok(updated)
    }

    fn delete_job(&self, id: JobId, expected_revision: u64) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        let existing = read_job(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {}",
                id, existing.revision, expected_revision
            )));
        }
        let mut stmt = conn
            .prepare("DELETE FROM chronos_jobs WHERE job_id = ?1")
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        // Revisions + occurrences intentionally retained — retention
        // policy compactor governs their eventual deletion.
        tx.commit()?;
        Ok(())
    }

    fn list_jobs(&self, filter: JobsFilter) -> Result<JobPage, SchedulerError> {
        let conn = self.lock()?;
        // Simple: pull the whole set matching filter, then page in
        // Rust. Acceptable for S1b2; large-namespace pagination lives
        // in a future optimization when we know the caller shapes.
        let mut sql = String::from(
            "SELECT job_id, namespace, name, revision, state,
                    created_at, updated_at, next_fire_at
             FROM chronos_jobs WHERE 1=1",
        );
        if filter.namespace.is_some() {
            sql.push_str(" AND namespace = ?1");
        }
        if filter.state.is_some() {
            sql.push_str(if filter.namespace.is_some() {
                " AND state = ?2"
            } else {
                " AND state = ?1"
            });
        }
        sql.push_str(" ORDER BY namespace, name");
        let mut stmt = conn.prepare(&sql).map_err(convert_err)?;
        let mut idx = 1;
        if let Some(ns) = &filter.namespace {
            stmt.bind_text_ref(idx, ns).map_err(convert_err)?;
            idx += 1;
        }
        if let Some(state) = filter.state {
            let s = state.to_string();
            stmt.bind_text_ref(idx, &s).map_err(convert_err)?;
        }
        let mut all: Vec<JobSummary> = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                    let namespace = read_text(stmt.column_value(1))?;
                    let name = read_text(stmt.column_value(2))?;
                    let revision = read_i64(stmt.column_value(3))? as u64;
                    let state = parse_job_state(&read_text(stmt.column_value(4))?)?;
                    let created_at = ns_to_dt(read_i64(stmt.column_value(5))?);
                    let updated_at = ns_to_dt(read_i64(stmt.column_value(6))?);
                    let next_fire_at = read_i64_opt(stmt.column_value(7))?.map(ns_to_dt);
                    all.push(JobSummary {
                        id,
                        namespace,
                        name,
                        revision,
                        state,
                        next_fire_at,
                        created_at,
                        updated_at,
                    });
                }
                StepResult::Done => break,
            }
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
        let mut stmt = conn
            .prepare(
                "SELECT job_id
                 FROM chronos_jobs
                 WHERE state = 'enabled' AND next_fire_at IS NOT NULL
                       AND next_fire_at <= ?1
                 ORDER BY next_fire_at ASC LIMIT ?2",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(dt_to_ns(before)))
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut ids: Vec<JobId> = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                    ids.push(id);
                }
                StepResult::Done => break,
            }
        }
        drop(stmt);
        let mut jobs = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(job) = read_job(&conn, id)? {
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
        let mut stmt = conn
            .prepare(
                "SELECT schedule_payload, target_payload, identity_payload,
                        policy_payload, placement_payload, effective_at
                 FROM chronos_job_revisions
                 WHERE job_id = ?1 AND revision = ?2",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(revision as i64))
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Done => Ok(None),
            StepResult::Row => Ok(Some(JobRevision {
                job_id,
                revision,
                schedule: from_blob(&read_blob(stmt.column_value(0))?)?,
                target: from_blob(&read_blob(stmt.column_value(1))?)?,
                identity: from_blob(&read_blob(stmt.column_value(2))?)?,
                policies: from_blob(&read_blob(stmt.column_value(3))?)?,
                placement: from_blob(&read_blob(stmt.column_value(4))?)?,
                effective_at: ns_to_dt(read_i64(stmt.column_value(5))?),
            })),
        }
    }

    fn materialize_occurrences(
        &self,
        job_id: JobId,
        expected_revision: u64,
        occurrences: Vec<Occurrence>,
        new_next_fire: Option<Datetime>,
    ) -> Result<Vec<InsertResult>, SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        let existing = read_job(&conn, job_id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("job {job_id}")))?;
        if existing.revision != expected_revision {
            return Err(SchedulerError::Conflict(format!(
                "job {} revision is {} not {} (planner cursor stale)",
                job_id, existing.revision, expected_revision
            )));
        }
        let mut results = Vec::with_capacity(occurrences.len());
        for occ in &occurrences {
            let mut stmt = conn
                .prepare(
                    "INSERT OR IGNORE INTO chronos_occurrences
                      (occurrence_id, job_id, job_revision,
                       scheduled_at, eligible_at, deadline_at,
                       state, coalesced_count, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .map_err(convert_err)?;
            let occ_id = occ.id.to_string();
            let job_id_str = occ.job_id.to_string();
            let state_str = occurrence_state_str(occ.state);
            stmt.bind_text_ref(1, &occ_id).map_err(convert_err)?;
            stmt.bind_text_ref(2, &job_id_str).map_err(convert_err)?;
            stmt.bind(3, &SqliteValue::Integer(occ.job_revision as i64))
                .map_err(convert_err)?;
            stmt.bind(4, &SqliteValue::Integer(dt_to_ns(occ.scheduled_at)))
                .map_err(convert_err)?;
            stmt.bind(5, &SqliteValue::Integer(dt_to_ns(occ.eligible_at)))
                .map_err(convert_err)?;
            match occ.deadline_at {
                Some(dt) => stmt
                    .bind(6, &SqliteValue::Integer(dt_to_ns(dt)))
                    .map_err(convert_err)?,
                None => stmt.bind(6, &SqliteValue::Null).map_err(convert_err)?,
            }
            stmt.bind_text_ref(7, state_str).map_err(convert_err)?;
            stmt.bind(8, &SqliteValue::Integer(occ.coalesced_count as i64))
                .map_err(convert_err)?;
            stmt.bind(9, &SqliteValue::Integer(dt_to_ns(occ.created_at)))
                .map_err(convert_err)?;
            let _ = stmt.step().map_err(convert_err)?;
            let inserted = conn.changes() == 1;
            results.push(if inserted {
                InsertResult::Inserted
            } else {
                InsertResult::AlreadyExists
            });
        }
        // Advance the cursor. Do NOT bump revision — same as
        // InMemoryStore semantics.
        let mut stmt = conn
            .prepare("UPDATE chronos_jobs SET next_fire_at = ?1 WHERE job_id = ?2")
            .map_err(convert_err)?;
        match opt_dt_to_ns(new_next_fire) {
            Some(v) => stmt.bind(1, &SqliteValue::Integer(v)).map_err(convert_err)?,
            None => stmt.bind(1, &SqliteValue::Null).map_err(convert_err)?,
        }
        stmt.bind_text_ref(2, &job_id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        tx.commit()?;
        Ok(results)
    }

    fn get_occurrence(&self, id: OccurrenceId) -> Result<Option<Occurrence>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT job_id, job_revision, scheduled_at, eligible_at,
                        deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences WHERE occurrence_id = ?1",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Done => Ok(None),
            StepResult::Row => {
                let job_id_str = read_text(stmt.column_value(0))?;
                let job_id = Uuid::parse_str(&job_id_str)
                    .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                let job_revision = read_i64(stmt.column_value(1))? as u64;
                let scheduled_at = ns_to_dt(read_i64(stmt.column_value(2))?);
                let eligible_at = ns_to_dt(read_i64(stmt.column_value(3))?);
                let deadline_at = read_i64_opt(stmt.column_value(4))?.map(ns_to_dt);
                let state = parse_occurrence_state(&read_text(stmt.column_value(5))?)?;
                let coalesced_count = read_i64(stmt.column_value(6))? as u64;
                let created_at = ns_to_dt(read_i64(stmt.column_value(7))?);
                Ok(Some(Occurrence {
                    id,
                    job_id,
                    job_revision,
                    scheduled_at,
                    eligible_at,
                    deadline_at,
                    state,
                    coalesced_count,
                    created_at,
                }))
            }
        }
    }

    fn list_occurrences(
        &self,
        job_id: JobId,
        page: PageRequest,
    ) -> Result<OccurrencePage, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT occurrence_id, job_revision, scheduled_at, eligible_at,
                        state, coalesced_count
                 FROM chronos_occurrences
                 WHERE job_id = ?1
                 ORDER BY scheduled_at DESC",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        let mut all: Vec<OccurrenceSummary> = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                    let job_revision = read_i64(stmt.column_value(1))? as u64;
                    let scheduled_at = ns_to_dt(read_i64(stmt.column_value(2))?);
                    let eligible_at = ns_to_dt(read_i64(stmt.column_value(3))?);
                    let state = parse_occurrence_state(&read_text(stmt.column_value(4))?)?;
                    let coalesced_count = read_i64(stmt.column_value(5))? as u64;
                    all.push(OccurrenceSummary {
                        id,
                        job_id,
                        job_revision,
                        scheduled_at,
                        eligible_at,
                        state,
                        coalesced_count,
                    });
                }
                StepResult::Done => break,
            }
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
        let mut stmt = conn
            .prepare("UPDATE chronos_occurrences SET state = ?1 WHERE occurrence_id = ?2")
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, occurrence_state_str(state))
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        if conn.changes() == 0 {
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
        let mut stmt = conn
            .prepare(
                "UPDATE chronos_occurrences
                 SET coalesced_count = coalesced_count + ?1
                 WHERE occurrence_id = ?2",
            )
            .map_err(convert_err)?;
        // `count_delta` is a `u64` from the domain layer but SQLite
        // integers are signed 64-bit; the realistic operational range
        // (missed firings on one queued occurrence) is far below
        // `i64::MAX`, so a saturating conversion is safe and avoids a
        // spurious InternalError on absurd inputs.
        let delta_i64 = i64::try_from(count_delta).unwrap_or(i64::MAX);
        stmt.bind(1, &SqliteValue::Integer(delta_i64))
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        if conn.changes() == 0 {
            return Err(SchedulerError::NotFound(format!("occurrence {id}")));
        }
        drop(stmt);
        // Read back the updated row. Inlining the SELECT here (rather
        // than releasing + reacquiring the lock via `self.get_occurrence`)
        // keeps the bump + read atomic under the connection mutex.
        let mut read = conn
            .prepare(
                "SELECT job_id, job_revision, scheduled_at, eligible_at,
                        deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences WHERE occurrence_id = ?1",
            )
            .map_err(convert_err)?;
        read.bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        match read.step().map_err(convert_err)? {
            StepResult::Done => Err(SchedulerError::NotFound(format!(
                "occurrence {id} after coalesce"
            ))),
            StepResult::Row => {
                let job_id_str = read_text(read.column_value(0))?;
                let job_id = Uuid::parse_str(&job_id_str)
                    .map_err(|e| SchedulerError::InternalError(format!("uuid parse: {e}")))?;
                let job_revision = read_i64(read.column_value(1))? as u64;
                let scheduled_at = ns_to_dt(read_i64(read.column_value(2))?);
                let eligible_at = ns_to_dt(read_i64(read.column_value(3))?);
                let deadline_at = read_i64_opt(read.column_value(4))?.map(ns_to_dt);
                let state = parse_occurrence_state(&read_text(read.column_value(5))?)?;
                let coalesced_count = read_i64(read.column_value(6))? as u64;
                let created_at = ns_to_dt(read_i64(read.column_value(7))?);
                Ok(Occurrence {
                    id,
                    job_id,
                    job_revision,
                    scheduled_at,
                    eligible_at,
                    deadline_at,
                    state,
                    coalesced_count,
                    created_at,
                })
            }
        }
    }

    fn scan_eligible_occurrences(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT occurrence_id, job_id, job_revision, scheduled_at,
                        eligible_at, deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences
                 WHERE state = 'pending' AND eligible_at <= ?1
                 ORDER BY eligible_at ASC LIMIT ?2",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(dt_to_ns(before)))
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let occ_id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&occ_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let job_id_str = read_text(stmt.column_value(1))?;
                    let job_id = Uuid::parse_str(&job_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let job_revision = read_i64(stmt.column_value(2))? as u64;
                    let scheduled_at = ns_to_dt(read_i64(stmt.column_value(3))?);
                    let eligible_at = ns_to_dt(read_i64(stmt.column_value(4))?);
                    let deadline_at = read_i64_opt(stmt.column_value(5))?.map(ns_to_dt);
                    let state = parse_occurrence_state(&read_text(stmt.column_value(6))?)?;
                    let coalesced_count = read_i64(stmt.column_value(7))? as u64;
                    let created_at = ns_to_dt(read_i64(stmt.column_value(8))?);
                    out.push(Occurrence {
                        id,
                        job_id,
                        job_revision,
                        scheduled_at,
                        eligible_at,
                        deadline_at,
                        state,
                        coalesced_count,
                        created_at,
                    });
                }
                StepResult::Done => break,
            }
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
        let mut stmt = conn
            .prepare(
                "INSERT INTO chronos_executions
                  (execution_id, occurrence_id, job_id, state, attempt_count,
                   started_at, completed_at, next_attempt_at, result_payload,
                   created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, NULL, ?7)",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &exec.id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &occurrence_id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(3, &job_id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(4, execution_state_str(ExecutionState::Pending))
            .map_err(convert_err)?;
        stmt.bind(5, &SqliteValue::Integer(i64::from(attempt_count)))
            .map_err(convert_err)?;
        match next_attempt_at {
            Some(dt) => stmt
                .bind(6, &SqliteValue::Integer(dt_to_ns(dt)))
                .map_err(convert_err)?,
            None => stmt.bind(6, &SqliteValue::Null).map_err(convert_err)?,
        }
        stmt.bind(7, &SqliteValue::Integer(dt_to_ns(now)))
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Done => Ok(exec),
            StepResult::Row => Err(SchedulerError::InternalError(
                "execution INSERT returned Row".into(),
            )),
        }
    }

    fn insert_execution(&self, exec: Execution) -> Result<InsertResult, SchedulerError> {
        // ADR-0015 §S7 accept-path INSERT — the row's `id`,
        // `attempt_count`, and every other field are honoured as
        // supplied so a migrated Execution lands on the destination
        // under the SAME UUID the source assigned. Idempotent on
        // duplicate delivery: a second INSERT with the same
        // `execution_id` PK returns `InsertResult::AlreadyExists`
        // without mutating the existing row.
        //
        // Fields dropped on write (matching `create_execution`'s
        // shape): `assigned_worker` + `claim_id` — the S1 schema does
        // not carry columns for them; `read_execution_row` always
        // rehydrates them as `None`. Per Chronos §S1 both fields are
        // Phase-3/4 concerns and reliably `None` on the source too.
        let conn = self.lock()?;
        // The `created_at` column is required but the `Execution`
        // struct doesn't carry a distinct `created_at`; use
        // `started_at` when set (mid-flight migration) so the row's
        // creation timestamp matches when the source began running,
        // otherwise fall through to `next_attempt_at` (Pending retry)
        // and finally to the epoch. The column is never rehydrated
        // into an `Execution`, so exact fidelity is not load-bearing.
        let created_at = exec
            .started_at
            .or(exec.next_attempt_at)
            .unwrap_or(Datetime::from_unix_secs(0));
        let mut stmt = conn
            .prepare(
                "INSERT INTO chronos_executions
                  (execution_id, occurrence_id, job_id, state, attempt_count,
                   started_at, completed_at, next_attempt_at, result_payload,
                   created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &exec.id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &exec.occurrence_id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(3, &exec.job_id.to_string())
            .map_err(convert_err)?;
        stmt.bind_text_ref(4, execution_state_str(exec.state))
            .map_err(convert_err)?;
        stmt.bind(5, &SqliteValue::Integer(i64::from(exec.attempt_count)))
            .map_err(convert_err)?;
        match exec.started_at {
            Some(dt) => stmt
                .bind(6, &SqliteValue::Integer(dt_to_ns(dt)))
                .map_err(convert_err)?,
            None => stmt.bind(6, &SqliteValue::Null).map_err(convert_err)?,
        }
        match exec.completed_at {
            Some(dt) => stmt
                .bind(7, &SqliteValue::Integer(dt_to_ns(dt)))
                .map_err(convert_err)?,
            None => stmt.bind(7, &SqliteValue::Null).map_err(convert_err)?,
        }
        match exec.next_attempt_at {
            Some(dt) => stmt
                .bind(8, &SqliteValue::Integer(dt_to_ns(dt)))
                .map_err(convert_err)?,
            None => stmt.bind(8, &SqliteValue::Null).map_err(convert_err)?,
        }
        match &exec.result {
            Some(r) => {
                let blob = to_blob(r)?;
                stmt.bind_blob_ref(9, &blob).map_err(convert_err)?;
            }
            None => stmt.bind(9, &SqliteValue::Null).map_err(convert_err)?,
        }
        stmt.bind(10, &SqliteValue::Integer(dt_to_ns(created_at)))
            .map_err(convert_err)?;
        match stmt.step() {
            Ok(StepResult::Done) => Ok(InsertResult::Inserted),
            Ok(StepResult::Row) => Err(SchedulerError::InternalError(
                "insert_execution INSERT returned Row".into(),
            )),
            Err(e) => match convert_err(e) {
                // PK collision → idempotent no-op per the trait's
                // contract (duplicate migration delivery).
                SchedulerError::Conflict(_) => Ok(InsertResult::AlreadyExists),
                other => Err(other),
            },
        }
    }

    fn get_execution(&self, id: ExecutionId) -> Result<Option<Execution>, SchedulerError> {
        let conn = self.lock()?;
        read_execution(&conn, id)
    }

    fn mark_execution_running(
        &self,
        id: ExecutionId,
        now: Datetime,
    ) -> Result<Execution, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "UPDATE chronos_executions
                 SET state = 'running', started_at = ?1
                 WHERE execution_id = ?2",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(dt_to_ns(now)))
            .map_err(convert_err)?;
        stmt.bind_text_ref(2, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        if conn.changes() == 0 {
            return Err(SchedulerError::NotFound(format!("execution {id}")));
        }
        drop(stmt);
        read_execution(&conn, id)?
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
        let mut stmt = conn
            .prepare(
                "UPDATE chronos_executions
                 SET state = ?1, completed_at = ?2, result_payload = ?3
                 WHERE execution_id = ?4",
            )
            .map_err(convert_err)?;
        let result_blob = to_blob(&result)?;
        stmt.bind_text_ref(1, execution_state_str(state_val))
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(dt_to_ns(now)))
            .map_err(convert_err)?;
        stmt.bind_blob_ref(3, &result_blob).map_err(convert_err)?;
        stmt.bind_text_ref(4, &id.to_string())
            .map_err(convert_err)?;
        let _ = stmt.step().map_err(convert_err)?;
        if conn.changes() == 0 {
            return Err(SchedulerError::NotFound(format!("execution {id}")));
        }
        drop(stmt);
        read_execution(&conn, id)?
            .ok_or_else(|| SchedulerError::NotFound(format!("execution {id} after complete")))
    }

    fn scan_ready_executions(
        &self,
        before: Datetime,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 WHERE state = 'pending'
                       AND (next_attempt_at IS NULL OR next_attempt_at <= ?1)
                 ORDER BY next_attempt_at ASC NULLS FIRST
                 LIMIT ?2",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(dt_to_ns(before)))
            .map_err(convert_err)?;
        stmt.bind(2, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => out.push(read_execution_row(&stmt)?),
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn list_executions_for_occurrence(
        &self,
        occurrence_id: OccurrenceId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 WHERE occurrence_id = ?1
                 ORDER BY attempt_count ASC",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &occurrence_id.to_string())
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => out.push(read_execution_row(&stmt)?),
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn has_active_execution_for_job(
        &self,
        job_id: JobId,
    ) -> Result<bool, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT 1 FROM chronos_executions
                 WHERE job_id = ?1
                       AND state IN ('pending', 'claimed', 'running')
                 LIMIT 1",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Row => Ok(true),
            StepResult::Done => Ok(false),
        }
    }

    fn list_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 WHERE job_id = ?1
                       AND state IN ('pending', 'claimed', 'running')",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => out.push(read_execution_row(&stmt)?),
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn count_active_executions_for_job(
        &self,
        job_id: JobId,
    ) -> Result<usize, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT COUNT(*) FROM chronos_executions
                 WHERE job_id = ?1
                       AND state IN ('pending', 'claimed', 'running')",
            )
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &job_id.to_string())
            .map_err(convert_err)?;
        match stmt.step().map_err(convert_err)? {
            StepResult::Row => {
                let n = read_i64(stmt.column_value(0))?;
                Ok(usize::try_from(n).unwrap_or(0))
            }
            StepResult::Done => Ok(0),
        }
    }

    fn scan_all_occurrences(
        &self,
        limit: u32,
    ) -> Result<Vec<Occurrence>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT occurrence_id, job_id, job_revision, scheduled_at,
                        eligible_at, deadline_at, state, coalesced_count, created_at
                 FROM chronos_occurrences
                 ORDER BY scheduled_at DESC LIMIT ?1",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let occ_id_str = read_text(stmt.column_value(0))?;
                    let id = Uuid::parse_str(&occ_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let job_id_str = read_text(stmt.column_value(1))?;
                    let job_id = Uuid::parse_str(&job_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let job_revision = read_i64(stmt.column_value(2))? as u64;
                    let scheduled_at = ns_to_dt(read_i64(stmt.column_value(3))?);
                    let eligible_at = ns_to_dt(read_i64(stmt.column_value(4))?);
                    let deadline_at = read_i64_opt(stmt.column_value(5))?.map(ns_to_dt);
                    let state = parse_occurrence_state(&read_text(stmt.column_value(6))?)?;
                    let coalesced_count = read_i64(stmt.column_value(7))? as u64;
                    let created_at = ns_to_dt(read_i64(stmt.column_value(8))?);
                    out.push(Occurrence {
                        id,
                        job_id,
                        job_revision,
                        scheduled_at,
                        eligible_at,
                        deadline_at,
                        state,
                        coalesced_count,
                        created_at,
                    });
                }
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn scan_all_executions(
        &self,
        limit: u32,
    ) -> Result<Vec<Execution>, SchedulerError> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT execution_id, occurrence_id, job_id, state, attempt_count,
                        started_at, completed_at, next_attempt_at, result_payload
                 FROM chronos_executions
                 ORDER BY started_at DESC NULLS LAST, created_at DESC
                 LIMIT ?1",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => out.push(read_execution_row(&stmt)?),
                StepResult::Done => break,
            }
        }
        Ok(out)
    }

    fn delete_execution(&self, id: ExecutionId) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        // Precondition check: refuse to delete an active execution.
        let mut stmt = conn
            .prepare("SELECT state FROM chronos_executions WHERE execution_id = ?1")
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &id.to_string()).map_err(convert_err)?;
        let state = match stmt.step().map_err(convert_err)? {
            StepResult::Done => {
                return Err(SchedulerError::NotFound(format!("execution {id}")));
            }
            StepResult::Row => parse_execution_state(&read_text(stmt.column_value(0))?)?,
        };
        drop(stmt);
        if matches!(
            state,
            ExecutionState::Pending | ExecutionState::Claimed | ExecutionState::Running
        ) {
            return Err(SchedulerError::Conflict(format!(
                "execution {id} is in active state {state:?}; retention refuses to delete live work"
            )));
        }
        let mut del = conn
            .prepare("DELETE FROM chronos_executions WHERE execution_id = ?1")
            .map_err(convert_err)?;
        del.bind_text_ref(1, &id.to_string()).map_err(convert_err)?;
        let _ = del.step().map_err(convert_err)?;
        tx.commit()?;
        Ok(())
    }

    fn delete_occurrence(&self, id: OccurrenceId) -> Result<(), SchedulerError> {
        let conn = self.lock()?;
        let tx = Tx::begin(&conn)?;
        // Precondition check: refuse to delete an active occurrence.
        let mut stmt = conn
            .prepare("SELECT state FROM chronos_occurrences WHERE occurrence_id = ?1")
            .map_err(convert_err)?;
        stmt.bind_text_ref(1, &id.to_string()).map_err(convert_err)?;
        let state = match stmt.step().map_err(convert_err)? {
            StepResult::Done => {
                return Err(SchedulerError::NotFound(format!("occurrence {id}")));
            }
            StepResult::Row => parse_occurrence_state(&read_text(stmt.column_value(0))?)?,
        };
        drop(stmt);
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
        // Cascade to executions.
        let mut del_execs = conn
            .prepare("DELETE FROM chronos_executions WHERE occurrence_id = ?1")
            .map_err(convert_err)?;
        del_execs
            .bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        let _ = del_execs.step().map_err(convert_err)?;
        drop(del_execs);
        let mut del_occ = conn
            .prepare("DELETE FROM chronos_occurrences WHERE occurrence_id = ?1")
            .map_err(convert_err)?;
        del_occ
            .bind_text_ref(1, &id.to_string())
            .map_err(convert_err)?;
        let _ = del_occ.step().map_err(convert_err)?;
        tx.commit()?;
        Ok(())
    }

    fn scan_all_job_revisions(
        &self,
        limit: u32,
    ) -> Result<Vec<JobRevision>, SchedulerError> {
        let conn = self.lock()?;
        // Same decode as `get_revision`, but cross-job and ordered by
        // `effective_at DESC`. Tiebreak on `(job_id, revision)` DESC
        // for stable ordering when two revisions share a timestamp.
        let mut stmt = conn
            .prepare(
                "SELECT job_id, revision, schedule_payload, target_payload,
                        identity_payload, policy_payload, placement_payload,
                        effective_at
                 FROM chronos_job_revisions
                 ORDER BY effective_at DESC, job_id DESC, revision DESC
                 LIMIT ?1",
            )
            .map_err(convert_err)?;
        stmt.bind(1, &SqliteValue::Integer(i64::from(limit)))
            .map_err(convert_err)?;
        let mut out = Vec::new();
        loop {
            match stmt.step().map_err(convert_err)? {
                StepResult::Row => {
                    let job_id_str = read_text(stmt.column_value(0))?;
                    let job_id = Uuid::parse_str(&job_id_str)
                        .map_err(|e| SchedulerError::InternalError(format!("uuid: {e}")))?;
                    let revision = read_i64(stmt.column_value(1))? as u64;
                    let schedule = from_blob(&read_blob(stmt.column_value(2))?)?;
                    let target = from_blob(&read_blob(stmt.column_value(3))?)?;
                    let identity = from_blob(&read_blob(stmt.column_value(4))?)?;
                    let policies = from_blob(&read_blob(stmt.column_value(5))?)?;
                    let placement = from_blob(&read_blob(stmt.column_value(6))?)?;
                    let effective_at = ns_to_dt(read_i64(stmt.column_value(7))?);
                    out.push(JobRevision {
                        job_id,
                        revision,
                        schedule,
                        target,
                        identity,
                        policies,
                        placement,
                        effective_at,
                    });
                }
                StepResult::Done => break,
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        occurrence_id, ArgumentEncoding, BackoffPolicy, ConcurrencyPolicy, DeliveryPolicy,
        Duration, ExecutionIdentity, ExponentialBackoff, InvocationTarget, JitterPolicy,
        LocalityPolicy, MisfirePolicy, OnceSchedule, PlacementFallback, PlacementPolicy,
        PrincipalKind, RetentionPolicy, RetryPolicy, Schedule, ServiceTarget, TimeoutPolicy,
    };

    fn now() -> Datetime {
        Datetime::from_unix_secs(1_800_000_000)
    }

    fn creator() -> PrincipalRef {
        PrincipalRef {
            kind: PrincipalKind::User,
            id: "operator".into(),
        }
    }

    fn spec(namespace: &str, name: &str) -> JobSpec {
        JobSpec {
            namespace: namespace.into(),
            name: name.into(),
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_800_000_060),
            }),
            target: InvocationTarget::Service(ServiceTarget {
                service: "wasmos.components".into(),
                operation: "start".into(),
                request: vec![],
                argument_encoding: ArgumentEncoding::Json,
            }),
            identity: ExecutionIdentity {
                principal: PrincipalRef {
                    kind: PrincipalKind::Service,
                    id: "wasmos-chronos".into(),
                },
                grants: vec![],
                interface_hash: None,
            },
            policies: JobPolicies {
                misfire_grace_period: Duration::from_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                        initial_delay: Duration::from_secs(1),
                        multiplier: 2.0,
                        maximum_delay: Duration::from_secs(300),
                        jitter: JitterPolicy::Full,
                    }),
                    retryable_errors: vec!["*".into()],
                    non_retryable_errors: vec![],
                },
                timeout: TimeoutPolicy {
                    start_timeout: Some(Duration::from_secs(30)),
                    execution_timeout: Some(Duration::from_secs(600)),
                    cancellation_grace_period: Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: Duration::from_secs(604_800),
                    failed_executions: Duration::from_secs(2_592_000),
                    maximum_executions: None,
                },
            },
            placement: PlacementPolicy {
                required_features: vec![],
                preferred_features: vec![],
                required_labels: vec![],
                preferred_labels: vec![],
                locality: LocalityPolicy::PreferLocal,
                fallback: PlacementFallback::Wait,
            },
            metadata: vec![],
            enabled: true,
        }
    }

    #[test]
    fn create_then_get_roundtrips_through_sqlite() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert_eq!(job.revision, 1);
        let fetched = store.get_job(job.id).unwrap().unwrap();
        assert_eq!(fetched, job);
    }

    #[test]
    fn duplicate_name_returns_conflict_via_extended_code() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let err = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap_err();
        assert!(matches!(err, SchedulerError::Conflict(_)));
    }

    #[test]
    fn update_bumps_revision_and_writes_snapshot() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let mut new = spec("prod", "nightly");
        new.enabled = false;
        let updated = store
            .update_job(job.id, 1, new, creator(), now())
            .unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.state, JobState::Paused);
        assert!(store.get_revision(job.id, 1).unwrap().is_some());
        assert!(store.get_revision(job.id, 2).unwrap().is_some());
    }

    #[test]
    fn update_conflicts_on_stale_revision_via_expected_check() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let err = store
            .update_job(job.id, 42, spec("prod", "nightly"), creator(), now())
            .unwrap_err();
        assert!(matches!(err, SchedulerError::Conflict(_)));
    }

    #[test]
    fn scan_due_returns_only_enabled_with_next_fire_le_horizon() {
        let store = SqliteStore::open_in_memory().unwrap();
        let a = store
            .create_job(spec("prod", "a"), creator(), now())
            .unwrap();
        let _b = store
            .create_job(spec("prod", "b"), creator(), now())
            .unwrap();
        store
            .materialize_occurrences(a.id, 1, vec![], Some(Datetime::from_unix_secs(1_800_000_030)))
            .unwrap();
        let due = store
            .scan_due_jobs(Datetime::from_unix_secs(1_800_000_060), 10)
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, a.id);
    }

    #[test]
    fn materialize_dedups_via_insert_or_ignore() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_100);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        let r1 = store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], Some(sched))
            .unwrap();
        assert_eq!(r1, vec![InsertResult::Inserted]);
        let r2 = store
            .materialize_occurrences(job.id, 1, vec![occ], Some(sched))
            .unwrap();
        assert_eq!(r2, vec![InsertResult::AlreadyExists]);
    }

    #[test]
    fn get_occurrence_and_list_occurrences_read_back_via_index() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let occs: Vec<Occurrence> = (0..3)
            .map(|i| {
                let sched = Datetime::from_unix_secs(1_800_000_100 + i * 60);
                Occurrence {
                    id: occurrence_id(job.id, 1, sched),
                    job_id: job.id,
                    job_revision: 1,
                    scheduled_at: sched,
                    eligible_at: sched,
                    deadline_at: None,
                    state: OccurrenceState::Succeeded,
                    created_at: now(),
                    coalesced_count: 1,
                }
            })
            .collect();
        store
            .materialize_occurrences(job.id, 1, occs.clone(), None)
            .unwrap();
        let fetched = store.get_occurrence(occs[0].id).unwrap().unwrap();
        assert_eq!(fetched, occs[0]);
        let page = store
            .list_occurrences(
                job.id,
                PageRequest {
                    cursor: None,
                    limit: 2,
                },
            )
            .unwrap();
        assert_eq!(page.occurrences.len(), 2);
        // Descending scheduled_at.
        assert!(
            page.occurrences[0].scheduled_at > page.occurrences[1].scheduled_at
        );
        assert_eq!(page.page.next_cursor, Some("2".into()));
    }

    #[test]
    fn set_occurrence_state_persists() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_100);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        store
            .set_occurrence_state(occ.id, OccurrenceState::Succeeded)
            .unwrap();
        let fetched = store.get_occurrence(occ.id).unwrap().unwrap();
        assert_eq!(fetched.state, OccurrenceState::Succeeded);
    }

    #[test]
    fn delete_conflicts_on_stale_revision_then_succeeds() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "nightly"), creator(), now())
            .unwrap();
        assert!(matches!(
            store.delete_job(job.id, 999),
            Err(SchedulerError::Conflict(_))
        ));
        store.delete_job(job.id, 1).unwrap();
        assert!(store.get_job(job.id).unwrap().is_none());
    }

    #[test]
    fn sqlite_execution_lifecycle_roundtrips() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        assert_eq!(exec.state, crate::types::ExecutionState::Pending);
        let running = store.mark_execution_running(exec.id, now()).unwrap();
        assert_eq!(running.state, crate::types::ExecutionState::Running);
        assert!(running.started_at.is_some());
        let completed = store
            .complete_execution(
                exec.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(b"ok".to_vec()),
                now(),
            )
            .unwrap();
        assert_eq!(completed.state, crate::types::ExecutionState::Succeeded);
        assert!(completed.result.is_some());
    }

    #[test]
    fn sqlite_insert_execution_honours_supplied_id_and_is_idempotent() {
        // ADR-0015 §S7 migration-accept semantics: the destination
        // store must insert the supplied Execution row verbatim (same
        // UUID, same attempt_count), and a duplicate delivery must
        // land as InsertResult::AlreadyExists rather than a PK
        // violation surfacing to the caller.
        let store = SqliteStore::open_in_memory().unwrap();
        let exec = crate::types::Execution {
            id: Uuid::now_v7(),
            occurrence_id: Uuid::now_v7(),
            job_id: Uuid::now_v7(),
            state: crate::types::ExecutionState::Pending,
            attempt_count: 4,
            assigned_worker: None,
            claim_id: None,
            started_at: Some(Datetime::from_unix_secs(1_000)),
            completed_at: None,
            next_attempt_at: Some(Datetime::from_unix_secs(2_000)),
            result: None,
        };
        assert_eq!(
            store.insert_execution(exec.clone()).unwrap(),
            InsertResult::Inserted,
        );

        // The row lands under the SUPPLIED id + attempt_count, not
        // a freshly-minted one — this is the load-bearing invariant.
        let fetched = store.get_execution(exec.id).unwrap().unwrap();
        assert_eq!(fetched.id, exec.id);
        assert_eq!(fetched.occurrence_id, exec.occurrence_id);
        assert_eq!(fetched.job_id, exec.job_id);
        assert_eq!(fetched.state, exec.state);
        assert_eq!(fetched.attempt_count, exec.attempt_count);
        assert_eq!(fetched.started_at, exec.started_at);
        assert_eq!(fetched.next_attempt_at, exec.next_attempt_at);

        // Second delivery of the same execution — idempotent.
        assert_eq!(
            store.insert_execution(exec).unwrap(),
            InsertResult::AlreadyExists,
        );
    }

    #[test]
    fn sqlite_scan_ready_executions_filters_correctly() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        store.create_execution(occ_id, job_id, 1, None, now()).unwrap();
        store
            .create_execution(
                occ_id,
                job_id,
                2,
                Some(Datetime::from_unix_secs(1_800_000_100)),
                now(),
            )
            .unwrap();
        store
            .create_execution(
                occ_id,
                job_id,
                3,
                Some(Datetime::from_unix_secs(1_800_000_500)),
                now(),
            )
            .unwrap();
        let ready = store
            .scan_ready_executions(Datetime::from_unix_secs(1_800_000_200), 10)
            .unwrap();
        assert_eq!(ready.len(), 2);
    }

    #[test]
    fn sqlite_scan_eligible_occurrences_filters_by_state_and_time() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "j"), creator(), now())
            .unwrap();
        let mk = |secs: i64, state: OccurrenceState| Occurrence {
            id: occurrence_id(job.id, 1, Datetime::from_unix_secs(secs)),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: Datetime::from_unix_secs(secs),
            eligible_at: Datetime::from_unix_secs(secs),
            deadline_at: None,
            state,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(
                job.id,
                1,
                vec![
                    mk(100, OccurrenceState::Pending),
                    mk(200, OccurrenceState::Pending),
                    mk(150, OccurrenceState::Succeeded),
                ],
                None,
            )
            .unwrap();
        let eligible = store
            .scan_eligible_occurrences(Datetime::from_unix_secs(150), 10)
            .unwrap();
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].scheduled_at.seconds, 100);
    }

    #[test]
    fn sqlite_list_active_executions_for_job_returns_only_active() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let other_job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let e_pending = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let e_running = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        store.mark_execution_running(e_running.id, now()).unwrap();
        let e_done = store
            .create_execution(occ_id, job_id, 3, None, now())
            .unwrap();
        store
            .complete_execution(
                e_done.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        store
            .create_execution(Uuid::now_v7(), other_job_id, 1, None, now())
            .unwrap();

        let active = store.list_active_executions_for_job(job_id).unwrap();
        assert_eq!(active.len(), 2);
        let ids: Vec<_> = active.iter().map(|e| e.id).collect();
        assert!(ids.contains(&e_pending.id));
        assert!(ids.contains(&e_running.id));
        assert!(!ids.contains(&e_done.id));
    }

    #[test]
    fn sqlite_count_active_executions_for_job_matches_len() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        assert_eq!(store.count_active_executions_for_job(job_id).unwrap(), 0);
        for _ in 0..4 {
            store
                .create_execution(occ_id, job_id, 1, None, now())
                .unwrap();
        }
        assert_eq!(store.count_active_executions_for_job(job_id).unwrap(), 4);
        assert_eq!(
            store.count_active_executions_for_job(job_id).unwrap(),
            store.list_active_executions_for_job(job_id).unwrap().len()
        );
    }

    #[test]
    fn sqlite_scan_all_occurrences_returns_all_ordered_by_scheduled_at_desc() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_a = store
            .create_job(spec("prod", "a"), creator(), now())
            .unwrap();
        let job_b = store
            .create_job(spec("prod", "b"), creator(), now())
            .unwrap();
        let mk = |job: JobId, secs: i64| Occurrence {
            id: occurrence_id(job, 1, Datetime::from_unix_secs(secs)),
            job_id: job,
            job_revision: 1,
            scheduled_at: Datetime::from_unix_secs(secs),
            eligible_at: Datetime::from_unix_secs(secs),
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job_a.id, 1, vec![mk(job_a.id, 100), mk(job_a.id, 300)], None)
            .unwrap();
        store
            .materialize_occurrences(job_b.id, 1, vec![mk(job_b.id, 200), mk(job_b.id, 400)], None)
            .unwrap();
        let all = store.scan_all_occurrences(100).unwrap();
        assert_eq!(all.len(), 4);
        let secs: Vec<i64> = all.iter().map(|o| o.scheduled_at.seconds).collect();
        assert_eq!(secs, vec![400, 300, 200, 100]);
    }

    #[test]
    fn sqlite_scan_all_occurrences_respects_limit() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "j"), creator(), now())
            .unwrap();
        let occs: Vec<_> = (0..5)
            .map(|i| Occurrence {
                id: occurrence_id(job.id, 1, Datetime::from_unix_secs(1_000 + i * 60)),
                job_id: job.id,
                job_revision: 1,
                scheduled_at: Datetime::from_unix_secs(1_000 + i * 60),
                eligible_at: Datetime::from_unix_secs(1_000 + i * 60),
                deadline_at: None,
                state: OccurrenceState::Pending,
                created_at: now(),
                coalesced_count: 1,
            })
            .collect();
        store
            .materialize_occurrences(job.id, 1, occs, None)
            .unwrap();
        let limited = store.scan_all_occurrences(2).unwrap();
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0].scheduled_at.seconds, 1_240);
        assert_eq!(limited[1].scheduled_at.seconds, 1_180);
    }

    #[test]
    fn sqlite_scan_all_executions_returns_all_ordered_by_started_at_desc_nulls_last() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let e_early = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let e_late = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        let _e_pending = store
            .create_execution(occ_id, job_id, 3, None, now())
            .unwrap();
        store
            .mark_execution_running(e_early.id, Datetime::from_unix_secs(1_800_000_100))
            .unwrap();
        store
            .mark_execution_running(e_late.id, Datetime::from_unix_secs(1_800_000_200))
            .unwrap();
        let all = store.scan_all_executions(100).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, e_late.id);
        assert_eq!(all[1].id, e_early.id);
        assert!(all[2].started_at.is_none());
    }

    // ------------------------------------------------------------
    // coalesce_occurrence (Queue overflow — Coalesce)
    // ------------------------------------------------------------

    fn sqlite_seed_pending_occurrence_with_count(
        store: &SqliteStore,
        count: u64,
    ) -> OccurrenceId {
        let job = store
            .create_job(spec("prod", "coalesce"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_500);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Pending,
            created_at: now(),
            coalesced_count: count,
        };
        let occ_id = occ.id;
        store
            .materialize_occurrences(job.id, 1, vec![occ], None)
            .unwrap();
        occ_id
    }

    #[test]
    fn sqlite_coalesce_occurrence_bumps_coalesced_count() {
        let store = SqliteStore::open_in_memory().unwrap();
        let occ_id = sqlite_seed_pending_occurrence_with_count(&store, 1);
        store.coalesce_occurrence(occ_id, 1).unwrap();
        let after_one = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(after_one.coalesced_count, 2);
        store.coalesce_occurrence(occ_id, 3).unwrap();
        let after_three = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(after_three.coalesced_count, 5);
    }

    #[test]
    fn sqlite_coalesce_occurrence_returns_updated_occurrence() {
        let store = SqliteStore::open_in_memory().unwrap();
        let occ_id = sqlite_seed_pending_occurrence_with_count(&store, 2);
        let returned = store.coalesce_occurrence(occ_id, 4).unwrap();
        assert_eq!(returned.id, occ_id);
        assert_eq!(returned.coalesced_count, 6);
        let refetched = store.get_occurrence(occ_id).unwrap().unwrap();
        assert_eq!(returned.coalesced_count, refetched.coalesced_count);
        assert_eq!(returned.state, refetched.state);
        assert_eq!(returned.scheduled_at, refetched.scheduled_at);
    }

    #[test]
    fn sqlite_coalesce_occurrence_on_missing_id_returns_not_found() {
        let store = SqliteStore::open_in_memory().unwrap();
        let ghost = Uuid::now_v7();
        let err = store.coalesce_occurrence(ghost, 1).unwrap_err();
        assert!(
            matches!(err, SchedulerError::NotFound(_)),
            "expected NotFound, got {err:?}",
        );
    }

    #[test]
    fn sqlite_scan_all_job_revisions_returns_all_ordered_by_effective_at_desc() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_a = store
            .create_job(spec("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        store
            .set_job_state(
                job_a.id,
                job_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        let _job_b = store
            .create_job(spec("prod", "b"), creator(), Datetime::from_unix_secs(1_050))
            .unwrap();
        let all = store.scan_all_job_revisions(100).unwrap();
        assert_eq!(all.len(), 3);
        let secs: Vec<i64> = all.iter().map(|r| r.effective_at.seconds).collect();
        assert_eq!(secs, vec![1_100, 1_050, 1_000]);
    }

    #[test]
    fn sqlite_scan_all_job_revisions_respects_limit() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_a = store
            .create_job(spec("prod", "a"), creator(), Datetime::from_unix_secs(1_000))
            .unwrap();
        store
            .set_job_state(
                job_a.id,
                job_a.revision,
                JobState::Paused,
                creator(),
                Datetime::from_unix_secs(1_100),
            )
            .unwrap();
        store
            .create_job(spec("prod", "b"), creator(), Datetime::from_unix_secs(1_050))
            .unwrap();
        let limited = store.scan_all_job_revisions(2).unwrap();
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0].effective_at.seconds, 1_100);
        assert_eq!(limited[1].effective_at.seconds, 1_050);
    }

    #[test]
    fn file_backed_store_survives_reopen() {
        // Verifies the S1 exit criterion "schedules survive restart".
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("chronos.db");
        let path_str = path.to_str().unwrap();
        let job_id;
        {
            let store = SqliteStore::open(path_str).unwrap();
            let job = store
                .create_job(spec("prod", "restart-me"), creator(), now())
                .unwrap();
            job_id = job.id;
        }
        // New process would go here — we just re-open.
        let reopened = SqliteStore::open(path_str).unwrap();
        let job = reopened.get_job(job_id).unwrap().unwrap();
        assert_eq!(job.namespace, "prod");
        assert_eq!(job.name, "restart-me");
    }

    // ------------------------------------------------------------
    // delete_execution / delete_occurrence (retention compactor)
    // ------------------------------------------------------------

    #[test]
    fn sqlite_delete_execution_removes_terminal_execution() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let exec = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                exec.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        store.delete_execution(exec.id).unwrap();
        assert!(store.get_execution(exec.id).unwrap().is_none());
    }

    #[test]
    fn sqlite_delete_execution_refuses_active_execution() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job_id = Uuid::now_v7();
        let occ_id = Uuid::now_v7();
        let pending = store
            .create_execution(occ_id, job_id, 1, None, now())
            .unwrap();
        let err = store.delete_execution(pending.id).unwrap_err();
        assert!(
            matches!(err, SchedulerError::Conflict(_)),
            "expected Conflict for Pending, got {err:?}",
        );
        assert!(store.get_execution(pending.id).unwrap().is_some());
        let running = store
            .create_execution(occ_id, job_id, 2, None, now())
            .unwrap();
        store.mark_execution_running(running.id, now()).unwrap();
        let err = store.delete_execution(running.id).unwrap_err();
        assert!(
            matches!(err, SchedulerError::Conflict(_)),
            "expected Conflict for Running, got {err:?}",
        );
        assert!(store.get_execution(running.id).unwrap().is_some());
    }

    #[test]
    fn sqlite_delete_occurrence_cascades_to_executions() {
        let store = SqliteStore::open_in_memory().unwrap();
        let job = store
            .create_job(spec("prod", "cascade"), creator(), now())
            .unwrap();
        let sched = Datetime::from_unix_secs(1_800_000_100);
        let occ = Occurrence {
            id: occurrence_id(job.id, 1, sched),
            job_id: job.id,
            job_revision: 1,
            scheduled_at: sched,
            eligible_at: sched,
            deadline_at: None,
            state: OccurrenceState::Succeeded,
            created_at: now(),
            coalesced_count: 1,
        };
        store
            .materialize_occurrences(job.id, 1, vec![occ.clone()], None)
            .unwrap();
        let e1 = store
            .create_execution(occ.id, job.id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                e1.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        let e2 = store
            .create_execution(occ.id, job.id, 2, None, now())
            .unwrap();
        store
            .complete_execution(
                e2.id,
                crate::types::ExecutionState::Failed,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();
        let unrelated_occ = Uuid::now_v7();
        let e_other = store
            .create_execution(unrelated_occ, job.id, 1, None, now())
            .unwrap();
        store
            .complete_execution(
                e_other.id,
                crate::types::ExecutionState::Succeeded,
                crate::types::ExecutionResult::Success(vec![]),
                now(),
            )
            .unwrap();

        store.delete_occurrence(occ.id).unwrap();

        assert!(store.get_occurrence(occ.id).unwrap().is_none());
        assert!(store.get_execution(e1.id).unwrap().is_none());
        assert!(store.get_execution(e2.id).unwrap().is_none());
        assert!(store.get_execution(e_other.id).unwrap().is_some());
    }
}
