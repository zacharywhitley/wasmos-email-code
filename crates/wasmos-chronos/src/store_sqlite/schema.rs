//! Chronos SQLite schema DDL.
//!
//! [`SCHEMA_V1`] is executed at bootstrap via
//! [`sqlite_component_core::db::Connection::execute_batch`]. All tables
//! use `CREATE TABLE IF NOT EXISTS`, so re-running the bootstrap is
//! idempotent.

/// Chronos v1 schema. DDL runs at bootstrap via
/// [`Connection::execute_batch`]. `CREATE TABLE IF NOT EXISTS`
/// makes re-runs idempotent.
///
/// [`Connection::execute_batch`]: sqlite_component_core::db::Connection::execute_batch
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
