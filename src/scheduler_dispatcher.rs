//! Bootstrap-side re-entrant dispatcher — the
//! [`ProcedureDispatcher`] the scheduler swaps in after
//! `build_service_graph` finishes.
//!
//! # Why not `Weak<SqlService>`
//!
//! The natural shape for a re-entrant dispatcher would be
//! `Weak<SqlService>` — resolve on dispatch, call
//! [`crate::sql::SqlService::dispatch_procedure`]. That shape does
//! not compile: [`SqlService`] transitively owns a
//! `duckdb::Connection`, whose internal `StatementCache` uses a
//! `RefCell`, so `SqlService: !Sync`. The
//! [`ProcedureDispatcher`] trait requires `Send + Sync` on the
//! dispatcher (so the scheduler's driver task can hold it across
//! await points), so a `Weak<SqlService>` field would fail the
//! trait bound.
//!
//! Instead we snapshot the pieces of state a re-entrant dispatch
//! needs — the [`ProcedureProvider`] vector, the optional
//! [`CapabilityAuthority`], and the boot-observed enforce flag —
//! into a Send + Sync struct. Each of those handles is itself
//! `Arc<dyn ... + Send + Sync>` (the trait objects mandate it), so
//! the snapshot is cheap (a handful of Arc bumps) and shares its
//! interior state with the live SqlService via `Arc`.
//!
//! # Cycle-breaking
//!
//! The one strong reference this dispatcher holds that could form a
//! cycle back to the SqlService is `Arc<dyn ProcedureProvider>` for
//! the scheduler's own provider — `SchedulerProcedureProvider`
//! holds `Arc<SchedulerEngine>`, and the engine's dispatcher slot
//! now holds `Arc<SqlServiceDispatcher>`, which in turn holds
//! `Arc<dyn ProcedureProvider>` for that same scheduler provider.
//! That's a strong cycle: the SqlService drops on System drop, but
//! the scheduler provider + engine + dispatcher keep each other
//! alive through this cycle until the scheduler is explicitly
//! shut down.
//!
//! The System owns the scheduler (`scheduler: Arc<SchedulerEngine>`
//! field), and [`crate::bootstrap::System::shutdown`] (when it
//! lands) will call `scheduler.shutdown(...)` which drops the
//! driver task, which drops its dispatcher-slot arc, which breaks
//! the cycle. Until an explicit shutdown surface lands the cycle
//! survives the System handle drop, which is a controlled leak
//! (equivalent to leaking one scheduler + one dispatcher per boot);
//! matches the pre-existing scheduler-crate limitation ADR-0013
//! calls out for the metadata-only engine.

use std::sync::Arc;

use wasmos_capability_authority::{
    CapabilityAuthority, CapabilityId, Decision, Principal, PrincipalKind,
};
use wasmos_sql_types::dispatcher::ProcedureDispatcher;
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureError, ProcedureProvider, ProcedureResult,
};
use wasmos_sql_types::Value;

/// Re-entrant [`ProcedureDispatcher`] backed by a snapshot of the
/// live SqlService's procedure-provider registry + authority. The
/// snapshot is taken once at boot; providers registered after
/// dispatcher construction are not visible.
///
/// The bootstrap flow constructs this AFTER `build_service_graph`
/// has finished registering every provider, so the snapshot covers
/// the full boot-time catalog.
pub struct SqlServiceDispatcher {
    /// Snapshot of the SqlService's `procedure_providers` vector.
    /// Each entry is an `Arc<dyn ProcedureProvider>` — cheap to
    /// clone, safe to hold across the dispatcher's Send + Sync
    /// bounds.
    providers: Vec<Arc<dyn ProcedureProvider>>,
    /// Optional authority for the S7 central check. `None` matches
    /// a boot without `sql.attach_authority(...)`; with the S5
    /// wiring the authority is always attached, so this is
    /// effectively `Some(_)` in production.
    authority: Option<Arc<CapabilityAuthority>>,
    /// Boot-observed value of `SqlService::enforce_capabilities`.
    /// Captured at snapshot time; changing it on the SqlService
    /// after construction does NOT propagate to this dispatcher (a
    /// second dispatcher would need to be constructed + swapped in).
    /// That matches the S7 rollout — the flip is a one-time boot
    /// decision, not a runtime knob to be poked.
    enforce_capabilities: bool,
}

impl SqlServiceDispatcher {
    /// Build a dispatcher from an already-populated SqlService.
    /// Call AFTER every provider has been registered so the
    /// snapshot covers the full catalog.
    ///
    /// The `authority` argument is optional so tests can build a
    /// dispatcher without a full authority instance; production
    /// boot always supplies one.
    #[must_use]
    pub fn from_sql_service(sql: &crate::sql::SqlService) -> Self {
        Self {
            providers: sql.procedure_providers_snapshot(),
            authority: sql.authority_snapshot(),
            enforce_capabilities: sql.enforce_capabilities(),
        }
    }

    /// Explicit-parts constructor. Preferred at boot when the caller
    /// already holds the pieces; sidesteps taking a `&SqlService`
    /// borrow when only the snapshot state is needed.
    #[must_use]
    pub fn new(
        providers: Vec<Arc<dyn ProcedureProvider>>,
        authority: Option<Arc<CapabilityAuthority>>,
        enforce_capabilities: bool,
    ) -> Self {
        Self {
            providers,
            authority,
            enforce_capabilities,
        }
    }
}

impl std::fmt::Debug for SqlServiceDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlServiceDispatcher")
            .field("providers", &self.providers.len())
            .field("has_authority", &self.authority.is_some())
            .field("enforce_capabilities", &self.enforce_capabilities)
            .finish()
    }
}

impl ProcedureDispatcher for SqlServiceDispatcher {
    fn dispatch(
        &self,
        schema: &str,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        // Fan-out matches SqlService::dispatch_procedure. Intrinsic
        // `wasmos.system.*` procedures are not reachable through
        // this snapshot — the scheduler firing target catalog does
        // not include them today, and re-invoking `wasmos.system.refresh`
        // through the scheduler would double-book refresh semantics
        // with the SqlService's own refresh. Anything under
        // `wasmos.system.*` resolves to NotFound here on purpose.
        for provider in &self.providers {
            for def in provider.procedures() {
                if def.schema_name == schema && def.procedure_name == procedure {
                    if self.enforce_capabilities {
                        let Some(authority) = self.authority.as_ref() else {
                            log::info!(
                                target: "wasmos.sql.capability_check",
                                "dispatch {schema}.{procedure} denied: \
                                 enforcement on but no authority in snapshot"
                            );
                            return Err(ProcedureError::Unauthorized);
                        };
                        let capability =
                            match CapabilityId::new(&def.required_capability) {
                                Ok(c) => c,
                                Err(e) => {
                                    log::info!(
                                        target: "wasmos.sql.capability_check",
                                        "dispatch {schema}.{procedure} denied: \
                                         malformed required_capability {:?}: {e:?}",
                                        def.required_capability
                                    );
                                    return Err(ProcedureError::Unauthorized);
                                }
                            };
                        let principal = parse_principal_wire(&context.principal);
                        if let Decision::Deny(reason) =
                            authority.check(&principal, &capability, &[])
                        {
                            log::info!(
                                target: "wasmos.sql.capability_check",
                                "dispatch {schema}.{procedure} denied: {reason}"
                            );
                            return Err(ProcedureError::Unauthorized);
                        }
                    }
                    return provider.invoke(procedure, arguments, context);
                }
            }
        }
        Err(ProcedureError::NotFound)
    }
}

/// Parse the same wire form [`crate::sql::SqlService`]'s
/// `parse_principal_wire` accepts. Duplicated here (rather than
/// re-exported from `sql.rs`) so this module stays independent of
/// the SqlService's private helpers; the dispatcher's own tests
/// exercise the same wire form via [`Principal::service`].
fn parse_principal_wire(raw: &str) -> Principal {
    if let Some((kind_str, id)) = raw.split_once(':') {
        if !id.is_empty() {
            let kind = match kind_str {
                "boot" => Some(PrincipalKind::Boot),
                "component" => Some(PrincipalKind::Component),
                "session" => Some(PrincipalKind::Session),
                "service" => Some(PrincipalKind::Service),
                "user" => Some(PrincipalKind::User),
                _ => None,
            };
            if let Some(kind) = kind {
                return Principal::new(kind, id);
            }
        }
    }
    Principal::service(raw)
}
