//! Transaction RAII guard for the Chronos SQLite backend.
//!
//! [`Tx::begin`] runs `BEGIN;` on the shared connection and returns a
//! guard whose [`Drop`] issues a best-effort `ROLLBACK;` if
//! [`Tx::commit`] was not called first. This mirrors the coarse-lock
//! atomicity contract of [`crate::store::InMemoryStore`].

use sqlite_component_core::db::Connection;

use super::error::convert_err;
use crate::types::SchedulerError;

pub(super) struct Tx<'a> {
    conn: &'a Connection,
    committed: bool,
}

impl<'a> Tx<'a> {
    pub(super) fn begin(conn: &'a Connection) -> Result<Self, SchedulerError> {
        conn.execute_batch("BEGIN;").map_err(convert_err)?;
        Ok(Self {
            conn,
            committed: false,
        })
    }

    pub(super) fn commit(mut self) -> Result<(), SchedulerError> {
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
