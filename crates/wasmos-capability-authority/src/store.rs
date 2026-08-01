//! Persistence for [`Grant`] rows.
//!
//! Defines the [`GrantStore`] trait — a small CRUD surface the
//! [`crate::authority::CapabilityAuthority`] talks to — and one
//! concrete implementation, [`SqliteGrantStore`], backed by
//! `rusqlite`. Per ADR-0011 §Persistence, the authority owns its
//! own SQLite `Connection` rather than sharing the `SqlService`'s
//! `:memory:` — losing the grant table on process restart would
//! make the S7 enforce flip unsound.
//!
//! # S1 scope
//!
//! - `Mutex<Connection>` interior mutability so the store is
//!   `Send + Sync` behind an `Arc<dyn GrantStore>`.
//! - `open_in_memory()` for tests + `open(path)` for a file-backed
//!   store; both share the same `initialize` schema pass.
//! - Soft-revoke via `delete(...)` stamps `revoked_at` — the S3
//!   real-check pass filters on this column; S1 tests observe it
//!   via [`GrantStore::load`].
//!
//! # Schema
//!
//! ```sql
//! CREATE TABLE grants (
//!   id                TEXT PRIMARY KEY,   -- grant_id (UUIDv7)
//!   principal_json    TEXT NOT NULL,      -- serde_json(Principal)
//!   capability        TEXT NOT NULL,      -- CapabilityId display string
//!   constraints_json  TEXT NOT NULL,      -- serde_json(Vec<Constraint>)
//!   expires_at        INTEGER,            -- nullable u64 ns
//!   granted_by_json   TEXT NOT NULL,      -- serde_json(Principal)
//!   granted_at        INTEGER NOT NULL,   -- u64 ns
//!   revoked_at        INTEGER,            -- nullable u64 ns
//!   provenance        TEXT                -- nullable
//! );
//! ```

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::grant::Grant;

/// Errors the store can surface. Kept as an `Error` enum so the
/// authority can map cleanly to `ProcedureError` at the invoke
/// boundary without a stringly-typed round-trip.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// `load` / `delete` looked up a `grant_id` that is not present.
    #[error("grant not found: {0}")]
    NotFound(Uuid),
    /// `put` attempted to insert a row whose id already exists in
    /// the store. Callers MUST fabricate a fresh `grant_id` per
    /// grant.
    #[error("grant id conflict: {0}")]
    IdConflict(Uuid),
    /// Row encoding / decoding failed (JSON, capability grammar,
    /// integer overflow, …).
    #[error("codec: {0}")]
    Codec(String),
    /// Underlying SQLite driver error.
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// The store's mutex was poisoned by a panicked writer. Fresh
    /// callers get this rather than silently observing partial state.
    #[error("store mutex poisoned")]
    Poisoned,
    /// Filter argument to `list` failed to parse.
    #[error("invalid filter: {0}")]
    InvalidFilter(String),
    /// Filesystem precondition failure surfacing from
    /// [`SqliteGrantStore::open`] — currently only "parent directory
    /// missing" (auto-`mkdir` is deliberately the caller's decision
    /// per ADR-0011 §Persistence — the authority does not mint
    /// arbitrary directories under an operator-supplied path).
    #[error("io: {0}")]
    Io(std::io::Error),
}

/// CRUD surface the authority talks to. Keep it small so a future
/// remote/etcd-backed store lands as an alternative impl without a
/// trait-shape migration.
pub trait GrantStore: Send + Sync {
    /// Fetch one grant by id.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] if the id is not present; codec
    /// errors surface as [`StoreError::Codec`].
    fn load(&self, grant_id: Uuid) -> Result<Grant, StoreError>;

    /// Insert a fresh grant.
    ///
    /// # Errors
    ///
    /// [`StoreError::IdConflict`] if `grant.grant_id` already
    /// exists.
    fn put(&self, grant: &Grant) -> Result<(), StoreError>;

    /// Soft-revoke a grant by stamping `revoked_at`. Rows stay in
    /// the store so `list(...)` can still surface them with the
    /// revocation marker visible.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] if the id is not present.
    fn delete(&self, grant_id: Uuid, revoked_at_ns: u64) -> Result<(), StoreError>;

    /// Enumerate every grant currently in the store, optionally
    /// filtered by principal or capability id.
    ///
    /// The list is not paginated — the store is small by
    /// construction (grants are administrative, not per-request).
    ///
    /// # Errors
    ///
    /// Codec errors on any row surface as [`StoreError::Codec`];
    /// unparseable filter values surface as
    /// [`StoreError::InvalidFilter`].
    fn list(&self, filter: GrantFilter<'_>) -> Result<Vec<Grant>, StoreError>;

    /// Enumerate the ids of every grant that is **expired but still
    /// live** at wall-clock nanoseconds `now_ns`: `expires_at IS NOT
    /// NULL AND expires_at <= :now AND revoked_at IS NULL`.
    ///
    /// The comparison matches [`crate::authority::CapabilityAuthority::check`]
    /// — a grant `check()` already treats as expired must show up in
    /// this list so the S8 sweep physically actions what the check
    /// path logically ignores.
    ///
    /// Returns just ids (not full [`Grant`] rows) — the sweep loops
    /// them into [`GrantStore::delete`] one at a time and does not
    /// need any other column.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sqlite`] on driver failure.
    fn list_expired(&self, now_ns: u64) -> Result<Vec<Uuid>, StoreError>;
}

/// Optional selectors passed to [`GrantStore::list`]. Both fields
/// are `Option` so a call with no selector returns every row.
///
/// The filter is passed by value with `'a` lifetime rather than
/// separate `Option<&str>` fields so a future `constraints_filter`
/// or `active_only` boolean can be added without shifting the
/// callsite shape.
#[derive(Debug, Clone, Copy, Default)]
pub struct GrantFilter<'a> {
    /// Match rows whose `principal` matches this string form
    /// (`"kind:id"`, kebab-case kind). See
    /// [`GrantFilter::principal_str`].
    pub principal: Option<&'a str>,
    /// Match rows whose capability string equals this value
    /// byte-for-byte.
    pub capability: Option<&'a str>,
}

impl<'a> GrantFilter<'a> {
    /// Empty filter — matches every row.
    #[must_use]
    pub fn any() -> Self {
        Self::default()
    }

    /// Format helper for the string-shaped principal filter:
    /// `"{kind}:{id}"` where `kind` is the kebab-case
    /// [`crate::principal::PrincipalKind`] tag.
    ///
    /// Provided as a formatter helper on the filter type so tests
    /// and callers agree on the wire form without redefining it.
    #[must_use]
    pub fn principal_str(kind: &str, id: &str) -> String {
        format!("{kind}:{id}")
    }
}

// ---------------------------------------------------------------------
// SqliteGrantStore
// ---------------------------------------------------------------------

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
            // `Path::parent()` returns `Some("")` for a bare
            // filename in the current dir — treat that as "no
            // parent to validate" rather than as a missing dir.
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
            grant_to_row(grant)?;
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
        // Same expiry rule the check() path uses: `exp <= now`.
        // Rows with `revoked_at` set are excluded — the sweep is a
        // no-op on grants that already carry a revocation stamp
        // (whether from an operator revoke or a prior sweep pass).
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
                        Box::new(codec_err(format!("grant_id: {e}"))),
                    )
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn list(&self, filter: GrantFilter<'_>) -> Result<Vec<Grant>, StoreError> {
        let conn = self.lock()?;
        // Two dynamic filters compose additively; keep the SQL
        // literal simple by materialising the parameter vector.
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
            // Store column is JSON; match by parsing the filter and
            // comparing the deserialized principal against the row's.
            // For S1 we equality-match the raw JSON blob assembled
            // from `{"kind":"<kind>","id":"<id>"}`. Split on the
            // first ':' to get kind:id.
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
        // rusqlite wants a slice of &dyn ToSql.
        let refs: Vec<&dyn rusqlite::ToSql> =
            params_dyn.iter().map(|b| b.as_ref()).collect();
        let rows = stmt
            .query_map(refs.as_slice(), row_to_grant)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn parse_principal_kind(
    kind: &str,
) -> Result<crate::principal::PrincipalKind, StoreError> {
    use crate::principal::PrincipalKind::*;
    match kind {
        "boot" => Ok(Boot),
        "component" => Ok(Component),
        "session" => Ok(Session),
        "service" => Ok(Service),
        "user" => Ok(User),
        other => Err(StoreError::InvalidFilter(format!(
            "unknown principal kind: {other:?}"
        ))),
    }
}

// ---------------------------------------------------------------------
// Row encode / decode.
// ---------------------------------------------------------------------

#[allow(clippy::type_complexity)]
fn grant_to_row(
    g: &Grant,
) -> Result<
    (String, String, String, String, Option<i64>, String, i64, Option<i64>, Option<String>),
    StoreError,
> {
    let principal_json = serde_json::to_string(&g.principal)
        .map_err(|e| StoreError::Codec(format!("principal: {e}")))?;
    let granted_by_json = serde_json::to_string(&g.granted_by)
        .map_err(|e| StoreError::Codec(format!("granted_by: {e}")))?;
    let constraints_json = serde_json::to_string(&g.constraints)
        .map_err(|e| StoreError::Codec(format!("constraints: {e}")))?;
    Ok((
        g.grant_id.to_string(),
        principal_json,
        g.capability.as_str().to_string(),
        constraints_json,
        g.expires_at.map(u64_to_sql),
        granted_by_json,
        u64_to_sql(g.granted_at),
        g.revoked_at.map(u64_to_sql),
        g.provenance.clone(),
    ))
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

    let grant_id = Uuid::parse_str(&id_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(codec_err(format!("grant_id: {e}"))),
        )
    })?;
    let principal = serde_json::from_str(&principal_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            Box::new(codec_err(format!("principal: {e}"))),
        )
    })?;
    let capability = wasmos_capability::CapabilityId::new(cap_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            Box::new(codec_err(format!("capability: {e}"))),
        )
    })?;
    let constraints = serde_json::from_str(&constraints_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            Box::new(codec_err(format!("constraints: {e}"))),
        )
    })?;
    let granted_by = serde_json::from_str(&granted_by_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            5,
            rusqlite::types::Type::Text,
            Box::new(codec_err(format!("granted_by: {e}"))),
        )
    })?;

    Ok(Grant {
        grant_id,
        principal,
        capability,
        constraints,
        expires_at: expires_at.map(sql_to_u64),
        granted_by,
        granted_at: sql_to_u64(granted_at),
        revoked_at: revoked_at.map(sql_to_u64),
        provenance,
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

fn codec_err(msg: String) -> CodecError {
    CodecError(msg)
}

/// SQLite `INTEGER` is `i64`; wall-clock nanoseconds fit until year
/// 2262 so the reinterpret cast is safe for every real-world
/// timestamp. Saturate at `i64::MAX` on the pathological arm rather
/// than truncate.
fn u64_to_sql(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn sql_to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grant::{Constraint, Grant};
    use crate::principal::Principal;
    use wasmos_capability::CapabilityId;

    fn mk_grant(cap: &str, principal: Principal) -> Grant {
        Grant {
            grant_id: Uuid::now_v7(),
            principal,
            capability: CapabilityId::new(cap).unwrap(),
            constraints: vec![Constraint::new("scope", serde_json::json!("ws"))],
            expires_at: None,
            granted_by: Principal::service("wasmos-runtime"),
            granted_at: 1_700_000_000_000_000_000,
            revoked_at: None,
            provenance: None,
        }
    }

    #[test]
    fn open_in_memory_and_put_then_load() {
        let store = SqliteGrantStore::open_in_memory().unwrap();
        let g = mk_grant(
            "wasmos:capability-authority/admin",
            Principal::service("wasmos-runtime"),
        );
        store.put(&g).unwrap();
        let back = store.load(g.grant_id).unwrap();
        assert_eq!(g, back);
    }

    #[test]
    fn put_rejects_duplicate_id() {
        let store = SqliteGrantStore::open_in_memory().unwrap();
        let g = mk_grant("wasmos:capability-authority/read", Principal::user("a"));
        store.put(&g).unwrap();
        let err = store.put(&g).expect_err("second put must conflict");
        assert!(matches!(err, StoreError::IdConflict(id) if id == g.grant_id));
    }

    #[test]
    fn load_missing_reports_not_found() {
        let store = SqliteGrantStore::open_in_memory().unwrap();
        let missing = Uuid::now_v7();
        let err = store.load(missing).expect_err("must be not-found");
        assert!(matches!(err, StoreError::NotFound(id) if id == missing));
    }

    #[test]
    fn delete_stamps_revoked_at() {
        let store = SqliteGrantStore::open_in_memory().unwrap();
        let g = mk_grant("wasmos:capability-authority/admin", Principal::user("z"));
        store.put(&g).unwrap();
        store.delete(g.grant_id, 42).unwrap();
        let back = store.load(g.grant_id).unwrap();
        assert_eq!(back.revoked_at, Some(42));
    }

    #[test]
    fn delete_missing_reports_not_found() {
        let store = SqliteGrantStore::open_in_memory().unwrap();
        let missing = Uuid::now_v7();
        let err = store.delete(missing, 0).expect_err("must be not-found");
        assert!(matches!(err, StoreError::NotFound(id) if id == missing));
    }

    #[test]
    fn list_filters_by_capability_and_principal() {
        let store = SqliteGrantStore::open_in_memory().unwrap();
        let a = mk_grant(
            "wasmos:component-manager/load",
            Principal::user("alice"),
        );
        let b = mk_grant(
            "wasmos:component-manager/load",
            Principal::user("bob"),
        );
        let c = mk_grant(
            "wasmos:capability-authority/admin",
            Principal::user("alice"),
        );
        store.put(&a).unwrap();
        store.put(&b).unwrap();
        store.put(&c).unwrap();

        assert_eq!(store.list(GrantFilter::any()).unwrap().len(), 3);
        assert_eq!(
            store
                .list(GrantFilter {
                    capability: Some("wasmos:component-manager/load"),
                    ..Default::default()
                })
                .unwrap()
                .len(),
            2
        );
        let alice = GrantFilter::principal_str("user", "alice");
        assert_eq!(
            store
                .list(GrantFilter {
                    principal: Some(&alice),
                    ..Default::default()
                })
                .unwrap()
                .len(),
            2
        );
        // Both filters combined isolates one row.
        assert_eq!(
            store
                .list(GrantFilter {
                    principal: Some(&alice),
                    capability: Some("wasmos:component-manager/load"),
                })
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn file_backed_store_persists_grant_across_reopen() {
        // The whole reason `SqliteGrantStore::open(path)` exists:
        // grants must survive an authority restart so the S7
        // enforce flip stays sound across reboots. Write via one
        // handle, drop it, reopen the same file, observe the row.
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("grants.sqlite3");

        let g = mk_grant(
            "wasmos:capability-authority/admin",
            Principal::service("wasmos-runtime"),
        );
        {
            let store = SqliteGrantStore::open(&path).expect("open fresh");
            store.put(&g).expect("put on fresh store");
            // drop at end of scope closes the sqlite handle
        }
        // Reopen against the same path — schema init is idempotent
        // (CREATE ... IF NOT EXISTS) so the second open must succeed.
        let store = SqliteGrantStore::open(&path).expect("reopen existing");
        let listed = store.list(GrantFilter::any()).expect("list");
        assert_eq!(listed.len(), 1, "grant should have persisted");
        assert_eq!(listed[0], g);
    }

    #[test]
    fn open_missing_parent_dir_returns_io_error() {
        // Auto-mkdir is deliberately the caller's decision. Pointing
        // `open` at a path whose parent doesn't exist must surface
        // `StoreError::Io` rather than an opaque sqlite failure so
        // bootstrap wiring can distinguish "operator misconfigured
        // the path" from a real store corruption.
        let tmp = tempfile::tempdir().expect("tempdir");
        let missing = tmp.path().join("nope").join("grants.sqlite3");
        let err = SqliteGrantStore::open(&missing)
            .expect_err("open with missing parent must error");
        match err {
            StoreError::Io(io) => {
                assert_eq!(io.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("expected StoreError::Io, got {other:?}"),
        }
    }

    #[test]
    fn list_expired_returns_ids_past_now_and_still_live() {
        // S8 sweep contract: the store returns exactly the ids of
        // grants that are expired at `now` AND not yet revoked. The
        // authority-side sweep loops these into `delete(...)`. Match
        // the check() semantics (`exp <= now`) so a check-denied
        // grant is guaranteed to appear in this list.
        let store = SqliteGrantStore::open_in_memory().unwrap();
        let live_no_ttl = Grant {
            expires_at: None,
            ..mk_grant("wasmos:component-manager/load", Principal::user("a"))
        };
        let expiring_soon = Grant {
            expires_at: Some(100),
            ..mk_grant("wasmos:component-manager/load", Principal::user("b"))
        };
        let expiring_later = Grant {
            expires_at: Some(500),
            ..mk_grant("wasmos:component-manager/load", Principal::user("c"))
        };
        let already_revoked = Grant {
            expires_at: Some(50),
            revoked_at: Some(60),
            ..mk_grant("wasmos:component-manager/load", Principal::user("d"))
        };
        for g in [&live_no_ttl, &expiring_soon, &expiring_later, &already_revoked] {
            store.put(g).unwrap();
        }

        // At t=200 only `expiring_soon` qualifies (`live_no_ttl` has
        // no expiry, `expiring_later` is still in the future,
        // `already_revoked` is excluded regardless of expiry).
        let ids = store.list_expired(200).unwrap();
        assert_eq!(ids, vec![expiring_soon.grant_id]);

        // At t=1000 the second grant also qualifies; still no
        // `already_revoked` because `revoked_at` filters it out.
        let ids = store.list_expired(1000).unwrap();
        assert_eq!(ids, vec![expiring_soon.grant_id, expiring_later.grant_id]);

        // At t=0 nothing qualifies (all expiries are strictly in the
        // future by the `exp <= now` rule).
        let ids = store.list_expired(0).unwrap();
        assert!(ids.is_empty(), "no expiries at t=0, got {ids:?}");
    }

    #[test]
    fn list_rejects_malformed_principal_filter() {
        let store = SqliteGrantStore::open_in_memory().unwrap();
        let err = store
            .list(GrantFilter {
                principal: Some("no-colon-here"),
                ..Default::default()
            })
            .expect_err("must reject filter without ':' separator");
        assert!(matches!(err, StoreError::InvalidFilter(_)), "{err:?}");
        let err = store
            .list(GrantFilter {
                principal: Some("Bogus:whatever"),
                ..Default::default()
            })
            .expect_err("must reject unknown kind");
        assert!(matches!(err, StoreError::InvalidFilter(_)), "{err:?}");
    }
}
