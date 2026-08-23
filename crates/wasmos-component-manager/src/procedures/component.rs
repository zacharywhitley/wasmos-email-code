//! Component-lifecycle handlers — `load` and `unload`.
//!
//! * [`handle_load`] — Slice B: resolve → compile → insert.
//!   Returns the fabricated component-id (UUIDv7); the compiled
//!   `wasmtime::component::Component` lives on the registry record
//!   for Slice C's `instantiate`.
//! * [`handle_unload`] — atomic; drops the component and cascades
//!   its instances.
//! * [`emit_load_failure`] — the shared exit point for every
//!   `handle_load` failure. Split out so the `Denied`-outcome
//!   wiring has a directly-testable entry point (see the sibling
//!   `tests` submodule's `emit_load_failure_*` cases).
//!
//! Behaviour is unchanged from the pre-split `procedures.rs`
//! — this module is a straight extraction. Symbols stay
//! `pub(super)`-visible so [`super::dispatch`] can route to the
//! handlers via the sibling `use component::{...};` in `mod.rs`.

use wasmos_audit::{AuditEvent, Outcome};
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureError, ProcedureResult,
};
use wasmos_sql_types::Value;

use crate::loader;
use crate::provider::ComponentManager;

use super::helpers::{
    decode_load_args, decode_single_uuid, lane_str, loader_err,
    maybe_bump_denied, poisoned, registry_err,
};

pub(super) fn handle_load<S: Send + 'static>(
    cm: &ComponentManager<S>,
    args: &[Value],
    ctx: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    // Argument decode failures pre-date the load attempt (no name is
    // available yet if arity is wrong); no audit emission here — the
    // event surface exists to record load *attempts against a named
    // component*, not malformed CALLs. Malformed CALLs are the SQL
    // parser's / caller's protocol error, not a component-lifecycle
    // event.
    let (name, source, provenance) = decode_load_args(args)?;
    let mut state = cm.state.lock().map_err(poisoned)?;

    // Idempotency: repeated operation_id returns the previously
    // assigned handle rather than creating a second component.
    // Checked BEFORE the compile call so a same-operation retry
    // short-circuits without a redundant `Component::from_binary`.
    // Successful cache hits also skip audit emission — the ORIGINAL
    // invocation already recorded the event; a retry that
    // short-circuits without side effects should not double-record.
    // (Task-side: "Do NOT emit for: Repeated retries of a failed
    // load".)
    if let Some(op) = ctx.operation_id.as_deref() {
        if let Some(cached) = state.idempotency.get(op) {
            return Ok(cached);
        }
    }

    // Slice-B real compile path. Failed compiles do NOT populate
    // the idempotency cache — a caller with a fresh operation-id
    // retrying after fixing bad bytes must not get the stale error
    // back. This matches the ADR-0010 §Notes idempotency shape:
    // "returns the previously assigned handle" implies success.
    match loader::load(
        &mut state.registry,
        cm.engine(),
        name.clone(),
        source,
        provenance,
        ctx.principal.clone(),
    ) {
        Ok(outcome) => {
            // Fail-closed per ADR-0016 §Load-bearing invariants: if
            // the sink cannot commit, its `record` panics/traps and
            // this invocation fails with it. We do not swallow.
            cm.audit().record(
                AuditEvent::new(
                    "wasmos.components.component.load",
                    "load-component",
                    Outcome::Success,
                )
                .with_subject(ctx.principal.clone())
                .with_resource(format!("component:{}", outcome.component_id))
                .with_field("component-name", name)
                .with_field("component-sha256", outcome.record.sha256.clone())
                .with_field("component-size", outcome.record.size.to_string())
                .with_field("lane", lane_str(outcome.record.lane)),
            );

            let result = ProcedureResult::Rows(vec![Value::String(
                outcome.component_id.to_string(),
            )]);
            if let Some(op) = ctx.operation_id.as_deref() {
                state.idempotency.put(op.into(), result.clone());
            }
            Ok(result)
        }
        Err(e) => {
            let mapped = loader_err(e);
            emit_load_failure(cm, ctx, &name, &mapped);
            Err(mapped)
        }
    }
}

/// Emit the failure-side `wasmos.components.component.load` audit
/// event AND bump the denial counter on the `Unauthorized` branch.
/// Split out from [`handle_load`] so the `Denied`-outcome wiring has
/// a directly-testable entry point — see
/// `emit_load_failure_denied_outcome_routes_to_denied_and_bumps`
/// in the module `tests` submodule, which synthesizes a
/// `ProcedureError::Unauthorized` and asserts the audit event fires
/// with `Outcome::Denied` and the aggregate denial counter bumps.
///
/// # TODO(audit-denial-emission)
///
/// This helper's `Denied` arm has TWO independent activation gates,
/// each on a distinct enforcement layer — the arm is unreachable in
/// production until BOTH land, but it's covered by the sibling unit
/// test today so the wiring is verified before either flip:
///
/// 1. **Central-check layer** (`SqlService::execute_call`). Flipping
///    `capability_authority.enforce = true` makes the central check
///    return `Decision::Deny` for principals without the required
///    grant — but that denial is caught at the SqlService boundary
///    and surfaces to the caller as
///    `wasmos.sql-service.call.denied` (live) or
///    `wasmos.sql-service.call.shadow-denied` (shadow), NEVER
///    reaching this handler. The integration test in
///    `tests/component_manager_shadow_denial.rs` exercises that
///    boundary today via shadow mode.
///
/// 2. **Handler-internal layer** (THIS emission site). A future
///    follow-up adds a cm-internal capability check (e.g. per-
///    component-id ACLs, resource-scoped caps) that runs INSIDE the
///    loader after the central check has already permitted the
///    CALL. Only that additional check can synthesize an
///    `Unauthorized` return from within `loader::load`. Until then,
///    every real `LoaderError` maps to `InvalidArgument`
///    (`loader_err` returns nothing else), so the `Outcome::Denied`
///    branch here is dead code in production.
///
/// The distinction is only meaningful once BOTH layers enforce:
/// the SqlService-layer event marks "did the central check deny",
/// this event marks "did the handler-internal check deny after
/// central check passed". Auditors filtering by `event_kind` see
/// the layer that refused the CALL, not just that it was refused.
pub(super) fn emit_load_failure<S: Send + 'static>(
    cm: &ComponentManager<S>,
    ctx: &InvocationContext,
    name: &str,
    err: &ProcedureError,
) {
    // ADR-0016 §Field conventions — Denied vs Failure split.
    // `Unauthorized` from the handler side is a policy denial
    // (`Denied`); everything else is a system failure (`Failure`).
    // Distinct from the SqlService-layer central-check denied
    // event, which fires at the boundary before this handler runs.
    let outcome_kind = if matches!(err, ProcedureError::Unauthorized) {
        Outcome::Denied
    } else {
        Outcome::Failure
    };
    cm.audit().record(
        AuditEvent::new(
            "wasmos.components.component.load",
            "load-component",
            outcome_kind,
        )
        .with_subject(ctx.principal.clone())
        // No component-id assigned on failure — resource shape
        // references the attempted name so auditors can still pivot
        // on the target.
        .with_resource(format!("component:name={name}"))
        .with_field("component-name", name.to_string())
        .with_field("error", format!("{err:?}")),
    );
    // ADR-0016 companion — bump the aggregate denial counter on the
    // same `Unauthorized` branch that routes audit outcome to
    // `Denied`. No-op on other error kinds.
    maybe_bump_denied(cm, "load", err);
}

pub(super) fn handle_unload<S: Send + 'static>(
    cm: &ComponentManager<S>,
    args: &[Value],
    ctx: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    // Same rationale as `handle_load`: arg-decode failures pre-date
    // the target lookup and are protocol errors, not lifecycle
    // events. No audit emission.
    let id = decode_single_uuid(args, "component_id")?;
    let mut state = cm.state.lock().map_err(poisoned)?;
    match state.registry.remove_component(id) {
        Ok(()) => {
            // Fail-closed per ADR-0016 — a panic from a real backend
            // propagates and fails the invocation with it. No
            // `catch_unwind`, no log-and-swallow.
            cm.audit().record(
                AuditEvent::new(
                    "wasmos.components.component.remove",
                    "remove-component",
                    Outcome::Success,
                )
                .with_subject(ctx.principal.clone())
                .with_resource(format!("component:{id}"))
                .with_field("component-id", id.to_string()),
            );
            Ok(ProcedureResult::Void)
        }
        Err(e) => {
            let mapped = registry_err(e);
            // TODO(audit-denial-emission): dual-layer distinction —
            // see the two-layer commentary on `emit_load_failure`
            // for the full rationale. Same wiring shape here: the
            // `Denied` arm is unreachable in production today
            // because `registry_err` never returns `Unauthorized`
            // and no handler-internal enforcement lands ahead of
            // the registry call. Shadow-mode coverage for CALLs
            // that TARGET this procedure lives in
            // `tests/component_manager_shadow_denial.rs` (SqlService
            // layer); the direct-wiring unit test for the
            // sibling `emit_load_failure` helper covers the mapping
            // itself.
            let outcome_kind = if matches!(mapped, ProcedureError::Unauthorized) {
                Outcome::Denied
            } else {
                Outcome::Failure
            };
            cm.audit().record(
                AuditEvent::new(
                    "wasmos.components.component.remove",
                    "remove-component",
                    outcome_kind,
                )
                .with_subject(ctx.principal.clone())
                .with_resource(format!("component:{id}"))
                .with_field("component-id", id.to_string())
                .with_field("error", format!("{mapped:?}")),
            );
            // ADR-0016 companion — same rationale as the `load` bump
            // above. Unreachable today; active on the enforcement flip.
            maybe_bump_denied(cm, "unload", &mapped);
            Err(mapped)
        }
    }
}
