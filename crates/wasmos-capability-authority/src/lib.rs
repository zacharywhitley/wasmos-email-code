//! `wasmos-capability-authority` — ADR-0011 Slices S1/S3/S4/S8.
//!
//! Publishes five administrative procedures under the
//! `wasmos.capabilities` schema as a native Rust [`ProcedureProvider`]
//! **and** three read-only relations as a native Rust
//! [`ProjectionProvider`] so operators can read grant state alongside
//! the CALL-mutable surface:
//!
//! | Procedure | Class | Required capability |
//! |---|---|---|
//! | `wasmos.capabilities.grant(principal, capability, constraints, ttl_secs?)` | `atomic` | `wasmos:capability-authority/admin` |
//! | `wasmos.capabilities.revoke(grant_id)` | `atomic` | `wasmos:capability-authority/admin` |
//! | `wasmos.capabilities.list(principal?, capability?)` | `idempotent` | `wasmos:capability-authority/admin` |
//! | `wasmos.capabilities.check(principal, capability, constraints)` | `idempotent` | `wasmos:capability-authority/read` |
//! | `wasmos.capabilities.sweep-expired()` | `atomic` | `wasmos:capability-authority/admin` |
//!
//! | Relation | Kind | Row grain |
//! |---|---|---|
//! | `wasmos.principals.principals` | snapshot | one row per distinct principal holding a grant |
//! | `wasmos.capabilities.capabilities` | snapshot | one row per distinct capability with at least one grant |
//! | `wasmos.grants.grants` | snapshot | one row per grant (live + soft-revoked) |
//!
//! # Slice S4/S8 boundary
//!
//! - `grant` / `revoke` / `list` / `sweep-expired` mutate the store
//!   + in-memory index and observe them on read. Grants persist
//!   through a dedicated [`store::SqliteGrantStore`] — **not** the
//!   SqlService's `:memory:`, per ADR-0011 §Persistence.
//! - `sweep-expired` (Slice-S8) turns the check-time expiry filter
//!   into an active soft-revoke pass: reads `now` from the reference
//!   [`authority::Clock`], asks the store for the ids of every
//!   `expires_at <= now AND revoked_at IS NULL` row, and calls the
//!   same `delete()` path `revoke` uses. Soft-delete (not hard-
//!   delete) preserves the audit trail and matches the projection
//!   shape operators already read.
//! - `check` performs **real matching** as of Slice-S3: the
//!   secondary `(principal, capability)` index picks candidates,
//!   revocation + expiry (via an injectable [`authority::Clock`]) +
//!   exact-JSON constraint equality filter the survivors, and
//!   `Decision::Deny(reason)` carries an operator-facing explanation
//!   that the CALL surface INFO-logs. The contract to callers stays
//!   bool-only (S7 central-check reads either `Permit` or `Deny(_)`).
//! - [`projections::AuthorityProjections`] is the Slice-S4 sibling of
//!   the ProcedureProvider impl — a small wrapper around
//!   `Arc<CapabilityAuthority>` that publishes the three tables
//!   above by walking the in-memory [`authority::GrantIndex`] on
//!   `scan()` (index is the fast path per Slice-S3; no store
//!   round-trip needed since the index mirrors every field the row
//!   shape reads).
//! - Bootstrap wiring (`Bootstrap::authority()`,
//!   `GenesisPolicy::Recovery`) remains deferred to Slice-S5;
//!   enforcement flip stays deferred to Slice-S7.
//!
//! # Capability grammar
//!
//! Every `required_capability` string follows ADR-0012
//! `<ns>:<subsystem>/<action>`. The pre-grammar strings ADR-0011
//! wrote (`wasmos.capability-authority` / `.read`) rewrote to
//! `wasmos:capability-authority/{admin,read}` per ADR-0012
//! §Migration.
//!
//! # Installation pattern
//!
//! The crate deliberately does **not** depend on `wasmos-runtime`
//! (owner of `SqlService`) so the future
//! `wasmos-runtime` → `wasmos-capability-authority` boot arrow
//! closes without a workspace cycle. Register the authority at the
//! `wasmos-runtime` call site or in test harnesses. Both the CALL
//! surface and the SELECT surface travel through separate `install*`
//! helpers so a caller can wire one or the other independently:
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_capability_authority::{
//!     install, install_projections, CapabilityAuthority,
//!     GenesisPolicy, SqliteGrantStore,
//! };
//!
//! let store = Arc::new(SqliteGrantStore::open_in_memory()?);
//! let authority = Arc::new(CapabilityAuthority::open(store, GenesisPolicy::None)?);
//! sql_service.register_procedure_provider(install(authority.clone()));
//! sql_service.register_provider(install_projections(authority));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Central capability enforcement
//!
//! The four procedures' `required_capability` strings are shipped
//! so the future capability-authority enforcement (S7) can bind
//! against a stable, ADR-0012 grammar-compliant set of names, but
//! the central check in `SqlService::execute_call` remains
//! present-but-permissive today (Slice 11 caveat at
//! `src/procedures.rs:37-40`). Real gating flips under the
//! `capability-authority.enforce = true` config flag once the
//! ecosystem has cutover — see ADR-0011 §Rollout S7.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
// `unsafe_code` is `forbid` on native (the crate has zero unsafe on
// that target) and relaxed to `deny` on `wasm32-*` because
// `store::wit::SqliteGrantStore` asserts `Send + Sync` on the
// WIT-generated `Connection` resource — safe in a single-threaded
// wasm-guest world (see the module-level SAFETY note) but requires
// the `unsafe impl` marker syntax. Mirrors the pattern
// `wasmos-chronos` uses for its own WIT store. `forbid` cannot be
// overridden per scope; `deny` can, and every allow is annotated at
// the impl site.
#![cfg_attr(not(target_arch = "wasm32"), forbid(unsafe_code))]
#![cfg_attr(target_arch = "wasm32", deny(unsafe_code))]

pub mod authority;
pub mod grant;
pub mod principal;
pub mod procedures;
pub mod projections;
pub mod provider;
pub mod store;
pub mod workflow_provider;

pub use workflow_provider::{
    AuthorityWorkflowProvider, WorkflowRecord as AuthorityWorkflowRecord,
    WorkflowState as AuthorityWorkflowState, AUTH_WORKFLOW_PREFIX,
};

use std::sync::Arc;
use wasmos_sql_types::procedures::ProcedureProvider;
use wasmos_sql_types::projections::ProjectionProvider;

pub use authority::{
    constraints_satisfy, identity_pattern_matches, network_grant_matches,
    AuthorityError, CapabilityAuthority, Clock, Decision, GenesisPolicy,
    SweepReport, SystemClock, BOOTSTRAP_SERVICE_ID, CAP_ADMIN,
    CAP_AUTHORITY_PREFIX, CAP_NETWORK_CONNECT, CAP_NETWORK_RECV,
    CAP_NETWORK_SEND, CAP_READ, NETWORK_CONNECT_IDENTITY_KEY,
    NETWORK_CONNECT_PROTOCOL_KEY, SCHEMA,
};
pub use grant::{Constraint, Grant};
pub use principal::{Principal, PrincipalKind};
pub use projections::{
    AuthorityProjections, RELATION_CAPABILITIES, RELATION_GRANTS,
    RELATION_PRINCIPALS, SCHEMA_CAPABILITIES, SCHEMA_GRANTS, SCHEMA_PRINCIPALS,
};
pub use store::{GrantFilter, GrantStore, SqliteGrantStore, StoreError};

pub use wasmos_capability::CapabilityId;

/// Upcast a [`CapabilityAuthority`] into an `Arc<dyn ProcedureProvider>`
/// so the caller can hand it to
/// `SqlService::register_procedure_provider` without naming the
/// trait object type at the call site.
///
/// Same "install fn" pattern the component-manager crate follows —
/// a SqlService-typed convenience wrapper cannot live here without
/// creating a workspace cycle with `wasmos-runtime`, so the shipped
/// shape is a cycle-free upcast and the caller performs the actual
/// `register_procedure_provider` call.
#[must_use]
pub fn install(authority: Arc<CapabilityAuthority>) -> Arc<dyn ProcedureProvider> {
    authority
}

/// Sibling of [`install`] — wraps the authority in an
/// [`AuthorityProjections`] adapter and upcasts to
/// `Arc<dyn ProjectionProvider>` so the caller can hand it to
/// `SqlService::register_provider` under the same cycle-free
/// discipline. Two traits, two wrappers: keeps the CALL-side
/// impl on the authority itself while letting the projection
/// wrapper evolve (row-level auth, filter pushdown, subscribe
/// delivery) without touching the authority handle.
///
/// ADR-0011 Slice-S4.
#[must_use]
pub fn install_projections(
    authority: Arc<CapabilityAuthority>,
) -> Arc<dyn ProjectionProvider> {
    Arc::new(AuthorityProjections::new(authority))
}
