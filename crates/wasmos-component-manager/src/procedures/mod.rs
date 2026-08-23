//! Per-procedure argument decode + dispatch.
//!
//! One entry point ([`dispatch`]) fans out to seven per-CALL
//! handlers. Each handler:
//!
//! 1. Decodes positional arguments from `&[Value]` into typed
//!    parameters. Rejects with [`ProcedureError::InvalidArgument`]
//!    on shape mismatch — arity and per-slot [`Value`] variant are
//!    both checked.
//! 2. For `idempotent`-class procedures with an
//!    [`InvocationContext::operation_id`], consults the
//!    [`IdempotencyCache`] first and returns the stored
//!    [`ProcedureResult`] on hit (per ADR-0010 §Notes — repeated
//!    `operation-id` returns the previously assigned handle rather
//!    than creating a new one).
//! 3. Runs against the registry / loader.
//! 4. Records the fresh result in the idempotency cache before
//!    returning, so a same-context retry short-circuits at (2).
//!
//! The [`IdempotencyCache`] is a fixed 16-slot ring — enough for
//! sequential control-plane retries without unbounded growth.
//! Older entries fall off silently; a caller whose retry window
//! exceeds 16 intervening calls re-executes the operation. Slice-B
//! bound is intentional; a persistent cache lives with the workflow
//! substrate (ADR-0010 Slice-E).

use std::collections::VecDeque;

use uuid::Uuid;
use wasmos_audit::{AuditEvent, Outcome};
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureError, ProcedureResult,
};
use wasmos_sql_types::Value;

use crate::provider::ComponentManager;

use std::sync::Arc;
use wasmtime::component::Component;

mod component;
mod helpers;
mod start;

use component::{handle_load, handle_unload};
use helpers::{
    component_row_json, decode_instantiate_args, decode_single_uuid, instance_row_json, loader_err,
    maybe_bump_denied, parse_requested_caps, poisoned, registry_err, value_to_uuid,
};
use start::handle_start;

// Re-exports for tests: `procedures/tests.rs` uses `use super::*;`
// and reaches `emit_load_failure` unqualified. Keeping the alias in
// mod.rs preserves that call site without a test-file change.
#[cfg(test)]
pub(super) use component::emit_load_failure;

/// Fixed capacity of the [`IdempotencyCache`] ring buffer — small
/// on purpose so Slice B stays bounded without a durability story.
pub const IDEMPOTENCY_SLOTS: usize = 16;

/// Fixed-size LRU-ish memoisation of `(operation_id -> result)` for
/// `idempotent`-class procedures. Insertion evicts the oldest
/// entry once the ring is full; lookup is O(N) with N ≤
/// [`IDEMPOTENCY_SLOTS`], so cost is negligible.
#[derive(Debug, Default)]
pub struct IdempotencyCache {
    slots: VecDeque<(String, ProcedureResult)>,
}

impl IdempotencyCache {
    /// Return a clone of the cached result if `operation_id` is
    /// present.
    #[must_use]
    pub fn get(&self, operation_id: &str) -> Option<ProcedureResult> {
        self.slots
            .iter()
            .find(|(k, _)| k == operation_id)
            .map(|(_, v)| v.clone())
    }

    /// Insert `(operation_id, result)`. Evicts the oldest entry if
    /// the ring is full. Does nothing if `operation_id` already
    /// exists (first-write-wins matches "return the previously
    /// assigned handle").
    pub fn put(&mut self, operation_id: String, result: ProcedureResult) {
        if self.slots.iter().any(|(k, _)| k == &operation_id) {
            return;
        }
        if self.slots.len() >= IDEMPOTENCY_SLOTS {
            self.slots.pop_front();
        }
        self.slots.push_back((operation_id, result));
    }

    /// Number of cached entries. Test-facing.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// True when the cache holds no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// Route a CALL to its per-procedure handler. Called from
/// [`ComponentManager::invoke`].
///
/// # Errors
///
/// See individual handlers; propagated verbatim.
pub fn dispatch<S: Send + 'static>(
    cm: &ComponentManager<S>,
    procedure: &str,
    arguments: &[Value],
    context: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    match procedure {
        "list" => handle_list(cm),
        "load" => handle_load(cm, arguments, context),
        "unload" => handle_unload(cm, arguments, context),
        "instantiate" => handle_instantiate(cm, arguments, context),
        "instances" => handle_instances(cm, arguments),
        "stop" => handle_stop(cm, arguments, context),
        "start" => handle_start(cm, arguments, context),
        _ => {
            // Return the payload-free NotFound the trait defines.
            // The dispatcher above (SqlService::execute_call) already
            // wraps this in a `SqlError::NotFound` carrying the FQN
            // `wasmos.components.<procedure>`, so the audit record
            // preserves the specific name without a redundant log
            // dep here.
            Err(ProcedureError::NotFound)
        }
    }
}

// ---------------------------------------------------------------------
// list — table of ComponentRecord rows, one JSON per row.
// ---------------------------------------------------------------------

fn handle_list<S: Send + 'static>(cm: &ComponentManager<S>) -> Result<ProcedureResult, ProcedureError> {
    let state = cm.state.lock().map_err(poisoned)?;
    let rows: Vec<Value> = state
        .registry
        .components()
        .map(|c| Value::Json(component_row_json(c)))
        .collect();
    Ok(ProcedureResult::Rows(rows))
}

// ---------------------------------------------------------------------
// instantiate — Slice C: build a fresh sub-store, run
// `Linker::instantiate` (empty linker on purpose — see
// `loader::instantiate_component` for the rationale), park the
// live pair on an InstanceRecord, return the fabricated
// instance-id. Same idempotency shape as `load`.
//
// Emits ADR-0016 `wasmos.components.instance.create` (Success) on
// the happy path and (Failure) on the caller-fixable failure paths
// (unknown component, missing compiled artifact, wasmtime
// instantiation failure, registry error). Emission mirrors the
// `handle_load` shape — one event per invocation, subject = caller
// principal, resource = `instance:<id>` on success and
// `component:<id>` on the pre-instance failures. Same fail-closed
// contract per ADR-0016 §Load-bearing invariants — a sink whose
// backend cannot commit MUST panic and this crate does NOT catch
// that panic.
//
// The idempotency-cache hit path deliberately does NOT emit — the
// original invocation already recorded the event; a same-op retry
// with no side effects should not double-record (matches the
// `handle_load` policy).
// ---------------------------------------------------------------------

fn handle_instantiate<S: Send + 'static>(
    cm: &ComponentManager<S>,
    args: &[Value],
    ctx: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    let (component_id, config) = decode_instantiate_args(args)?;
    let mut state = cm.state.lock().map_err(poisoned)?;

    if let Some(op) = ctx.operation_id.as_deref() {
        if let Some(cached) = state.idempotency.get(op) {
            // Idempotent short-circuit — do NOT double-emit. See
            // module-level rationale + the mirror in `handle_load`.
            return Ok(cached);
        }
    }

    // Extract the Arc<Component> in a tight scope so the immutable
    // borrow on `state.registry` ends before we need &mut below.
    // NotFound if the component_id is unknown (per ADR-0010 shape);
    // InvalidArgument if the record exists but has no compiled
    // artifact (Slice-A stub path — only `start` still routes
    // through that today).
    let (compiled, record_lane, source_envelope): (
        Arc<Component>,
        crate::registry::LaneHint,
        String,
    ) = {
        let record = match state.registry.find_component(component_id) {
            Some(r) => r,
            None => {
                emit_instantiate_failure(
                    cm,
                    ctx,
                    component_id,
                    &ProcedureError::NotFound,
                );
                return Err(ProcedureError::NotFound);
            }
        };
        let lane = record.lane;
        let envelope = record.source_envelope.clone();
        match record.compiled.as_ref() {
            Some(c) => (c.0.clone(), lane, envelope),
            None => {
                let err = ProcedureError::InvalidArgument(format!(
                    "component {component_id} has no compiled artifact \
                     (Slice-A stub load); Slice-C instantiate requires \
                     a real compile via wasmos.components.load"
                ));
                emit_instantiate_failure(cm, ctx, component_id, &err);
                return Err(err);
            }
        }
    };

    // ADR-0010 §Slice D.2 — dispatch through the embedder-supplied
    // `LaneDispatcher`. The dispatcher's Native + Unresolved arms fall
    // back to `loader::instantiate_component` (unchanged Slice-C
    // behaviour); the WasmCm arm is where the wasm-cm runtime-guest
    // path enters when a real dispatcher is wired (D.3 stub, D.4
    // real). Either way, the ADR-0022 Slice D invariant holds — the
    // returned `Store<S>` is constructed via
    // `cm.linker_builder.build_store_state()` and the linker was
    // populated via `cm.linker_builder.add_to_linker()`. The scaffold
    // test `wasm_cm_lane_tag_still_routes_through_linker_builder`
    // locks the invariant across dispatcher implementations.
    // ADR-0026 §Rollout F.4 — parse the `caps` field out of the
    // policy-json config. Absent + malformed both fall back to an
    // empty vec (behaviour parity with pre-F.4); an explicit
    // ill-shaped `caps` array is an InvalidArgument so operator
    // mistakes surface before the dispatcher is called.
    let caps = match parse_requested_caps(&config) {
        Ok(v) => v,
        Err(e) => {
            emit_instantiate_failure(cm, ctx, component_id, &e);
            return Err(e);
        }
    };
    let live = match cm.lane_dispatcher.instantiate(
        record_lane,
        cm.engine(),
        compiled.as_ref(),
        &source_envelope,
        cm.linker_builder.as_ref(),
        &caps,
        &ctx.principal,
    ) {
        Ok(l) => l,
        Err(e) => {
            let mapped = loader_err(e);
            emit_instantiate_failure(cm, ctx, component_id, &mapped);
            return Err(mapped);
        }
    };

    let instance_id = Uuid::now_v7();
    // ADR-0026 §Rollout F.6b — stash the resolved cap-strings on
    // the InstanceRecord so `handle_instances` can surface them.
    // The dispatcher gate has already run on Permit for every
    // entry; when instantiate is proceeding here, caller-request-
    // list == resolved-list, so echoing the request names is
    // sufficient. (Router-side scope narrowing would need this
    // to change; deferred with F.4-scope-narrowing.)
    let grants: Vec<String> = caps.iter().map(|c| c.name.clone()).collect();
    if let Err(e) = state.registry.register_instance(
        component_id,
        instance_id,
        ctx.principal.clone(),
        config,
        live,
        grants,
    ) {
        let mapped = registry_err(e);
        emit_instantiate_failure(cm, ctx, component_id, &mapped);
        return Err(mapped);
    }
    // Fail-closed per ADR-0016 — a panic from a real backend
    // propagates and fails the invocation with it. No
    // `catch_unwind`, no log-and-swallow.
    cm.audit().record(
        AuditEvent::new(
            "wasmos.components.instance.create",
            "instantiate-component",
            Outcome::Success,
        )
        .with_subject(ctx.principal.clone())
        .with_resource(format!("instance:{instance_id}"))
        .with_field("component-id", component_id.to_string()),
    );
    let result = ProcedureResult::Rows(vec![Value::String(instance_id.to_string())]);
    if let Some(op) = ctx.operation_id.as_deref() {
        state.idempotency.put(op.into(), result.clone());
    }
    Ok(result)
}

/// Emit the failure-side `wasmos.components.instance.create` event.
/// Split out so all four early-return arms in `handle_instantiate`
/// share one emission shape without a copy-paste on every call site.
/// Resource stays at `component:<id>` because no instance-id is
/// assigned on the failure path — matches the `handle_load` shape
/// where a failed load references the attempted name rather than a
/// non-existent id.
fn emit_instantiate_failure<S: Send + 'static>(
    cm: &ComponentManager<S>,
    ctx: &InvocationContext,
    component_id: Uuid,
    err: &ProcedureError,
) {
    // TODO(audit-denial-emission): dual-layer distinction — see
    // `emit_load_failure` for the full two-layer commentary. This
    // helper's `Denied` arm activates on the same follow-up
    // (handler-internal enforcement); shadow-mode observability
    // for CALLs that TARGET this procedure is exercised today in
    // `tests/component_manager_shadow_denial.rs`.
    let outcome_kind = if matches!(err, ProcedureError::Unauthorized) {
        Outcome::Denied
    } else {
        Outcome::Failure
    };
    cm.audit().record(
        AuditEvent::new(
            "wasmos.components.instance.create",
            "instantiate-component",
            outcome_kind,
        )
        .with_subject(ctx.principal.clone())
        .with_resource(format!("component:{component_id}"))
        .with_field("component-id", component_id.to_string())
        .with_field("error", format!("{err:?}")),
    );
    // ADR-0016 companion — bump on the same Unauthorized branch
    // that promotes audit to Outcome::Denied. No-op on other error
    // kinds so `instance:create` counter tracks policy denials only.
    maybe_bump_denied(cm, "instantiate", err);
}

// ---------------------------------------------------------------------
// instances — filtered table read.
// ---------------------------------------------------------------------

fn handle_instances<S: Send + 'static>(
    cm: &ComponentManager<S>,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    // Zero args → no filter; one arg → filter by component_id
    // (matches the `component_id?` optional parameter shape).
    let filter = match args {
        [] => None,
        [Value::Null] => None,
        [only] => Some(value_to_uuid(only, "component_id")?),
        _ => {
            return Err(ProcedureError::InvalidArgument(format!(
                "instances(): expected 0 or 1 argument, got {}",
                args.len()
            )));
        }
    };
    let state = cm.state.lock().map_err(poisoned)?;
    let rows: Vec<Value> = state
        .registry
        .instances(filter)
        .map(|i| {
            // Task-20 — touch every instance the operator's `instances(...)`
            // read exposes. Thin idle signal ("operator is watching this
            // instance → not idle") but nonzero; the real hot-path touch
            // sites arrive with the invoke procedure in ADR-0010 Slice-D.
            // Cheap: an atomic store under `Ordering::Relaxed` per row.
            i.touch();
            Value::Json(instance_row_json(i))
        })
        .collect();
    Ok(ProcedureResult::Rows(rows))
}

// ---------------------------------------------------------------------
// stop — atomic instance removal.
//
// Emits ADR-0016 `wasmos.components.instance.stop` — Success on the
// happy path, Failure (or Denied when the central check flips) on
// the registry-error path. Argument-decode failures pre-date the
// target lookup and are protocol errors, not lifecycle events — no
// audit emission for those (matches the `handle_load` / `handle_unload`
// policy).
// ---------------------------------------------------------------------

fn handle_stop<S: Send + 'static>(
    cm: &ComponentManager<S>,
    args: &[Value],
    ctx: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    let id = decode_single_uuid(args, "instance_id")?;
    let mut state = cm.state.lock().map_err(poisoned)?;
    match state.registry.remove_instance(id) {
        Ok(()) => {
            // Fail-closed per ADR-0016 — a panic from a real backend
            // propagates and fails the invocation with it. No
            // `catch_unwind`, no log-and-swallow.
            cm.audit().record(
                AuditEvent::new(
                    "wasmos.components.instance.stop",
                    "stop-instance",
                    Outcome::Success,
                )
                .with_subject(ctx.principal.clone())
                .with_resource(format!("instance:{id}")),
            );
            Ok(ProcedureResult::Void)
        }
        Err(e) => {
            let mapped = registry_err(e);
            // TODO(audit-denial-emission): dual-layer distinction —
            // see `emit_load_failure` for the two-layer rationale.
            // Handler-internal `Denied` arm is unreachable today
            // (registry_err never returns Unauthorized); shadow
            // observability for CALLs that TARGET this procedure
            // lives in `tests/component_manager_shadow_denial.rs`.
            let outcome_kind = if matches!(mapped, ProcedureError::Unauthorized) {
                Outcome::Denied
            } else {
                Outcome::Failure
            };
            cm.audit().record(
                AuditEvent::new(
                    "wasmos.components.instance.stop",
                    "stop-instance",
                    outcome_kind,
                )
                .with_subject(ctx.principal.clone())
                .with_resource(format!("instance:{id}"))
                .with_field("error", format!("{mapped:?}")),
            );
            // ADR-0016 companion — same rationale as the load/unload
            // bumps. Unreachable today; active on the enforcement flip.
            maybe_bump_denied(cm, "stop", &mapped);
            Err(mapped)
        }
    }
}

// ---------------------------------------------------------------------
// start — workflow-class handler now lives in `start.rs`; see
// [`start::handle_start`] for the pipeline.
// ---------------------------------------------------------------------

// (Slice-B `wall_clock_ns` helper was removed with Slice C —
// `Registry::register_instance` now stamps `started_at_ns` itself,
// so the procedures module no longer needs a local clock helper.)

#[cfg(test)]
mod tests;
