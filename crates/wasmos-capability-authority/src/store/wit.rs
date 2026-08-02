//! wasm32-only WIT-imported SQLite-backed [`GrantStore`] consuming
//! SQLite as a component resource (`sqlink:wasm@0.1.0/high-level`).
//!
//! Same substrate the Chronos wasm32 store uses. See the parent
//! module docstring for the schema (identical to the native path)
//! and `docs/design/chronos-wasm32-status.md` for why the native
//! `rusqlite (bundled)` path does not work on `wasm32-wasip2`.

use std::sync::Mutex;

use uuid::Uuid;

use super::{
    grant_to_row_tuple, parse_principal_kind, row_tuple_to_grant, u64_to_sql, GrantFilter,
    GrantStore, StoreError,
};
use crate::grant::Grant;

mod bindings {
    // Inline world importing sqlink's high-level SQLite interface.
    // The `path` points at the workspace-shared WIT `deps/` tree,
    // matching the pattern in
    // `crates/wasmos-chronos/src/store_sqlite_wit.rs`. Bump both
    // together if either changes.
    wit_bindgen::generate!({
        inline: r#"
            package wasmos:capability-authority-wit-store@0.1.0;

            world wit-grant-store {
                import sqlink:wasm/high-level@0.1.0;
            }
        "#,
        path: "../../wit/deps/sqlink-wasm",
        generate_all,
    });
}

use bindings::sqlink::wasm::high_level::{
    Connection as WitConnection, DatabaseError as WitDatabaseError, OpenMode as WitOpenMode,
    Value as WitValue,
};

fn convert_err(e: WitDatabaseError) -> StoreError {
    StoreError::Sqlite(format!("code={} msg={}", e.extended_code, e.message))
}

/// wasm32-only SQLite-backed [`GrantStore`] via WIT.
pub struct SqliteGrantStore {
    conn: Mutex<WitConnection>,
}

impl std::fmt::Debug for SqliteGrantStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteGrantStore").finish_non_exhaustive()
    }
}

// SAFETY: `wasm32-wasip2` is single-threaded; the WIT-generated
// `Connection` resource handle is pinned to the sole guest thread.
// Mirrors the same `unsafe impl` block Chronos ships in
// `wasmos-chronos/src/store_sqlite_wit.rs`. The `Send + Sync` bound
// is inherited from the trait; there is no cross-thread access
// possible in the wasm-guest world.
#[allow(unsafe_code)]
unsafe impl Send for SqliteGrantStore {}
#[allow(unsafe_code)]
unsafe impl Sync for SqliteGrantStore {}

impl SqliteGrantStore {
    /// Open a fresh in-memory store.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = WitConnection::new(":memory:", WitOpenMode::Memory);
        Self::initialize(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Open a file-backed store at `path`. On wasm32 the sqlink
    /// runtime component picks the VFS; the caller-facing contract
    /// is otherwise identical to the native impl.
    pub fn open<P: AsRef<std::path::Path>>(path: P) -> Result<Self, StoreError> {
        let path_str = path
            .as_ref()
            .to_str()
            .ok_or_else(|| StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "path is not valid UTF-8",
            )))?
            .to_string();
        let conn = WitConnection::new(&path_str, WitOpenMode::ReadWriteCreate);
        Self::initialize(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn initialize(conn: &WitConnection) -> Result<(), StoreError> {
        // WIT `execute` runs one statement at a time; split on `;`.
        // Safe here because the schema contains no string literals
        // with embedded semicolons.
        const DDL: &str = "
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
        ";
        for stmt in DDL.split(';') {
            let trimmed = stmt.trim();
            if trimmed.is_empty() {
                continue;
            }
            conn.execute(trimmed).map_err(convert_err)?;
        }
        Ok(())
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, WitConnection>, StoreError> {
        self.conn.lock().map_err(|_| StoreError::Poisoned)
    }
}

fn wit_opt_i64(v: Option<i64>) -> WitValue {
    match v {
        Some(i) => WitValue::Integer(i),
        None => WitValue::Null,
    }
}

fn wit_opt_text(v: Option<String>) -> WitValue {
    match v {
        Some(s) => WitValue::Text(s),
        None => WitValue::Null,
    }
}

fn read_text(v: &WitValue) -> Result<String, StoreError> {
    match v {
        WitValue::Text(s) => Ok(s.clone()),
        other => Err(StoreError::Codec(format!(
            "expected TEXT column, got {other:?}"
        ))),
    }
}

fn read_i64(v: &WitValue) -> Result<i64, StoreError> {
    match v {
        WitValue::Integer(i) => Ok(*i),
        other => Err(StoreError::Codec(format!(
            "expected INTEGER column, got {other:?}"
        ))),
    }
}

fn read_i64_opt(v: &WitValue) -> Result<Option<i64>, StoreError> {
    match v {
        WitValue::Null => Ok(None),
        WitValue::Integer(i) => Ok(Some(*i)),
        other => Err(StoreError::Codec(format!(
            "expected nullable INTEGER, got {other:?}"
        ))),
    }
}

fn read_text_opt(v: &WitValue) -> Result<Option<String>, StoreError> {
    match v {
        WitValue::Null => Ok(None),
        WitValue::Text(s) => Ok(Some(s.clone())),
        other => Err(StoreError::Codec(format!(
            "expected nullable TEXT, got {other:?}"
        ))),
    }
}

impl GrantStore for SqliteGrantStore {
    fn load(&self, grant_id: Uuid) -> Result<Grant, StoreError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Text(grant_id.to_string())];
        let result = conn
            .query_with_params(
                "SELECT id, principal_json, capability, constraints_json,
                        expires_at, granted_by_json, granted_at,
                        revoked_at, provenance
                 FROM grants WHERE id = ?1",
                &params,
            )
            .map_err(convert_err)?;
        let Some(row) = result.rows.into_iter().next() else {
            return Err(StoreError::NotFound(grant_id));
        };
        let cols = &row.columns;
        if cols.len() < 9 {
            return Err(StoreError::Codec(format!(
                "grants SELECT returned {} columns, expected 9",
                cols.len()
            )));
        }
        row_tuple_to_grant(
            &read_text(&cols[0])?,
            &read_text(&cols[1])?,
            &read_text(&cols[2])?,
            &read_text(&cols[3])?,
            read_i64_opt(&cols[4])?,
            &read_text(&cols[5])?,
            read_i64(&cols[6])?,
            read_i64_opt(&cols[7])?,
            read_text_opt(&cols[8])?,
        )
    }

    fn put(&self, grant: &Grant) -> Result<(), StoreError> {
        let (id_str, p_json, cap, cs_json, exp, by_json, at, rev, prov) =
            grant_to_row_tuple(grant)?;
        let conn = self.lock()?;
        let params = vec![
            WitValue::Text(id_str),
            WitValue::Text(p_json),
            WitValue::Text(cap),
            WitValue::Text(cs_json),
            wit_opt_i64(exp),
            WitValue::Text(by_json),
            WitValue::Integer(at),
            wit_opt_i64(rev),
            wit_opt_text(prov),
        ];
        let exec = conn
            .execute_with_params(
                "INSERT OR IGNORE INTO grants
                    (id, principal_json, capability, constraints_json,
                     expires_at, granted_by_json, granted_at,
                     revoked_at, provenance)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                &params,
            )
            .map_err(convert_err)?;
        if exec.changes == 0 {
            return Err(StoreError::IdConflict(grant.grant_id));
        }
        Ok(())
    }

    fn delete(&self, grant_id: Uuid, revoked_at_ns: u64) -> Result<(), StoreError> {
        let conn = self.lock()?;
        let params = vec![
            WitValue::Text(grant_id.to_string()),
            WitValue::Integer(u64_to_sql(revoked_at_ns)),
        ];
        let exec = conn
            .execute_with_params(
                "UPDATE grants SET revoked_at = ?2 WHERE id = ?1",
                &params,
            )
            .map_err(convert_err)?;
        if exec.changes == 0 {
            return Err(StoreError::NotFound(grant_id));
        }
        Ok(())
    }

    fn list_expired(&self, now_ns: u64) -> Result<Vec<Uuid>, StoreError> {
        let conn = self.lock()?;
        let params = vec![WitValue::Integer(u64_to_sql(now_ns))];
        let result = conn
            .query_with_params(
                "SELECT id FROM grants
                 WHERE expires_at IS NOT NULL
                   AND expires_at <= ?1
                   AND revoked_at IS NULL
                 ORDER BY expires_at ASC, id ASC",
                &params,
            )
            .map_err(convert_err)?;
        let mut out = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            let s = read_text(&row.columns[0])?;
            let id = Uuid::parse_str(&s)
                .map_err(|e| StoreError::Codec(format!("grant_id: {e}")))?;
            out.push(id);
        }
        Ok(out)
    }

    fn list(&self, filter: GrantFilter<'_>) -> Result<Vec<Grant>, StoreError> {
        let conn = self.lock()?;
        let mut sql = String::from(
            "SELECT id, principal_json, capability, constraints_json,
                    expires_at, granted_by_json, granted_at,
                    revoked_at, provenance
             FROM grants",
        );
        let mut wheres: Vec<String> = Vec::new();
        let mut params: Vec<WitValue> = Vec::new();
        if let Some(cap) = filter.capability {
            params.push(WitValue::Text(cap.to_string()));
            wheres.push(format!("capability = ?{}", params.len()));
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
            params.push(WitValue::Text(blob));
            wheres.push(format!("principal_json = ?{}", params.len()));
        }
        if !wheres.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&wheres.join(" AND "));
        }
        sql.push_str(" ORDER BY granted_at ASC, id ASC");
        let result = conn
            .query_with_params(&sql, &params)
            .map_err(convert_err)?;
        let mut out = Vec::with_capacity(result.rows.len());
        for row in &result.rows {
            let cols = &row.columns;
            if cols.len() < 9 {
                return Err(StoreError::Codec(format!(
                    "grants list SELECT returned {} columns, expected 9",
                    cols.len()
                )));
            }
            out.push(row_tuple_to_grant(
                &read_text(&cols[0])?,
                &read_text(&cols[1])?,
                &read_text(&cols[2])?,
                &read_text(&cols[3])?,
                read_i64_opt(&cols[4])?,
                &read_text(&cols[5])?,
                read_i64(&cols[6])?,
                read_i64_opt(&cols[7])?,
                read_text_opt(&cols[8])?,
            )?);
        }
        Ok(out)
    }
}
