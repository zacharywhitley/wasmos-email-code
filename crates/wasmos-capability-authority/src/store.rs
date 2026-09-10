//! Persistence for [`Grant`] rows.
//!
//! Defines the [`GrantStore`] trait — a small CRUD surface the
//! [`crate::authority::CapabilityAuthority`] talks to — plus the
//! concrete `SqliteGrantStore` implementation. On native targets the
//! store is backed by `rusqlite` (bundled libsqlite3-sys); on
//! `wasm32-wasip2` the substrate switches to the sqlink WIT-imported
//! SQLite component (`sqlink:wasm@0.1.0/high-level`) so the bundled
//! C compile does not need a WASI sysroot. Both impls share the same
//! schema and public API; see `SqliteGrantStore` module resolution
//! below for the target-specific selection.
//!
//! Per ADR-0011 §Persistence, the authority owns its own
//! `SqliteGrantStore` rather than sharing the `SqlService`'s
//! `:memory:` — losing the grant table on process restart would make
//! the S7 enforce flip unsound.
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
    Sqlite(String),
    /// The store's mutex was poisoned by a panicked writer. Fresh
    /// callers get this rather than silently observing partial state.
    #[error("store mutex poisoned")]
    Poisoned,
    /// Filter argument to `list` failed to parse.
    #[error("invalid filter: {0}")]
    InvalidFilter(String),
    /// Filesystem precondition failure surfacing from
    /// `SqliteGrantStore::open` — currently only "parent directory
    /// missing" (auto-`mkdir` is deliberately the caller's decision
    /// per ADR-0011 §Persistence — the authority does not mint
    /// arbitrary directories under an operator-supplied path).
    #[error("io: {0}")]
    Io(std::io::Error),
}

#[cfg(not(target_arch = "wasm32"))]
impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sqlite(e.to_string())
    }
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
// Shared helpers
// ---------------------------------------------------------------------

pub(crate) fn parse_principal_kind(
    kind: &str,
) -> Result<crate::principal::PrincipalKind, StoreError> {
    use crate::principal::PrincipalKind::{Boot, Component, Service, Session, User};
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

/// SQLite `INTEGER` is `i64`; wall-clock nanoseconds fit until year
/// 2262 so the reinterpret cast is safe for every real-world
/// timestamp. Saturate at `i64::MAX` on the pathological arm rather
/// than truncate.
pub(crate) fn u64_to_sql(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

pub(crate) fn sql_to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

/// Serialize a grant into the nine column tuple its rows carry.
#[allow(clippy::type_complexity)]
pub(crate) fn grant_to_row_tuple(
    g: &Grant,
) -> Result<
    (
        String,
        String,
        String,
        String,
        Option<i64>,
        String,
        i64,
        Option<i64>,
        Option<String>,
    ),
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

/// Decode a nine-column tuple back into a [`Grant`]. Column names
/// exactly match the schema block at the module docstring.
pub(crate) fn row_tuple_to_grant(
    id_str: &str,
    principal_json: &str,
    cap_str: &str,
    constraints_json: &str,
    expires_at: Option<i64>,
    granted_by_json: &str,
    granted_at: i64,
    revoked_at: Option<i64>,
    provenance: Option<String>,
) -> Result<Grant, StoreError> {
    let grant_id =
        Uuid::parse_str(id_str).map_err(|e| StoreError::Codec(format!("grant_id: {e}")))?;
    let principal = serde_json::from_str(principal_json)
        .map_err(|e| StoreError::Codec(format!("principal: {e}")))?;
    let capability = wasmos_capability::CapabilityId::new(cap_str)
        .map_err(|e| StoreError::Codec(format!("capability: {e}")))?;
    let constraints = serde_json::from_str(constraints_json)
        .map_err(|e| StoreError::Codec(format!("constraints: {e}")))?;
    let granted_by = serde_json::from_str(granted_by_json)
        .map_err(|e| StoreError::Codec(format!("granted_by: {e}")))?;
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

// ---------------------------------------------------------------------
// SqliteGrantStore — target-specific impl selection
// ---------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::SqliteGrantStore;

#[cfg(target_arch = "wasm32")]
mod wit;
#[cfg(target_arch = "wasm32")]
pub use wit::SqliteGrantStore;

// ---------------------------------------------------------------------
// Tests — exercise the native SqliteGrantStore end-to-end. The wasm32
// impl needs an integration harness with a real sqlink runtime
// component providing the WIT export; that lands separately.
// ---------------------------------------------------------------------

#[cfg(all(test, not(target_arch = "wasm32")))]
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
        let a = mk_grant("wasmos:component-manager/load", Principal::user("alice"));
        let b = mk_grant("wasmos:component-manager/load", Principal::user("bob"));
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
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("grants.sqlite3");

        let g = mk_grant(
            "wasmos:capability-authority/admin",
            Principal::service("wasmos-runtime"),
        );
        {
            let store = SqliteGrantStore::open(&path).expect("open fresh");
            store.put(&g).expect("put on fresh store");
        }
        let store = SqliteGrantStore::open(&path).expect("reopen existing");
        let listed = store.list(GrantFilter::any()).expect("list");
        assert_eq!(listed.len(), 1, "grant should have persisted");
        assert_eq!(listed[0], g);
    }

    #[test]
    fn open_missing_parent_dir_returns_io_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let missing = tmp.path().join("nope").join("grants.sqlite3");
        let err =
            SqliteGrantStore::open(&missing).expect_err("open with missing parent must error");
        match err {
            StoreError::Io(io) => {
                assert_eq!(io.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("expected StoreError::Io, got {other:?}"),
        }
    }

    #[test]
    fn list_expired_returns_ids_past_now_and_still_live() {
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
        for g in [
            &live_no_ttl,
            &expiring_soon,
            &expiring_later,
            &already_revoked,
        ] {
            store.put(g).unwrap();
        }

        let ids = store.list_expired(200).unwrap();
        assert_eq!(ids, vec![expiring_soon.grant_id]);

        let ids = store.list_expired(1000).unwrap();
        assert_eq!(ids, vec![expiring_soon.grant_id, expiring_later.grant_id]);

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
