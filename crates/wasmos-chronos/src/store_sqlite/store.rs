//! [`SqliteStore`] — the shared-connection handle exposed by this
//! module.
//!
//! `Connection` is `Send + !Sync`. We wrap it in `Arc<Mutex<_>>`;
//! coarse locking matches [`crate::store::InMemoryStore`] and gives us
//! the same atomicity contract. Multi-connection reader/writer splits
//! are a future optimization if planner + dispatcher contention
//! becomes real.

use std::sync::{Arc, Mutex};

use sqlite_component_core::db::{Connection, OpenFlags};

use super::error::convert_err;
use super::schema::SCHEMA_V1;
use crate::types::SchedulerError;

/// SQLite-backed [`ChronosStore`](crate::store::ChronosStore).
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

    pub(super) fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, SchedulerError> {
        self.conn
            .lock()
            .map_err(|_| SchedulerError::InternalError("sqlite store mutex poisoned".into()))
    }
}
