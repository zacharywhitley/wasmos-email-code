//! Native SQLite-backed [`GrantStore`] via `rusqlite` (bundled
//! libsqlite3-sys). See the parent module docstring for the schema
//! and the wasm32-specific alternative.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use super::{
    grant_to_row_tuple, parse_principal_kind, row_tuple_to_grant, u64_to_sql, GrantFilter,
    GrantStore, StoreError,
};
use crate::grant::Grant;

/// `rusqlite`-backed [`GrantStore`].
///
/// Interior mutability via `Mutex<Connection>` — SQLite connections
/// are not `Sync`. Every method takes the mutex, performs its
/// query/exec, and releases; there is no long-running borrow.
pub struct SqliteGrantStore {
    conn: Mutex<Connection>,
}

impl std::fmt::Debug for SqliteGrantStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteGrantStore")
            .field("conn", &"<rusqlite::Connection>")
            .finish()
    }
}

impl SqliteGrantStore {
    /// Open a fresh `:memory:` store. Used by unit + integration
    /// tests and by `GenesisPolicy::Genesis` when no on-disk
    /// database is configured.
    ///
    /// # Errors
    ///
    /// Propagates any [`rusqlite::Error`] returned by
    /// [`Connection::open_in_memory`] or the `CREATE TABLE`
    /// bootstrap.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        Self::initialize(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Open a file-backed store at `path`. The file is created on
    /// first open; the schema is idempotent so a re-open is safe.
    ///
    /// Auto-`mkdir` is intentionally NOT performed: if `path`'s
    /// parent directory does not exist, [`StoreError::Io`] surfaces
    /// so the caller (bootstrap wiring / operator tooling) can
    /// decide whether to fabricate the directory, fail the boot, or
    /// point at a different location. Matches ADR-0011 §Persistence
    /// — the authority owns grant durability, not filesystem
    /// topology.
    ///
    /// # Errors
    ///
    /// - [`StoreError::Io`] if `path`'s parent directory does not
    ///   exist.
    /// - Any [`rusqlite::Error`] returned by [`Connection::open`] or
    ///   the `CREATE TABLE IF NOT EXISTS` bootstrap.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, StoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                return Err(StoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!(
                        "parent directory does not exist: {}",
                        parent.display()
                    ),
                )));
            }
        }
        let conn = Connection::open(path)?;
        Self::initialize(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn initialize(conn: &Connection) -> Result<(), StoreError> {
        conn.execute_batch(
            r"
            CREATE TABLE IF NOT EXISTS grants (
                id                TEXT PRIMARY KEY,
                principal_json    TEXT NOT NULL,
                capability        TEXT NOT NULL,
                constraints_json  TEXT NOT NULL,
                expires_at        INTEGER,
                granted_by_json   TEXT NOT NULL,
                granted_at        INTEGER NOT NULL,
                revoked_at        INTEGER,
                provenance        TEXT
            );
            CREATE INDEX IF NOT EXISTS grants_principal_idx
                ON grants(principal_json);
            CREATE INDEX IF NOT EXISTS grants_capability_idx
                ON grants(capability);
            ",
        )?;
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, StoreError> {
        self.conn.lock().map_err(|_| StoreError::Poisoned)
    }
}

impl GrantStore for SqliteGrantStore {
    fn load(&self, grant_id: Uuid) -> Result<Grant, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, principal_json, capability, constraints_json, \
                    expires_at, granted_by_json, granted_at, \
                    revoked_at, provenance \
             FROM grants WHERE id = ?1",
        )?;
        let row = stmt
            .query_row(params![grant_id.to_string()], row_to_grant)
            .optional()?;
        row.ok_or(StoreError::NotFound(grant_id))
    }

    fn put(&self, grant: &Grant) -> Result<(), StoreError> {
        let (id_str, p_json, cap, cs_json, exp, by_json, at, rev, prov) =
            grant_to_row_tuple(grant)?;
        let conn = self.lock()?;
        let inserted = conn.execute(
            "INSERT OR IGNORE INTO grants \
                (id, principal_json, capability, constraints_json, \
                 expires_at, granted_by_json, granted_at, \
                 revoked_at, provenance) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id_str, p_json, cap, cs_json, exp, by_json, at, rev, prov],
        )?;
        if inserted == 0 {
            return Err(StoreError::IdConflict(grant.grant_id));
        }
        Ok(())
    }

    fn delete(&self, grant_id: Uuid, revoked_at_ns: u64) -> Result<(), StoreError> {
        let conn = self.lock()?;
        let updated = conn.execute(
            "UPDATE grants SET revoked_at = ?2 WHERE id = ?1",
            params![grant_id.to_string(), u64_to_sql(revoked_at_ns)],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(grant_id));
        }
        Ok(())
    }

    fn list_expired(&self, now_ns: u64) -> Result<Vec<Uuid>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id FROM grants \
             WHERE expires_at IS NOT NULL \
               AND expires_at <= ?1 \
               AND revoked_at IS NULL \
             ORDER BY expires_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![u64_to_sql(now_ns)], |row| {
                let s: String = row.get(0)?;
                Uuid::parse_str(&s).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(CodecError(format!("grant_id: {e}"))),
                    )
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn list(&self, filter: GrantFilter<'_>) -> Result<Vec<Grant>, StoreError> {
        let conn = self.lock()?;
        let mut sql = String::from(
            "SELECT id, principal_json, capability, constraints_json, \
                    expires_at, granted_by_json, granted_at, \
                    revoked_at, provenance \
             FROM grants",
        );
        let mut wheres: Vec<&str> = Vec::new();
        let mut params_dyn: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(cap) = filter.capability {
            wheres.push("capability = ?");
            params_dyn.push(Box::new(cap.to_string()));
        }
        if let Some(principal) = filter.principal {
            let (kind, id) = principal
                .split_once(':')
                .ok_or_else(|| StoreError::InvalidFilter(
                    format!("principal filter must be 'kind:id', got {principal:?}"),
                ))?;
            let blob = serde_json::to_string(&crate::principal::Principal {
                kind: parse_principal_kind(kind)?,
                id: id.to_string(),
            })
            .map_err(|e| StoreError::Codec(format!("principal filter: {e}")))?;
            wheres.push("principal_json = ?");
            params_dyn.push(Box::new(blob));
        }
        if !wheres.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&wheres.join(" AND "));
        }
        sql.push_str(" ORDER BY granted_at ASC, id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let refs: Vec<&dyn rusqlite::ToSql> =
            params_dyn.iter().map(|b| b.as_ref()).collect();
        let rows = stmt
            .query_map(refs.as_slice(), row_to_grant)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn row_to_grant(row: &rusqlite::Row<'_>) -> rusqlite::Result<Grant> {
    let id_str: String = row.get(0)?;
    let principal_json: String = row.get(1)?;
    let cap_str: String = row.get(2)?;
    let constraints_json: String = row.get(3)?;
    let expires_at: Option<i64> = row.get(4)?;
    let granted_by_json: String = row.get(5)?;
    let granted_at: i64 = row.get(6)?;
    let revoked_at: Option<i64> = row.get(7)?;
    let provenance: Option<String> = row.get(8)?;

    row_tuple_to_grant(
        &id_str,
        &principal_json,
        &cap_str,
        &constraints_json,
        expires_at,
        &granted_by_json,
        granted_at,
        revoked_at,
        provenance,
    )
    .map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(CodecError(e.to_string())),
        )
    })
}

#[derive(Debug)]
struct CodecError(String);
impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CodecError {}
