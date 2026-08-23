//! SQLite error mapping for Chronos.
//!
//! The audit noted the workspace's existing message-substring matching
//! (`wasmos::sql::map_sqlite_err`) is documented as "brittle in
//! principle". Chronos does not copy that pattern — it matches on
//! SQLite's stable `extended_code`
//! (`SQLITE_CONSTRAINT_UNIQUE = 2067`, etc.).

use sqlite_component_core::db::Error as SqliteError;

use crate::types::SchedulerError;

/// SQLite extended result code for a UNIQUE constraint violation.
pub(super) const SQLITE_CONSTRAINT_UNIQUE: i32 = 2067;
/// SQLite extended result code for a PRIMARY KEY constraint violation.
pub(super) const SQLITE_CONSTRAINT_PRIMARYKEY: i32 = 1555;

pub(super) fn convert_err(e: SqliteError) -> SchedulerError {
    match e.extended_code {
        SQLITE_CONSTRAINT_UNIQUE | SQLITE_CONSTRAINT_PRIMARYKEY => {
            SchedulerError::Conflict(e.message)
        }
        _ => SchedulerError::StorageError(format!("sqlite: {}", e.message)),
    }
}
