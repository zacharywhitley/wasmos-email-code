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

use crate::loader;
use crate::provider::ComponentManager;

use std::sync::Arc;
use wasmtime::component::Component;

mod helpers;

use helpers::{
    component_row_json, decode_instantiate_args, decode_load_args, decode_single_uuid,
    instance_row_json, lane_str, loader_err, maybe_bump_denied, parse_requested_caps, poisoned,
    registry_err, value_to_uuid,
};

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
// load — Slice B: resolve → compile → insert. Returns the fabricated
// component-id (UUIDv7); the compiled `wasmtime::component::Component`
// lives on the registry record for Slice C's `instantiate`.
// ---------------------------------------------------------------------

fn handle_load<S: Send + 'static>(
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
fn emit_load_failure<S: Send + 'static>(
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

// ---------------------------------------------------------------------
// unload — atomic; drops the component + cascades instances.
// ---------------------------------------------------------------------

fn handle_unload<S: Send + 'static>(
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
// start — workflow-class; still returns a synthetic terminal id
// through Slice B. Uses the fabricating `load_into_registry` stub
// rather than the real compile path so `start` calls with opaque
// source strings (the Slice-A shape) continue to work; Slice E
// rewires this to the workflow substrate.
// ---------------------------------------------------------------------

fn handle_start<S: Send + 'static>(
    cm: &ComponentManager<S>,
    args: &[Value],
    ctx: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    // Same shape as load(name, source, provenance) but with the
    // third arg tagged `config` instead of `provenance` in the ADR.
    let (name, source, config) = decode_load_args(args)?;

    // ADR-0014 §S3 + ADR-0010 §Slice E — mint a real cm:<uuid>
    // workflow-id + record a WorkflowRecord that walks through the
    // real load + instantiate pipeline, transitioning through
    // Pending → Running → Loaded → Instantiated → Completed on
    // success or Failed on any error. The substrate surfaces every
    // transition via `wasmos.workflow.status('cm:<uuid>')` and
    // per-step detail via `wasmos.workflow.describe`.
    //
    // Slice E history: S3 landed the workflow shape but the
    // underlying work stayed the Slice-A `load_into_registry`
    // fabrication stub. This landing replaces that with real work
    // — `loader::load` compiles via `wasmtime::component::Component
    // ::from_binary` with sha256/size + honours the lane-selection
    // provenance override, and `cm.lane_dispatcher.instantiate`
    // routes through the ADR-0022 LinkerBuilder to produce a live
    // sub-store on the native lane or a `WasmCmInstance` on the
    // WasmCm lane. On any failure, the workflow transitions to
    // Failed with an error payload but the CALL still returns the
    // workflow-id — the workflow-class contract: SQL returns the
    // id immediately; caller polls for outcome.
    //
    // Sync vs async posture: the load + instantiate work runs
    // synchronously inside this handler, matching the ADR-0014 §S3
    // sync-invoke shape. A future slice that lifts a tokio worker
    // (letting `handle_start` return immediately with a Running
    // workflow while the work continues off-thread) can plug in
    // without changing the substrate-visible surface.
    let workflow_uuid = Uuid::now_v7();
    let start_ns = wall_clock_ns_for_workflow();
    cm.workflow_state
        .insert(crate::workflow_provider::WorkflowRecord {
            id: workflow_uuid,
            origin: "wasmos.components.start".into(),
            principal: ctx.principal.clone(),
            status: wasmos_workflow::WorkflowStatus::Pending,
            started_at_ns: start_ns,
            updated_at_ns: start_ns,
            completed_at_ns: None,
            steps: vec![wasmos_workflow::StepRecord {
                seq: 0,
                timestamp_ns: start_ns,
                kind: "pending".into(),
                payload: Some(
                    serde_json::json!({
                        "name": name,
                    })
                    .to_string(),
                ),
                correlation_id: Some(ctx.correlation_id.clone()),
            }],
        });

    let running_ns = wall_clock_ns_for_workflow();
    cm.workflow_state.transition(
        workflow_uuid,
        wasmos_workflow::WorkflowStatus::Running,
        running_ns,
        false,
        wasmos_workflow::StepRecord {
            seq: 1,
            timestamp_ns: running_ns,
            kind: "running".into(),
            payload: None,
            correlation_id: Some(ctx.correlation_id.clone()),
        },
    );

    // Step 1 — real load (compile via wasmtime + lane tagging).
    // Runs INSIDE a mutable registry borrow; scoped so the borrow
    // ends before the instantiate step re-borrows.
    let load_outcome = {
        let mut state = match cm.state.lock() {
            Ok(s) => s,
            Err(e) => {
                fail_workflow_now(
                    cm,
                    workflow_uuid,
                    &ctx.correlation_id,
                    2,
                    "load-failed",
                    format!("component-manager state lock poisoned: {e}"),
                );
                return Ok(workflow_id_result(workflow_uuid));
            }
        };
        loader::load(
            &mut state.registry,
            cm.engine(),
            name.clone(),
            source.clone(),
            config.clone(),
            ctx.principal.clone(),
        )
    };
    let load_outcome = match load_outcome {
        Ok(o) => o,
        Err(e) => {
            fail_workflow_now(
                cm,
                workflow_uuid,
                &ctx.correlation_id,
                2,
                "load-failed",
                format!("{e}"),
            );
            return Ok(workflow_id_result(workflow_uuid));
        }
    };
    let component_id = load_outcome.component_id;
    let loaded_ns = wall_clock_ns_for_workflow();
    cm.workflow_state.append_step_at_running(
        workflow_uuid,
        loaded_ns,
        wasmos_workflow::StepRecord {
            seq: 2,
            timestamp_ns: loaded_ns,
            kind: "loaded".into(),
            payload: Some(
                serde_json::json!({
                    "component_id": component_id.to_string(),
                    "sha256": load_outcome.record.sha256,
                    "size": load_outcome.record.size,
                    "lane": lane_str(load_outcome.record.lane),
                })
                .to_string(),
            ),
            correlation_id: Some(ctx.correlation_id.clone()),
        },
    );

    // Step 2 — real instantiate through the lane dispatcher. Same
    // dispatch path as `handle_instantiate` uses — see that
    // function's ADR-0022 §Slice D invariant comment for the
    // LinkerBuilder pass-through rationale.
    let (compiled_arc, lane, source_envelope) = {
        let state = match cm.state.lock() {
            Ok(s) => s,
            Err(e) => {
                fail_workflow_now(
                    cm,
                    workflow_uuid,
                    &ctx.correlation_id,
                    3,
                    "instantiate-failed",
                    format!("component-manager state lock poisoned: {e}"),
                );
                return Ok(workflow_id_result(workflow_uuid));
            }
        };
        let Some(record) = state.registry.find_component(component_id) else {
            fail_workflow_now(
                cm,
                workflow_uuid,
                &ctx.correlation_id,
                3,
                "instantiate-failed",
                format!(
                    "component {component_id} disappeared between load and \
                     instantiate — registry consistency violation"
                ),
            );
            return Ok(workflow_id_result(workflow_uuid));
        };
        let compiled = match record.compiled.as_ref() {
            Some(c) => c.0.clone(),
            None => {
                fail_workflow_now(
                    cm,
                    workflow_uuid,
                    &ctx.correlation_id,
                    3,
                    "instantiate-failed",
                    format!(
                        "component {component_id} has no compiled artifact \
                         after loader::load — loader invariant violation"
                    ),
                );
                return Ok(workflow_id_result(workflow_uuid));
            }
        };
        (compiled, record.lane, record.source_envelope.clone())
    };

    let live = match cm.lane_dispatcher.instantiate(
        lane,
        cm.engine(),
        compiled_arc.as_ref(),
        &source_envelope,
        cm.linker_builder.as_ref(),
        // start() does not surface a caps field today; empty vec
        // preserves pre-F.4 behaviour on the start path. ADR-0026
        // §Rollout F.4 addresses only handle_instantiate.
        &[],
        &ctx.principal,
    ) {
        Ok(l) => l,
        Err(e) => {
            fail_workflow_now(
                cm,
                workflow_uuid,
                &ctx.correlation_id,
                3,
                "instantiate-failed",
                format!("{e}"),
            );
            return Ok(workflow_id_result(workflow_uuid));
        }
    };

    let instance_id = Uuid::now_v7();
    {
        let mut state = match cm.state.lock() {
            Ok(s) => s,
            Err(e) => {
                fail_workflow_now(
                    cm,
                    workflow_uuid,
                    &ctx.correlation_id,
                    3,
                    "instantiate-failed",
                    format!("component-manager state lock poisoned: {e}"),
                );
                return Ok(workflow_id_result(workflow_uuid));
            }
        };
        if let Err(e) = state.registry.register_instance(
            component_id,
            instance_id,
            ctx.principal.clone(),
            config.clone(),
            live,
            // start() does not carry a caps field today; empty grants
            // list matches the empty caps &[] passed to the dispatcher
            // above.
            Vec::new(),
        ) {
            fail_workflow_now(
                cm,
                workflow_uuid,
                &ctx.correlation_id,
                3,
                "instantiate-failed",
                format!("{e:?}"),
            );
            return Ok(workflow_id_result(workflow_uuid));
        }
    }
    let instantiated_ns = wall_clock_ns_for_workflow();
    cm.workflow_state.append_step_at_running(
        workflow_uuid,
        instantiated_ns,
        wasmos_workflow::StepRecord {
            seq: 3,
            timestamp_ns: instantiated_ns,
            kind: "instantiated".into(),
            payload: Some(
                serde_json::json!({
                    "instance_id": instance_id.to_string(),
                    "component_id": component_id.to_string(),
                })
                .to_string(),
            ),
            correlation_id: Some(ctx.correlation_id.clone()),
        },
    );

    // Terminal transition — the workflow is now Completed with a
    // real live instance in the registry that a downstream
    // `wasmos.components.instances(cid)` SELECT sees.
    let complete_ns = wall_clock_ns_for_workflow();
    let payload = serde_json::json!({
        "component_id": component_id.to_string(),
        "instance_id": instance_id.to_string(),
        "name": name,
    })
    .to_string();
    cm.workflow_state.transition(
        workflow_uuid,
        wasmos_workflow::WorkflowStatus::Completed,
        complete_ns,
        true,
        wasmos_workflow::StepRecord {
            seq: 4,
            timestamp_ns: complete_ns,
            kind: "completed".into(),
            payload: Some(payload),
            correlation_id: Some(ctx.correlation_id.clone()),
        },
    );

    Ok(workflow_id_result(workflow_uuid))
}

/// Format a `cm:<uuid>` workflow-id as the CALL result. Same shape
/// every `handle_start` return produces — factored so the failure
/// paths + success path stay in lock-step on the id format.
fn workflow_id_result(workflow_uuid: Uuid) -> ProcedureResult {
    ProcedureResult::WorkflowId(format!(
        "{}:{workflow_uuid}",
        crate::workflow_provider::CM_WORKFLOW_PREFIX
    ))
}

/// Transition a workflow to `Failed` with the given step recording
/// the error. Emits a "load-failed" or "instantiate-failed" (per
/// `kind`) step with the error message as JSON payload. Called from
/// every early-return path in [`handle_start`] so a failure at
/// step N still leaves a walkable step history for the operator.
fn fail_workflow_now<S: Send + 'static>(
    cm: &ComponentManager<S>,
    workflow_uuid: Uuid,
    correlation_id: &str,
    seq: u32,
    kind: &str,
    err: String,
) {
    let now_ns = wall_clock_ns_for_workflow();
    cm.workflow_state.transition(
        workflow_uuid,
        wasmos_workflow::WorkflowStatus::Failed,
        now_ns,
        true,
        wasmos_workflow::StepRecord {
            seq,
            timestamp_ns: now_ns,
            kind: kind.into(),
            payload: Some(
                serde_json::json!({ "error": err }).to_string(),
            ),
            correlation_id: Some(correlation_id.to_string()),
        },
    );
}

/// Wall-clock nanoseconds since Unix epoch — S3-specific helper so
/// the workflow-side timestamps stay consistent with the
/// component-side records the CM's other paths write. Pre-1970
/// clocks collapse to 0; overflow saturates to u64::MAX.
fn wall_clock_ns_for_workflow() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}


// (Slice-B `wall_clock_ns` helper was removed with Slice C —
// `Registry::register_instance` now stamps `started_at_ns` itself,
// so the procedures module no longer needs a local clock helper.)

#[cfg(test)]
mod tests;
