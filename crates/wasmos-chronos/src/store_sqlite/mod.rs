//! SQLite-backed [`ChronosStore`](crate::store::ChronosStore) via
//! SQLink's [`sqlite_component_core`].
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
//!
//! # Module layout
//!
//! - [`schema`] — `CREATE TABLE` DDL ([`SCHEMA_V1`]).
//! - [`error`] — SQLite extended-code -> `SchedulerError` mapping.
//! - [`convert`] — datetime <-> INTEGER ns and JSON blob serde.
//! - [`row`] — typed column extractors and state <-> string
//!   converters.
//! - [`tx`] — `BEGIN` / `COMMIT` / `ROLLBACK` RAII guard.
//! - [`store`] — the [`SqliteStore`] struct and open/lock plumbing.
//! - [`job_ops`], [`execution_ops`] — table-specific row helpers.
//! - [`chronos_impl`] — the `impl ChronosStore for SqliteStore`
//!   trait surface.

mod chronos_impl;
mod convert;
mod error;
mod execution_ops;
mod job_ops;
mod row;
mod schema;
mod store;
mod tx;

pub use schema::SCHEMA_V1;
pub use store::SqliteStore;

#[cfg(test)]
mod tests;
