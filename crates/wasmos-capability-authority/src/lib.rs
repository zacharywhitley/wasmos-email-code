//! `wasmos-capability-authority` — ADR-0011 Slice S1.
//!
//! Publishes four administrative procedures under the
//! `wasmos.capabilities` schema as a native Rust [`ProcedureProvider`]:
//!
//! | Procedure | Class | Required capability |
//! |---|---|---|
//! | `wasmos.capabilities.grant(principal, capability, constraints, ttl_secs?)` | `atomic` | `wasmos:capability-authority/admin` |
//! | `wasmos.capabilities.revoke(grant_id)` | `atomic` | `wasmos:capability-authority/admin` |
//! | `wasmos.capabilities.list(principal?, capability?)` | `idempotent` | `wasmos:capability-authority/admin` |
//! | `wasmos.capabilities.check(principal, capability, constraints)` | `idempotent` | `wasmos:capability-authority/read` |
//!
//! # Slice S3 boundary
//!
//! - `grant` / `revoke` / `list` mutate the store + in-memory index
//!   and observe them on read. Grants persist through a dedicated
//!   [`store::SqliteGrantStore`] — **not** the SqlService's
//!   `:memory:`, per ADR-0011 §Persistence.
//! - `check` performs **real matching** as of Slice-S3: the
//!   secondary `(principal, capability)` index picks candidates,
//!   revocation + expiry (via an injectable [`authority::Clock`]) +
//!   exact-JSON constraint equality filter the survivors, and
//!   `Decision::Deny(reason)` carries an operator-facing explanation
//!   that the CALL surface INFO-logs. The contract to callers stays
//!   bool-only (S7 central-check reads either `Permit` or `Deny(_)`).
//! - `ProjectionProvider` remains deferred to Slice-S4; bootstrap
//!   wiring (`Bootstrap::authority()`, `GenesisPolicy::Recovery`)
//!   remains deferred to Slice-S5.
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
//! `wasmos-runtime` call site or in test harnesses:
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_capability_authority::{
//!     install, CapabilityAuthority, GenesisPolicy, SqliteGrantStore,
//! };
//! use wasmos_sql_types::procedures::ProcedureProvider;
//!
//! let store = Arc::new(SqliteGrantStore::open_in_memory()?);
//! let authority = Arc::new(CapabilityAuthority::open(store, GenesisPolicy::None)?);
//! let provider: Arc<dyn ProcedureProvider> = install(authority);
//! sql_service.register_procedure_provider(provider);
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
#![forbid(unsafe_code)]

pub mod authority;
pub mod grant;
pub mod principal;
pub mod procedures;
pub mod provider;
pub mod store;

use std::sync::Arc;
use wasmos_sql_types::procedures::ProcedureProvider;

pub use authority::{
    constraints_satisfy, AuthorityError, CapabilityAuthority, Clock, Decision,
    GenesisPolicy, SystemClock, CAP_ADMIN, CAP_READ, SCHEMA,
};
pub use grant::{Constraint, Grant};
pub use principal::{Principal, PrincipalKind};
pub use store::{GrantFilter, GrantStore, SqliteGrantStore, StoreError};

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
