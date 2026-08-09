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

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use wasmos_audit::{AuditEvent, Outcome};
use wasmos_metrics::DenialKey;
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureError, ProcedureResult,
};
use wasmos_sql_types::Value;

use crate::loader::{self, load_into_registry, LoaderError};
use crate::provider::ComponentManager;
use crate::registry::{ComponentRecord, InstanceRecord, RegistryError};

use std::sync::Arc;
use wasmtime::component::Component;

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
    // real). Either way, the ADR-0021 Slice D invariant holds — the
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
    // routes through the ADR-0021 LinkerBuilder to produce a live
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
    // function's ADR-0021 §Slice D invariant comment for the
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

// ---------------------------------------------------------------------
// Argument decode helpers.
// ---------------------------------------------------------------------

fn decode_load_args(
    args: &[Value],
) -> Result<(String, String, String), ProcedureError> {
    if args.len() != 3 {
        return Err(ProcedureError::InvalidArgument(format!(
            "expected 3 arguments (name, source, provenance|config), got {}",
            args.len()
        )));
    }
    let name = string_arg(&args[0], "name")?;
    let source = string_arg(&args[1], "source")?;
    let third = string_arg(&args[2], "provenance/config")?;
    Ok((name, source, third))
}

/// ADR-0026 §Rollout F.4 — parse the caller-supplied cap list out
/// of the policy-json config that comes with the
/// `wasmos.components.instantiate` args.
///
/// Accepts:
/// - empty string / whitespace-only → `Vec::new()` (backward-compat
///   with pre-F.4 callers that pass `""` or `"{}"`)
/// - `"{}"` or a JSON object without a `caps` field → `Vec::new()`
/// - `{"caps": [{"name": "...", "scope": "..."}, ...]}` → parsed
///   vec; `scope` is optional; unknown sibling fields are ignored
///
/// Errors:
/// - config is non-JSON or the `caps` field is not an array
/// - an entry lacks a `name` field or has a non-string `name`
/// - an entry's `scope` is present but not a string
///
/// All errors surface as [`ProcedureError::InvalidArgument`] so
/// operator mistakes fail the CALL before the dispatcher runs.
fn parse_requested_caps(config: &str) -> Result<Vec<crate::RequestedCap>, ProcedureError> {
    let trimmed = config.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
        ProcedureError::InvalidArgument(format!(
            "instantiate config: not valid JSON: {e}"
        ))
    })?;
    let obj = match parsed {
        serde_json::Value::Object(m) => m,
        _ => {
            return Err(ProcedureError::InvalidArgument(
                "instantiate config: expected a JSON object".into(),
            ));
        }
    };
    let Some(caps_val) = obj.get("caps") else {
        return Ok(Vec::new());
    };
    let arr = match caps_val {
        serde_json::Value::Array(a) => a,
        _ => {
            return Err(ProcedureError::InvalidArgument(
                "instantiate config.caps: expected an array".into(),
            ));
        }
    };
    let mut out = Vec::with_capacity(arr.len());
    for (i, entry) in arr.iter().enumerate() {
        let e = match entry {
            serde_json::Value::Object(m) => m,
            _ => {
                return Err(ProcedureError::InvalidArgument(format!(
                    "instantiate config.caps[{i}]: expected an object with \
                     name+optional scope"
                )));
            }
        };
        let name = match e.get("name") {
            Some(serde_json::Value::String(s)) => s.clone(),
            _ => {
                return Err(ProcedureError::InvalidArgument(format!(
                    "instantiate config.caps[{i}]: missing string field 'name'"
                )));
            }
        };
        let scope = match e.get("scope") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            _ => {
                return Err(ProcedureError::InvalidArgument(format!(
                    "instantiate config.caps[{i}]: 'scope' must be a string \
                     or null if present"
                )));
            }
        };
        out.push(crate::RequestedCap::new(name, scope));
    }
    Ok(out)
}

fn decode_instantiate_args(
    args: &[Value],
) -> Result<(Uuid, String), ProcedureError> {
    if args.len() != 2 {
        return Err(ProcedureError::InvalidArgument(format!(
            "expected 2 arguments (component_id, config), got {}",
            args.len()
        )));
    }
    let cid = value_to_uuid(&args[0], "component_id")?;
    let config = string_arg(&args[1], "config")?;
    Ok((cid, config))
}

fn decode_single_uuid(
    args: &[Value],
    name: &'static str,
) -> Result<Uuid, ProcedureError> {
    if args.len() != 1 {
        return Err(ProcedureError::InvalidArgument(format!(
            "expected 1 argument ({name}), got {}",
            args.len()
        )));
    }
    value_to_uuid(&args[0], name)
}

fn string_arg(v: &Value, name: &str) -> Result<String, ProcedureError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Json(s) => Ok(s.clone()),
        other => Err(ProcedureError::InvalidArgument(format!(
            "{name}: expected string, got {other:?}"
        ))),
    }
}

fn value_to_uuid(v: &Value, name: &str) -> Result<Uuid, ProcedureError> {
    let s = match v {
        Value::String(s) => s.as_str(),
        other => {
            return Err(ProcedureError::InvalidArgument(format!(
                "{name}: expected uuid string, got {other:?}"
            )));
        }
    };
    Uuid::parse_str(s)
        .map_err(|e| ProcedureError::InvalidArgument(format!("{name}: bad uuid: {e}")))
}

// ---------------------------------------------------------------------
// Row serialization.
// ---------------------------------------------------------------------

/// Row shape published by `list()`. Matches the ADR-0010 table
/// definition (`id, name, sha256, size, loaded_at, principal`) plus
/// the crate-internal `lane` field so tests can observe lane
/// selection.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ComponentRow<'a> {
    id: String,
    name: &'a str,
    sha256: &'a str,
    size: u64,
    loaded_at: u64,
    principal: &'a str,
    lane: &'static str,
}

fn component_row_json(c: &ComponentRecord) -> String {
    let row = ComponentRow {
        id: c.id.to_string(),
        name: &c.name,
        sha256: &c.sha256,
        size: c.size,
        loaded_at: c.loaded_at_ns,
        principal: &c.principal,
        lane: match c.lane {
            crate::registry::LaneHint::Unresolved => "unresolved",
            crate::registry::LaneHint::Native => "native",
            crate::registry::LaneHint::WasmCm => "wasmcm",
        },
    };
    // serde_json::to_string over a struct backed by borrowed
    // references only fails on non-string map keys / non-finite
    // floats — this struct has neither, so the result is
    // always Ok. Fall back to a minimal JSON literal on the
    // pathological arm rather than unwrap so a bug never panics
    // a `list()` call.
    serde_json::to_string(&row).unwrap_or_else(|_| "{}".into())
}

/// Row shape published by `instances()`. Serialize-only — the
/// borrowed `grants: &'a [String]` field doesn't round-trip
/// through Deserialize, and nothing in the CM consumes rows via
/// serde today.
#[derive(Debug, Clone, Serialize)]
struct InstanceRow<'a> {
    instance_id: String,
    component_id: String,
    started_at: u64,
    principal: &'a str,
    /// ADR-0026 §Rollout F.6b — the router-resolved cap-strings
    /// granted at instantiate time. Empty array for
    /// pre-F.4 / no-caps instances (always emitted so downstream
    /// consumers see a stable field name). Operator-visible so
    /// dashboards can answer "what caps did instance X get?" from
    /// the `instances(...)` row alone.
    grants: &'a [String],
}

fn instance_row_json<S: Send + 'static>(i: &InstanceRecord<S>) -> String {
    let row = InstanceRow {
        instance_id: i.id.to_string(),
        component_id: i.component_id.to_string(),
        started_at: i.started_at_ns,
        principal: &i.principal,
        grants: &i.grants,
    };
    serde_json::to_string(&row).unwrap_or_else(|_| "{}".into())
}

// ---------------------------------------------------------------------
// Audit helpers.
// ---------------------------------------------------------------------

/// Stringify a [`crate::registry::LaneHint`] into the same shape
/// `list()` emits — audit consumers filtering on lane can join
/// against the projection surface without a value-map dance.
fn lane_str(lane: crate::registry::LaneHint) -> &'static str {
    match lane {
        crate::registry::LaneHint::Unresolved => "unresolved",
        crate::registry::LaneHint::Native => "native",
        crate::registry::LaneHint::WasmCm => "wasmcm",
    }
}

/// Kind string for the aggregate denial counter bumps emitted from
/// each handler's [`ProcedureError::Unauthorized`] arm. One kind per
/// procedure so operator dashboards can slice by (kind, tenant,
/// capability). Deliberately parallels the audit event kind
/// (`wasmos.components.component.{load,remove}`,
/// `wasmos.components.instance.{create,stop}`), suffixed with
/// `.denied` so the two do not collide on filters keyed by kind.
///
/// Unreachable today per ADR-0010 §Central capability enforcement —
/// the central check flips separately (task-brief §2c). When it
/// does, this counter activates automatically alongside the sibling
/// audit-emission `Outcome::Denied` branch.
fn denial_kind_for_procedure(procedure: &str) -> &'static str {
    match procedure {
        "load" => "wasmos.components.load.denied",
        "unload" => "wasmos.components.unload.denied",
        "instantiate" => "wasmos.components.instantiate.denied",
        "stop" => "wasmos.components.stop.denied",
        // `start` is workflow-class and its stub does not surface
        // Unauthorized today; a bump kind is defined so a future
        // real capability check has an existing name to reach for.
        "start" => "wasmos.components.start.denied",
        // list / instances are read-side; if a future flip guards
        // them with `wasmos:component-manager/read` denials, the
        // fallback kind still routes through here without a code
        // change.
        _ => "wasmos.components.denied",
    }
}

/// Required capability string per handler, matching the
/// `required_capability` declared on each [`ProcedureDefinition`] in
/// [`crate::provider::build_definitions`]. Kept local so the bump
/// site does not have to import the definitions vec — the strings
/// are grammar-conformant ADR-0012 literals stable across slices.
fn required_capability_for_procedure(procedure: &str) -> &'static str {
    match procedure {
        "load" => "wasmos:component-manager/load",
        "unload" => "wasmos:component-manager/unload",
        "instantiate" => "wasmos:component-manager/instantiate",
        "stop" => "wasmos:component-manager/stop",
        "start" => "wasmos:component-manager/start",
        "list" | "instances" => "wasmos:component-manager/read",
        _ => "wasmos:component-manager/read",
    }
}

/// If `err` is [`ProcedureError::Unauthorized`], bump the manager's
/// aggregate denial counter with the identity operator dashboards
/// pivot on. No-op otherwise — the counter tracks policy denials,
/// not system failures (mirrors the audit-emission side's
/// `Outcome::Denied` vs `Outcome::Failure` split).
///
/// `subject_kind` is `None` today: the SqlService lifts the wire
/// principal into `InvocationContext.principal` as an opaque string
/// without a structured kind, so the manager cannot cheaply derive
/// one. When the runtime threads a typed principal through the
/// context (deferred to a separate ADR follow-up), this call site
/// picks the kind up without a signature change.
fn maybe_bump_denied<S: Send + 'static>(
    cm: &ComponentManager<S>,
    procedure: &str,
    err: &ProcedureError,
) {
    if !matches!(err, ProcedureError::Unauthorized) {
        return;
    }
    cm.metrics().bump(DenialKey {
        kind: denial_kind_for_procedure(procedure).to_string(),
        tenant: cm.tenant().to_string(),
        capability: required_capability_for_procedure(procedure).to_string(),
        subject_kind: None,
    });
}

// ---------------------------------------------------------------------
// Error mapping.
// ---------------------------------------------------------------------

fn registry_err(e: RegistryError) -> ProcedureError {
    match e {
        RegistryError::NotFound { .. } => ProcedureError::NotFound,
        RegistryError::ComponentNotLoaded(_) => {
            ProcedureError::InvalidArgument(format!("{e}"))
        }
    }
}

/// Slice-B mapping: every loader failure is caller-fixable
/// (bad source string, unreadable file, unparseable bytes), so
/// they all surface as `InvalidArgument` rather than `Internal`.
/// Slice C+ may split I/O errors out as a distinct provider-
/// retryable class if a retry semantic emerges.
fn loader_err(e: LoaderError) -> ProcedureError {
    ProcedureError::InvalidArgument(format!("{e}"))
}

/// Mutex poison → Internal. A poisoned mutex means an earlier
/// `invoke` panicked mid-mutation; safest is to refuse further
/// operations rather than potentially observe partial state.
fn poisoned<T>(_e: std::sync::PoisonError<T>) -> ProcedureError {
    ProcedureError::Internal(
        "component-manager: registry mutex poisoned (a prior invoke panicked)".into(),
    )
}

// (Slice-B `wall_clock_ns` helper was removed with Slice C —
// `Registry::register_instance` now stamps `started_at_ns` itself,
// so the procedures module no longer needs a local clock helper.)

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use wasmos_sql_types::procedures::ProcedureProvider;

    #[test]
    fn parse_requested_caps_empty_and_absent_are_empty_vec() {
        assert!(parse_requested_caps("").unwrap().is_empty());
        assert!(parse_requested_caps("   ").unwrap().is_empty());
        assert!(parse_requested_caps("{}").unwrap().is_empty());
        assert!(parse_requested_caps(r#"{"other":"field"}"#).unwrap().is_empty());
    }

    #[test]
    fn parse_requested_caps_reads_name_only_and_with_scope() {
        let caps = parse_requested_caps(
            r#"{"caps":[
                {"name":"wasmos:host/timers/now"},
                {"name":"wasmos:host/network/send","scope":"target=example.com"}
            ]}"#,
        )
        .expect("valid caps parse");
        assert_eq!(caps.len(), 2);
        assert_eq!(caps[0].name, "wasmos:host/timers/now");
        assert_eq!(caps[0].scope, None);
        assert_eq!(caps[1].name, "wasmos:host/network/send");
        assert_eq!(caps[1].scope.as_deref(), Some("target=example.com"));
    }

    #[test]
    fn parse_requested_caps_rejects_ill_shaped_inputs() {
        // Not JSON.
        assert!(parse_requested_caps("not json").is_err());
        // Not an object.
        assert!(parse_requested_caps("[1,2,3]").is_err());
        // caps is not an array.
        assert!(parse_requested_caps(r#"{"caps":"nope"}"#).is_err());
        // Entry is not an object.
        assert!(parse_requested_caps(r#"{"caps":["nope"]}"#).is_err());
        // Missing name.
        assert!(parse_requested_caps(r#"{"caps":[{}]}"#).is_err());
        // Non-string name.
        assert!(parse_requested_caps(r#"{"caps":[{"name":42}]}"#).is_err());
        // Non-string / non-null scope.
        assert!(parse_requested_caps(
            r#"{"caps":[{"name":"x","scope":42}]}"#
        )
        .is_err());
    }

    #[test]
    fn parse_requested_caps_null_scope_is_none() {
        let caps = parse_requested_caps(
            r#"{"caps":[{"name":"wasmos:host/timers/now","scope":null}]}"#,
        )
        .unwrap();
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].scope, None);
    }

    /// Minimum viable component bytes for tests exercising the
    /// Slice-B compile path. `wat::parse_str("(component)")` is
    /// the same fixture the loader unit tests use.
    fn tiny_component_bytes() -> Vec<u8> {
        wat::parse_str("(component)").expect("wat parses empty component")
    }

    /// Base64-encoded tiny component — the form the Slice-B loader
    /// accepts via the bytes-branch of `resolve_source`.
    fn tiny_component_b64() -> String {
        base64::engine::general_purpose::STANDARD.encode(tiny_component_bytes())
    }

    fn ctx(op: Option<&str>) -> InvocationContext {
        InvocationContext {
            principal: "test-principal".into(),
            capabilities: vec!["wasmos:component-manager/load".into()],
            correlation_id: "corr-unit".into(),
            operation_id: op.map(str::to_owned),
            cancel: Default::default(),
        }
    }

    #[test]
    fn load_returns_fabricated_uuid_and_list_sees_it() {
        let cm = ComponentManager::<()>::default();
        let out = cm
            .invoke(
                "load",
                &[
                    Value::String("demo".into()),
                    Value::String(tiny_component_b64()),
                    Value::String(r#"{}"#.into()),
                ],
                &ctx(None),
            )
            .expect("load");
        let ProcedureResult::Rows(rows) = out else {
            panic!("expected Rows");
        };
        assert_eq!(rows.len(), 1);
        let Value::String(id_str) = &rows[0] else {
            panic!("expected string handle");
        };
        let id = Uuid::parse_str(id_str).expect("parseable uuid");
        assert_eq!(id.get_version_num(), 7);

        let listed = cm.invoke("list", &[], &ctx(None)).expect("list");
        let ProcedureResult::Rows(list_rows) = listed else {
            panic!("expected Rows");
        };
        assert_eq!(list_rows.len(), 1);
        let Value::Json(row) = &list_rows[0] else {
            panic!("expected Json cell");
        };
        assert!(row.contains(id_str), "list row must include fabricated id");
        // Slice B — row now carries real sha256 + size.
        assert!(
            row.contains(r#""lane":"native""#),
            "real load lands on native lane: {row}"
        );
        assert!(
            !row.contains(r#""sha256":""""#),
            "sha256 must not be empty after real compile: {row}"
        );
    }

    #[test]
    fn idempotent_load_returns_same_handle() {
        let cm = ComponentManager::<()>::default();
        let b64 = tiny_component_b64();
        let call = |op: &str| {
            cm.invoke(
                "load",
                &[
                    Value::String("demo".into()),
                    Value::String(b64.clone()),
                    Value::String("{}".into()),
                ],
                &ctx(Some(op)),
            )
            .expect("load")
        };
        let first = call("op-1");
        let second = call("op-1");
        assert_eq!(format!("{first:?}"), format!("{second:?}"));
        // A fresh operation_id creates a new handle.
        let third = call("op-2");
        assert_ne!(format!("{first:?}"), format!("{third:?}"));
    }

    #[test]
    fn load_bad_bytes_surfaces_invalid_argument() {
        // Slice-B compile error should map to InvalidArgument via
        // `loader_err`. Pass base64 of 3-byte garbage — resolves,
        // then wasmtime rejects on parse.
        let cm = ComponentManager::<()>::default();
        let b64 =
            base64::engine::general_purpose::STANDARD.encode([0x00u8, 0x01, 0x02]);
        let err = cm
            .invoke(
                "load",
                &[
                    Value::String("bad".into()),
                    Value::String(b64),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect_err("must reject");
        assert!(matches!(err, ProcedureError::InvalidArgument(_)), "{err:?}");
        // And no partial registry row.
        let ProcedureResult::Rows(rows) =
            cm.invoke("list", &[], &ctx(None)).unwrap()
        else {
            panic!()
        };
        assert!(rows.is_empty(), "failed load must not leave a row: {rows:?}");
    }

    #[test]
    fn instantiate_requires_loaded_component() {
        // Slice C: instantiate against an unknown component_id is
        // NotFound (was InvalidArgument via referential-integrity
        // guard in Slice A/B — Slice C hoists the lookup ahead of
        // the wasmtime call so we can distinguish "component id
        // not known" from "wasmtime rejected the compile" cleanly).
        let cm = ComponentManager::<()>::default();
        let bogus = Uuid::now_v7().to_string();
        let err = cm
            .invoke(
                "instantiate",
                &[Value::String(bogus), Value::String("{}".into())],
                &ctx(None),
            )
            .expect_err("must reject dangling instantiate");
        assert_eq!(err, ProcedureError::NotFound, "got {err:?}");
    }

    #[test]
    fn instantiate_returns_uuidv7_and_registers_live_instance() {
        // Slice-C contract: instantiate against a real loaded
        // component returns a UUIDv7 handle AND the instances()
        // listing gains a row referencing it.
        let cm = ComponentManager::<()>::default();
        let ProcedureResult::Rows(load_rows) = cm
            .invoke(
                "load",
                &[
                    Value::String("c".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("load")
        else {
            panic!("expected Rows from load");
        };
        let Value::String(cid) = &load_rows[0] else {
            panic!("string handle expected")
        };

        let ProcedureResult::Rows(inst_rows) = cm
            .invoke(
                "instantiate",
                &[Value::String(cid.clone()), Value::String("{}".into())],
                &ctx(None),
            )
            .expect("instantiate")
        else {
            panic!("expected Rows from instantiate");
        };
        assert_eq!(inst_rows.len(), 1);
        let Value::String(iid) = &inst_rows[0] else {
            panic!("string handle expected");
        };
        let parsed = Uuid::parse_str(iid).expect("parseable uuid");
        assert_eq!(parsed.get_version_num(), 7, "must be UUIDv7");

        // instances(cid) shows the row.
        let ProcedureResult::Rows(inst_list) = cm
            .invoke(
                "instances",
                &[Value::String(cid.clone())],
                &ctx(None),
            )
            .expect("instances")
        else {
            panic!("expected Rows from instances")
        };
        assert_eq!(inst_list.len(), 1);
    }

    #[test]
    fn instances_row_carries_grants_field_from_policy_json_caps() {
        // ADR-0026 §Rollout F.6b — instantiate with a `caps: [...]`
        // list in the policy-json config; the resulting instances()
        // row surfaces the resolved cap-strings in its `grants`
        // field. Empty config path leaves grants empty; documented
        // as the pre-F.4 backward-compat shape.
        //
        // NOTE: this test drives against the null LaneDispatcher +
        // NullLinkerBuilder, so the F.4 dispatcher gate never sees
        // the caps (the CM's handle_instantiate parses caps out of
        // config and passes them to the dispatcher, which in the
        // test setup is the LaneAgnosticNativeDispatcher below
        // that IGNORES them). What we're proving here is the CM-side
        // stashing on InstanceRecord + emission via instances()
        // rows — the router-gate itself is covered by the wasmos-
        // runtime E2E tests.
        let cm = ComponentManager::<()>::default();
        let ProcedureResult::Rows(load_rows) = cm
            .invoke(
                "load",
                &[
                    Value::String("c".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("load")
        else {
            panic!();
        };
        let Value::String(cid) = &load_rows[0] else {
            panic!();
        };

        // Empty config → empty grants.
        cm.invoke(
            "instantiate",
            &[Value::String(cid.clone()), Value::String("{}".into())],
            &ctx(None),
        )
        .expect("instantiate empty caps");
        let ProcedureResult::Rows(rows) = cm
            .invoke("instances", &[Value::String(cid.clone())], &ctx(None))
            .expect("instances")
        else {
            panic!();
        };
        let Value::Json(row_json) = &rows[0] else {
            panic!();
        };
        let row: serde_json::Value = serde_json::from_str(row_json).unwrap();
        assert_eq!(
            row["grants"],
            serde_json::Value::Array(vec![]),
            "empty-caps instantiate must produce an empty grants array"
        );

        // caps: [{"name": ...}] → grants array carries the name.
        cm.invoke(
            "instantiate",
            &[
                Value::String(cid.clone()),
                Value::String(
                    r#"{"caps":[
                        {"name":"wasmos:host/timers/now"},
                        {"name":"wasmos:host/kv/get","scope":"key=user/*"}
                    ]}"#
                        .into(),
                ),
            ],
            &ctx(None),
        )
        .expect("instantiate with caps");
        let ProcedureResult::Rows(rows) = cm
            .invoke("instances", &[Value::String(cid.clone())], &ctx(None))
            .expect("instances")
        else {
            panic!();
        };
        // Two instances now — find the one with grants.
        let with_grants = rows
            .iter()
            .filter_map(|v| match v {
                Value::Json(s) => Some(s.clone()),
                _ => None,
            })
            .map(|s| serde_json::from_str::<serde_json::Value>(&s).unwrap())
            .find(|r| r["grants"].as_array().map(|a| !a.is_empty()).unwrap_or(false))
            .expect("one instance must carry non-empty grants");
        let grants = with_grants["grants"].as_array().unwrap();
        assert_eq!(grants.len(), 2);
        assert_eq!(grants[0], "wasmos:host/timers/now");
        assert_eq!(grants[1], "wasmos:host/kv/get");
    }

    #[test]
    fn stop_removes_live_instance() {
        // Slice-C: stop should route through remove_instance and
        // the record's Arc<Mutex<Store>> should drop. Observed via
        // the post-stop instances() call being empty.
        let cm = ComponentManager::<()>::default();
        let ProcedureResult::Rows(load_rows) = cm
            .invoke(
                "load",
                &[
                    Value::String("c".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("load")
        else {
            panic!()
        };
        let Value::String(cid) = &load_rows[0] else {
            panic!()
        };
        let ProcedureResult::Rows(inst_rows) = cm
            .invoke(
                "instantiate",
                &[Value::String(cid.clone()), Value::String("{}".into())],
                &ctx(None),
            )
            .expect("instantiate")
        else {
            panic!()
        };
        let Value::String(iid) = &inst_rows[0] else {
            panic!()
        };

        match cm
            .invoke("stop", &[Value::String(iid.clone())], &ctx(None))
            .expect("stop")
        {
            ProcedureResult::Void => {}
            other => panic!("expected Void, got {other:?}"),
        }

        let ProcedureResult::Rows(list) = cm
            .invoke("instances", &[], &ctx(None))
            .expect("instances")
        else {
            panic!()
        };
        assert!(list.is_empty(), "stop must remove the instance");
    }

    #[test]
    fn unload_cascades_and_stop_removes_instance() {
        let cm = ComponentManager::<()>::default();
        let ProcedureResult::Rows(rows) = cm
            .invoke(
                "load",
                &[
                    Value::String("c".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .unwrap()
        else {
            panic!("expected Rows");
        };
        let Value::String(cid) = &rows[0] else {
            panic!("string");
        };
        let inst = cm
            .invoke(
                "instantiate",
                &[Value::String(cid.clone()), Value::String("{}".into())],
                &ctx(None),
            )
            .unwrap();
        let ProcedureResult::Rows(inst_rows) = inst else {
            panic!("Rows");
        };
        let Value::String(iid) = &inst_rows[0] else {
            panic!("string");
        };

        // stop the instance
        cm.invoke("stop", &[Value::String(iid.clone())], &ctx(None))
            .expect("stop");
        let ProcedureResult::Rows(list) =
            cm.invoke("instances", &[], &ctx(None)).unwrap()
        else {
            panic!("Rows");
        };
        assert!(list.is_empty(), "stop must remove the instance");

        // unload the component; cascades if we had left an instance.
        cm.invoke("unload", &[Value::String(cid.clone())], &ctx(None))
            .expect("unload");
        let ProcedureResult::Rows(list) =
            cm.invoke("list", &[], &ctx(None)).unwrap()
        else {
            panic!("Rows");
        };
        assert!(list.is_empty(), "unload must remove the component");
    }

    #[test]
    fn instances_filter_by_component_id() {
        let cm = ComponentManager::<()>::default();
        let b64 = tiny_component_b64();
        let load = |name: &str| {
            let ProcedureResult::Rows(rows) = cm
                .invoke(
                    "load",
                    &[
                        Value::String(name.into()),
                        Value::String(b64.clone()),
                        Value::String("{}".into()),
                    ],
                    &ctx(None),
                )
                .unwrap()
            else {
                panic!()
            };
            let Value::String(id) = &rows[0] else {
                panic!()
            };
            id.clone()
        };
        let c1 = load("c1");
        let c2 = load("c2");

        let instantiate = |cid: &str| {
            cm.invoke(
                "instantiate",
                &[Value::String(cid.into()), Value::String("{}".into())],
                &ctx(None),
            )
            .unwrap();
        };
        instantiate(&c1);
        instantiate(&c1);
        instantiate(&c2);

        let count = |arg: Vec<Value>| {
            let ProcedureResult::Rows(rows) =
                cm.invoke("instances", &arg, &ctx(None)).unwrap()
            else {
                panic!()
            };
            rows.len()
        };
        assert_eq!(count(vec![]), 3);
        assert_eq!(count(vec![Value::String(c1)]), 2);
        assert_eq!(count(vec![Value::String(c2)]), 1);
    }

    #[test]
    fn start_runs_real_load_and_instantiate_and_records_component_plus_instance() {
        // ADR-0010 §Slice E landed — `start` routes through the
        // real `loader::load` + `cm.lane_dispatcher.instantiate`
        // path rather than the Slice-A `load_into_registry` stub.
        // The source must therefore be a real component-model
        // artifact (base64 fixture) rather than a placeholder.
        let cm = ComponentManager::<()>::default();
        let out = cm
            .invoke(
                "start",
                &[
                    Value::String("boot-me".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("start");
        let ProcedureResult::WorkflowId(id) = out else {
            panic!("expected WorkflowId, got {out:?}");
        };
        // ADR-0014 §S3 — workflow-id is `cm:<uuidv7>`.
        let (prefix, tail) = id
            .split_once(':')
            .expect("workflow id must be `<prefix>:<tail>`");
        assert_eq!(prefix, crate::workflow_provider::CM_WORKFLOW_PREFIX);
        let wf = Uuid::parse_str(tail).expect("workflow id tail parseable");
        assert_eq!(wf.get_version_num(), 7);

        // The real start pipeline registered BOTH a component and an
        // instance. Guards against a regression where Slice E's
        // instantiate step gets dropped and start reverts to
        // load-only.
        let ProcedureResult::Rows(components) =
            cm.invoke("list", &[], &ctx(None)).unwrap()
        else {
            panic!("Rows expected from list")
        };
        assert_eq!(
            components.len(),
            1,
            "start must register exactly one component"
        );
        let ProcedureResult::Rows(instances) = cm
            .invoke("instances", &[], &ctx(None))
            .unwrap()
        else {
            panic!("Rows expected from instances")
        };
        assert_eq!(
            instances.len(),
            1,
            "start must also register exactly one instance"
        );
    }

    #[test]
    fn idempotency_ring_evicts_after_capacity() {
        let mut cache = IdempotencyCache::default();
        for i in 0..(IDEMPOTENCY_SLOTS + 5) {
            cache.put(format!("op-{i}"), ProcedureResult::Void);
        }
        assert_eq!(cache.len(), IDEMPOTENCY_SLOTS);
        // Earliest 5 entries evicted.
        assert!(cache.get("op-0").is_none());
        assert!(cache.get("op-4").is_none());
        assert!(cache.get("op-5").is_some());
        assert!(cache
            .get(&format!("op-{}", IDEMPOTENCY_SLOTS + 4))
            .is_some());
    }

    #[test]
    fn unknown_procedure_returns_not_found() {
        let cm = ComponentManager::<()>::default();
        let err = cm
            .invoke("nope", &[], &ctx(None))
            .expect_err("unknown must NotFound");
        assert_eq!(err, ProcedureError::NotFound);
    }

    /// ADR-0021 §Rollout §Slice D — scaffold test that locks in the
    /// design invariant "WasmCM lane's `instantiate_component` routes
    /// through the same `LinkerBuilder` as the native lane". The real
    /// WasmCM-lane dispatch itself is out of scope for ADR-0021 (it
    /// lands with ADR-0010 §Slice D — see
    /// `crates/wasmos-component-manager/src/loader.rs` module docs).
    /// Slice D of ADR-0021 is the *invariant test*: whatever lane a
    /// record's `LaneHint` names, `handle_instantiate` must call the
    /// embedder's `LinkerBuilder`.
    ///
    /// The scaffold loads a component through the native path,
    /// re-tags its record to [`crate::registry::LaneHint::WasmCm`]
    /// via [`crate::registry::Registry::find_component_mut`], then
    /// drives the `instantiate` procedure and asserts a counting
    /// [`LinkerBuilder`] impl was invoked exactly once — proving
    /// the LinkerBuilder path is not conditional on
    /// `LaneHint::Native`. When ADR-0010 Slice D adds a real
    /// WasmCM-lane dispatch to `handle_instantiate`, that dispatch
    /// MUST still call `loader::instantiate_component` (or a sibling
    /// that also consumes `cm.linker_builder.as_ref()`) or this
    /// test regresses.
    #[test]
    fn wasm_cm_lane_tag_still_routes_through_linker_builder() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wasmtime::component::Linker;

        /// Counting [`LinkerBuilder<()>`] — increments a shared
        /// counter on each `add_to_linker`. Registers nothing on
        /// the linker itself (the fixture the test loads is the
        /// import-free `wat::parse_str("(component)")`, so no
        /// registration is needed for instantiate to succeed).
        struct CountingBuilder {
            counter: Arc<AtomicUsize>,
        }
        impl crate::LinkerBuilder<()> for CountingBuilder {
            fn add_to_linker(
                &self,
                _linker: &mut Linker<()>,
            ) -> wasmtime::Result<()> {
                self.counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            fn build_store_state(&self) {}
        }

        /// Test dispatcher that routes BOTH Native and WasmCm through
        /// the native path — proving the ADR-0021 §Slice D invariant
        /// (LinkerBuilder is called regardless of lane tag) under the
        /// D.2 dispatch layer. A production embedder that wires a
        /// real wasm-cm-aware dispatcher must also route WasmCm
        /// through code that consumes `builder` — the invariant is
        /// what makes both native and WasmCm lanes see the same host
        /// caps.
        struct LaneAgnosticNativeDispatcher;
        impl crate::LaneDispatcher<()> for LaneAgnosticNativeDispatcher {
            fn instantiate(
                &self,
                _lane: crate::registry::LaneHint,
                engine: &wasmtime::Engine,
                compiled: &Component,
                _source_envelope: &str,
                builder: &dyn crate::LinkerBuilder<()>,
                _caps: &[crate::RequestedCap],
                _principal: &str,
            ) -> Result<crate::InstantiateResult<()>, crate::loader::LoaderError> {
                crate::instantiate_component(engine, compiled, builder)
            }
        }

        let counter = Arc::new(AtomicUsize::new(0));
        let builder: Arc<dyn crate::LinkerBuilder<()>> =
            Arc::new(CountingBuilder {
                counter: Arc::clone(&counter),
            });
        let cm = ComponentManager::<()>::new_with_lane_dispatcher(
            crate::provider::Config::default(),
            builder,
            Arc::new(LaneAgnosticNativeDispatcher),
        )
        .expect("engine construction infallible in practice");

        // Load a real component through the native path so a
        // compiled artifact is attached to the record — the
        // `handle_instantiate` prelude requires it.
        let ProcedureResult::Rows(load_rows) = cm
            .invoke(
                "load",
                &[
                    Value::String("wasm-cm-scaffold".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("load")
        else {
            panic!("expected Rows from load");
        };
        let Value::String(cid_str) = &load_rows[0] else {
            panic!("string handle expected");
        };
        let component_id = Uuid::parse_str(cid_str).expect("uuid");

        // Re-tag the loaded record's lane to `WasmCm` — as-if
        // ADR-0010 Slice D's lane-selection logic had chosen the
        // synthesized-guest lane at load time.
        {
            let mut state = cm.state.lock().expect("state lock");
            let record = state
                .registry
                .find_component_mut(component_id)
                .expect("record just loaded above");
            record.lane = crate::registry::LaneHint::WasmCm;
        }

        // Baseline: the load path itself does not touch the
        // linker builder (linker construction happens on
        // instantiate, not load), so the counter must be zero
        // here. Guards against a false-positive where a future
        // refactor moves LinkerBuilder invocation to load time.
        assert_eq!(
            counter.load(Ordering::SeqCst),
            0,
            "LinkerBuilder must not run at load time — only instantiate touches the linker"
        );

        // Drive instantiate. The record now carries
        // `LaneHint::WasmCm`; the ADR-0021 Slice D invariant is
        // that `handle_instantiate` still calls the LinkerBuilder.
        cm.invoke(
            "instantiate",
            &[
                Value::String(cid_str.clone()),
                Value::String("{}".into()),
            ],
            &ctx(None),
        )
        .expect("instantiate must succeed even with WasmCm-tagged record");

        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "ADR-0021 Slice D invariant — WasmCm-tagged instantiate \
             must invoke the LinkerBuilder exactly once (native-lane \
             behaviour), so `wasmos:host/*` caps compose identically \
             on both lanes"
        );
    }

    /// ADR-0010 §Slice D.2 — with the default (null) lane dispatcher,
    /// a WasmCm-tagged record surfaces a clear "not attached" error
    /// at instantiate rather than silently downgrading to native.
    /// Complements the scaffold test above: that one asserts a
    /// real-embedder dispatcher preserves the LinkerBuilder invariant;
    /// this one asserts an unwired dispatcher fails safe.
    #[test]
    fn null_lane_dispatcher_errors_on_wasm_cm_tagged_record() {
        let cm = ComponentManager::<()>::default();
        let ProcedureResult::Rows(load_rows) = cm
            .invoke(
                "load",
                &[
                    Value::String("null-lane-dispatcher-test".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("load")
        else {
            panic!("expected Rows from load");
        };
        let Value::String(cid_str) = &load_rows[0] else {
            panic!("string handle expected");
        };
        let component_id = Uuid::parse_str(cid_str).expect("uuid");

        // Re-tag as WasmCm — normally the load path would tag this
        // via `{"engine":"wasmcm"}` in provenance, but the default
        // ComponentManager wires NullLaneDispatcher which errors on
        // the WasmCm arm.
        {
            let mut state = cm.state.lock().expect("state lock");
            let record = state
                .registry
                .find_component_mut(component_id)
                .expect("record just loaded above");
            record.lane = crate::registry::LaneHint::WasmCm;
        }

        let err = cm
            .invoke(
                "instantiate",
                &[
                    Value::String(cid_str.clone()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect_err("null dispatcher must error on WasmCm-tagged record");
        let ProcedureError::InvalidArgument(msg) = err else {
            panic!("expected InvalidArgument, got {err:?}");
        };
        assert!(
            msg.contains("wasmcm lane not attached"),
            "error must name the missing-attachment condition; got: {msg}"
        );
    }

    // -----------------------------------------------------------------
    // Audit emission — ADR-0016 lifecycle events for
    // `wasmos.components.component.{load,remove}`. Mirrors the
    // in-memory recorder-sink pattern shipped by
    // `wasmos-chronos::procedures::tests` and
    // `wasmos-capability-authority::procedures::tests`.
    // -----------------------------------------------------------------

    use crate::provider::Config;
    use std::sync::{Arc, Mutex};
    use wasmos_audit::{AuditEvent, AuditId, AuditSink, Outcome};

    /// In-memory [`AuditSink`] that records every event it receives.
    /// Used by the audit-emission tests to assert kind / action /
    /// outcome / subject / resource / field shapes without pulling
    /// the real secure-log backend.
    #[derive(Debug, Default)]
    struct RecorderSink(Mutex<Vec<AuditEvent>>);

    impl AuditSink for RecorderSink {
        fn record(&self, event: AuditEvent) -> AuditId {
            self.0.lock().unwrap().push(event);
            vec![0u8; 32]
        }
    }

    impl RecorderSink {
        fn events(&self) -> Vec<AuditEvent> {
            self.0.lock().unwrap().clone()
        }
    }

    fn make_manager_with_audit() -> (Arc<RecorderSink>, ComponentManager<()>) {
        let sink = Arc::new(RecorderSink::default());
        let cm = ComponentManager::<()>::new_with_audit(
            Config::default(),
            Arc::clone(&sink) as Arc<dyn AuditSink>,
        )
        .expect("engine construction infallible in practice");
        (sink, cm)
    }

    #[test]
    fn load_success_emits_expected_audit_event() {
        let (sink, cm) = make_manager_with_audit();
        let result = cm
            .invoke(
                "load",
                &[
                    Value::String("demo".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("load");
        let component_id = match result {
            ProcedureResult::Rows(rows) => match &rows[0] {
                Value::String(s) => s.clone(),
                other => panic!("expected string handle, got {other:?}"),
            },
            other => panic!("expected Rows, got {other:?}"),
        };

        let events = sink.events();
        assert_eq!(
            events.len(),
            1,
            "one audit event per successful load-component call",
        );
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.component.load");
        assert_eq!(e.action, "load-component");
        assert_eq!(e.outcome, Outcome::Success);
        // Subject is the CALL principal, verbatim — the manager does
        // not lift it into a typed PrincipalRef the way Chronos does.
        assert_eq!(e.subject.as_deref(), Some("test-principal"));
        assert_eq!(
            e.resource.as_deref(),
            Some(format!("component:{component_id}").as_str()),
            "resource must be `component:{{id}}`",
        );
        // Required fields per the emission-site contract.
        let name = e
            .fields
            .iter()
            .find(|f| f.key == "component-name")
            .expect("component-name field must be present");
        assert_eq!(name.value, "demo");
        let sha = e
            .fields
            .iter()
            .find(|f| f.key == "component-sha256")
            .expect("component-sha256 field must be present");
        assert_eq!(sha.value.len(), 64, "sha256 hex is 64 chars");
        assert!(
            sha.value.chars().all(|c| c.is_ascii_hexdigit()),
            "hex only: {}",
            sha.value,
        );
        let lane = e
            .fields
            .iter()
            .find(|f| f.key == "lane")
            .expect("lane field must be present");
        assert_eq!(lane.value, "native", "real compile lands on native lane");
    }

    #[test]
    fn load_failure_emits_failure_audit_event() {
        // Slice-B loader rejects 3-byte garbage at
        // `Component::from_binary` — maps to
        // `ProcedureError::InvalidArgument` and must record an
        // `Outcome::Failure` audit event (NOT Denied — a bad-bytes
        // rejection is a system failure, not a policy denial).
        let (sink, cm) = make_manager_with_audit();
        let b64 =
            base64::engine::general_purpose::STANDARD.encode([0x00u8, 0x01, 0x02]);
        let err = cm
            .invoke(
                "load",
                &[
                    Value::String("bad".into()),
                    Value::String(b64),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect_err("garbage must not compile");
        assert!(matches!(err, ProcedureError::InvalidArgument(_)), "{err:?}");

        let events = sink.events();
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.component.load");
        assert_eq!(e.action, "load-component");
        assert_eq!(
            e.outcome,
            Outcome::Failure,
            "compile failure is a system Failure, not a Denied — \
             capability denial is a distinct outcome per ADR-0016",
        );
        assert_eq!(e.subject.as_deref(), Some("test-principal"));
        // No component-id was assigned; resource shape references the
        // attempted name so auditors can still pivot on the target.
        assert_eq!(
            e.resource.as_deref(),
            Some("component:name=bad"),
        );
        let name = e
            .fields
            .iter()
            .find(|f| f.key == "component-name")
            .expect("component-name field must be present");
        assert_eq!(name.value, "bad");
        assert!(
            e.fields.iter().any(|f| f.key == "error"),
            "failure event must carry an `error` field",
        );
    }

    #[test]
    fn unload_success_emits_remove_audit_event() {
        let (sink, cm) = make_manager_with_audit();
        // Load first so `unload` has a target — clear the sink after
        // load so we assert only on the remove event.
        let out = cm
            .invoke(
                "load",
                &[
                    Value::String("demo".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("load");
        let component_id = match out {
            ProcedureResult::Rows(rows) => match &rows[0] {
                Value::String(s) => s.clone(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        sink.0.lock().unwrap().clear();

        cm.invoke("unload", &[Value::String(component_id.clone())], &ctx(None))
            .expect("unload");

        let events = sink.events();
        assert_eq!(events.len(), 1, "one audit event per successful unload");
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.component.remove");
        assert_eq!(e.action, "remove-component");
        assert_eq!(e.outcome, Outcome::Success);
        assert_eq!(e.subject.as_deref(), Some("test-principal"));
        assert_eq!(
            e.resource.as_deref(),
            Some(format!("component:{component_id}").as_str()),
        );
        let cid = e
            .fields
            .iter()
            .find(|f| f.key == "component-id")
            .expect("component-id field must be present");
        assert_eq!(cid.value, component_id);
    }

    #[test]
    fn unload_not_found_emits_failure_audit_event() {
        let (sink, cm) = make_manager_with_audit();
        let bogus = Uuid::now_v7().to_string();
        let err = cm
            .invoke("unload", &[Value::String(bogus.clone())], &ctx(None))
            .expect_err("must reject dangling unload");
        assert_eq!(err, ProcedureError::NotFound, "got {err:?}");

        let events = sink.events();
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.component.remove");
        assert_eq!(e.action, "remove-component");
        assert_eq!(
            e.outcome,
            Outcome::Failure,
            "NotFound from the registry is a system Failure, not a Denied",
        );
        assert_eq!(e.resource.as_deref(), Some(format!("component:{bogus}").as_str()));
        assert!(
            e.fields.iter().any(|f| f.key == "error"),
            "failure event must carry an `error` field",
        );
    }

    #[test]
    fn instantiate_success_emits_expected_audit_event() {
        // ADR-0016 instance-lifecycle emission — the happy path
        // `wasmos.components.instance.create` event carries subject =
        // caller principal, resource = `instance:<id>`, and a
        // `component-id` field so auditors can pivot on either the
        // instance identity or the parent component.
        let (sink, cm) = make_manager_with_audit();
        // Load a component first so instantiate has a target; clear
        // the sink after load so we only see the instantiate event.
        let load_out = cm
            .invoke(
                "load",
                &[
                    Value::String("demo".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("load");
        let component_id = match load_out {
            ProcedureResult::Rows(rows) => match &rows[0] {
                Value::String(s) => s.clone(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        sink.0.lock().unwrap().clear();

        let inst_out = cm
            .invoke(
                "instantiate",
                &[Value::String(component_id.clone()), Value::String("{}".into())],
                &ctx(None),
            )
            .expect("instantiate");
        let instance_id = match inst_out {
            ProcedureResult::Rows(rows) => match &rows[0] {
                Value::String(s) => s.clone(),
                other => panic!("expected string handle, got {other:?}"),
            },
            other => panic!("expected Rows, got {other:?}"),
        };

        let events = sink.events();
        assert_eq!(
            events.len(),
            1,
            "one audit event per successful instantiate call",
        );
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.instance.create");
        assert_eq!(e.action, "instantiate-component");
        assert_eq!(e.outcome, Outcome::Success);
        assert_eq!(e.subject.as_deref(), Some("test-principal"));
        assert_eq!(
            e.resource.as_deref(),
            Some(format!("instance:{instance_id}").as_str()),
            "resource must be `instance:{{id}}`",
        );
        let cid_field = e
            .fields
            .iter()
            .find(|f| f.key == "component-id")
            .expect("component-id field must be present");
        assert_eq!(cid_field.value, component_id);
    }

    #[test]
    fn instantiate_unknown_component_emits_failure_audit_event() {
        // Instance-lifecycle failure path — unknown component_id
        // surfaces `ProcedureError::NotFound`, which must record an
        // `Outcome::Failure` event referencing the attempted
        // component-id (no instance was assigned).
        let (sink, cm) = make_manager_with_audit();
        let bogus = Uuid::now_v7().to_string();
        let err = cm
            .invoke(
                "instantiate",
                &[Value::String(bogus.clone()), Value::String("{}".into())],
                &ctx(None),
            )
            .expect_err("unknown component must reject");
        assert_eq!(err, ProcedureError::NotFound, "got {err:?}");

        let events = sink.events();
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.instance.create");
        assert_eq!(e.action, "instantiate-component");
        assert_eq!(
            e.outcome,
            Outcome::Failure,
            "NotFound is a system Failure, not a Denied — capability \
             denial is a distinct outcome per ADR-0016",
        );
        assert_eq!(e.subject.as_deref(), Some("test-principal"));
        assert_eq!(
            e.resource.as_deref(),
            Some(format!("component:{bogus}").as_str()),
            "failure references the attempted component-id since no \
             instance was assigned",
        );
        assert!(
            e.fields.iter().any(|f| f.key == "error"),
            "failure event must carry an `error` field",
        );
    }

    #[test]
    fn stop_success_emits_expected_audit_event() {
        // ADR-0016 instance-lifecycle emission — the happy path
        // `wasmos.components.instance.stop` event carries subject =
        // caller principal and resource = `instance:<id>`. No
        // `component-id` field on stop (the ADR-0018 pivot is on
        // instance identity, not parent) matching the recipe in the
        // follow-up task.
        let (sink, cm) = make_manager_with_audit();
        // Load + instantiate to get a live instance-id, then clear
        // the sink so we only observe the stop event.
        let load_out = cm
            .invoke(
                "load",
                &[
                    Value::String("demo".into()),
                    Value::String(tiny_component_b64()),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect("load");
        let cid = match load_out {
            ProcedureResult::Rows(rows) => match &rows[0] {
                Value::String(s) => s.clone(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        let inst_out = cm
            .invoke(
                "instantiate",
                &[Value::String(cid), Value::String("{}".into())],
                &ctx(None),
            )
            .expect("instantiate");
        let iid = match inst_out {
            ProcedureResult::Rows(rows) => match &rows[0] {
                Value::String(s) => s.clone(),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        sink.0.lock().unwrap().clear();

        cm.invoke("stop", &[Value::String(iid.clone())], &ctx(None))
            .expect("stop");

        let events = sink.events();
        assert_eq!(events.len(), 1, "one audit event per successful stop");
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.instance.stop");
        assert_eq!(e.action, "stop-instance");
        assert_eq!(e.outcome, Outcome::Success);
        assert_eq!(e.subject.as_deref(), Some("test-principal"));
        assert_eq!(
            e.resource.as_deref(),
            Some(format!("instance:{iid}").as_str()),
        );
    }

    #[test]
    fn stop_not_found_emits_failure_audit_event() {
        // Instance-lifecycle failure path — unknown instance-id
        // surfaces `ProcedureError::NotFound`, which must record an
        // `Outcome::Failure` event referencing the attempted
        // instance-id.
        let (sink, cm) = make_manager_with_audit();
        let bogus = Uuid::now_v7().to_string();
        let err = cm
            .invoke("stop", &[Value::String(bogus.clone())], &ctx(None))
            .expect_err("must reject dangling stop");
        assert_eq!(err, ProcedureError::NotFound, "got {err:?}");

        let events = sink.events();
        assert_eq!(events.len(), 1);
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.instance.stop");
        assert_eq!(e.action, "stop-instance");
        assert_eq!(
            e.outcome,
            Outcome::Failure,
            "NotFound is a system Failure, not a Denied",
        );
        assert_eq!(
            e.resource.as_deref(),
            Some(format!("instance:{bogus}").as_str()),
        );
        assert!(
            e.fields.iter().any(|f| f.key == "error"),
            "failure event must carry an `error` field",
        );
    }

    #[test]
    fn list_invocation_emits_zero_audit_events() {
        // Regression guard: `list` (and `instances`) are read-only.
        // If a future change starts emitting for them, this test
        // fails at authorship time — matches the "err on NOT
        // emitting" rule in the emission-site contract.
        let (sink, cm) = make_manager_with_audit();
        let _ = cm.invoke("list", &[], &ctx(None)).expect("list");
        let _ = cm.invoke("instances", &[], &ctx(None)).expect("instances");
        assert!(
            sink.events().is_empty(),
            "read-only procedures must NOT emit audit events; got {:?}",
            sink.events(),
        );
    }

    // -----------------------------------------------------------------
    // Metrics emission — ADR-0016 companion. The `Denied` arm is
    // unreachable today (ADR-0010 §Central capability enforcement is
    // permissive), so these tests exercise `maybe_bump_denied` as a
    // standalone unit — the wiring at every handler's Err(mapped)
    // branch is a straight call through this helper, so verifying
    // the helper covers every consumer site.
    // -----------------------------------------------------------------

    use wasmos_metrics::{DenialCounter as _, DenialKey};

    #[derive(Debug, Default)]
    struct RecorderCounter(std::sync::Mutex<Vec<DenialKey>>);

    impl wasmos_metrics::DenialCounter for RecorderCounter {
        fn bump(&self, key: DenialKey) {
            self.0.lock().unwrap().push(key);
        }
    }

    impl RecorderCounter {
        fn keys(&self) -> Vec<DenialKey> {
            self.0.lock().unwrap().clone()
        }
    }

    fn make_manager_with_metrics(
        counter: Arc<RecorderCounter>,
        tenant: &str,
    ) -> ComponentManager<()> {
        ComponentManager::<()>::new(Config::default())
            .expect("engine construction infallible in practice")
            .with_metrics(
                counter as Arc<dyn wasmos_metrics::DenialCounter>,
                tenant,
            )
    }

    #[test]
    fn maybe_bump_denied_emits_on_unauthorized_with_expected_key() {
        let counter = Arc::new(RecorderCounter::default());
        let cm = make_manager_with_metrics(Arc::clone(&counter), "acme-prod");
        // Simulate the branch: an Unauthorized error flowing through
        // one of the four handler emission sites.
        maybe_bump_denied(&cm, "load", &ProcedureError::Unauthorized);
        maybe_bump_denied(&cm, "unload", &ProcedureError::Unauthorized);
        maybe_bump_denied(&cm, "instantiate", &ProcedureError::Unauthorized);
        maybe_bump_denied(&cm, "stop", &ProcedureError::Unauthorized);

        let keys = counter.keys();
        assert_eq!(keys.len(), 4, "one bump per denied handler call");
        let kinds: Vec<&str> = keys.iter().map(|k| k.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec![
                "wasmos.components.load.denied",
                "wasmos.components.unload.denied",
                "wasmos.components.instantiate.denied",
                "wasmos.components.stop.denied",
            ],
        );
        // Tenant threads through unchanged.
        for k in &keys {
            assert_eq!(k.tenant, "acme-prod");
        }
        // Capability strings match the ADR-0012 grammar declared on
        // each handler's ProcedureDefinition.
        let caps: Vec<&str> = keys.iter().map(|k| k.capability.as_str()).collect();
        assert_eq!(
            caps,
            vec![
                "wasmos:component-manager/load",
                "wasmos:component-manager/unload",
                "wasmos:component-manager/instantiate",
                "wasmos:component-manager/stop",
            ],
        );
        // subject_kind is None — the CM does not have a typed
        // principal-kind on `InvocationContext.principal` today.
        for k in &keys {
            assert!(k.subject_kind.is_none());
        }
    }

    #[test]
    fn maybe_bump_denied_is_noop_on_non_unauthorized_errors() {
        // Regression guard: dashboards track policy denials only.
        // Every other ProcedureError variant is a system failure and
        // must NOT bump the counter (mirrors the audit-side's
        // `Outcome::Failure` vs `Outcome::Denied` split).
        let counter = Arc::new(RecorderCounter::default());
        let cm = make_manager_with_metrics(Arc::clone(&counter), "default");
        maybe_bump_denied(&cm, "load", &ProcedureError::NotFound);
        maybe_bump_denied(&cm, "unload", &ProcedureError::InvalidArgument("x".into()));
        maybe_bump_denied(&cm, "instantiate", &ProcedureError::Conflict("x".into()));
        maybe_bump_denied(&cm, "stop", &ProcedureError::Internal("x".into()));
        assert!(
            counter.keys().is_empty(),
            "non-Unauthorized errors must NOT bump; got {:?}",
            counter.keys(),
        );
    }

    #[test]
    fn handler_load_bad_bytes_does_not_bump_denial_counter() {
        // End-to-end guard on the actual handler emission site: the
        // load handler's error branch fires for a bad-bytes compile
        // failure (InvalidArgument), which routes to Outcome::Failure
        // on the audit side and MUST NOT bump the denial counter.
        // This proves the emission-site guard runs, not just the
        // helper.
        let counter = Arc::new(RecorderCounter::default());
        let cm = make_manager_with_metrics(Arc::clone(&counter), "default");
        let b64 =
            base64::engine::general_purpose::STANDARD.encode([0x00u8, 0x01, 0x02]);
        let err = cm
            .invoke(
                "load",
                &[
                    Value::String("bad".into()),
                    Value::String(b64),
                    Value::String("{}".into()),
                ],
                &ctx(None),
            )
            .expect_err("garbage must not compile");
        assert!(matches!(err, ProcedureError::InvalidArgument(_)));
        assert!(
            counter.keys().is_empty(),
            "compile-failure error must NOT bump denial counter; got {:?}",
            counter.keys(),
        );
    }

    // -----------------------------------------------------------------
    // Denial-arm wiring — TODO(audit-denial-emission) coverage.
    //
    // The `emit_load_failure` helper is the shared exit point for
    // every `handle_load` failure. Its `Outcome::Denied` branch is
    // unreachable in production today because no code path returns
    // `ProcedureError::Unauthorized` from the loader — that requires
    // handler-internal enforcement, a follow-up to the S7 central
    // enforcement flip. See the helper's doc-comment
    // `TODO(audit-denial-emission)` for the two-layer distinction.
    //
    // Unit-testing the helper today (rather than waiting for the
    // future enforcement follow-up to make the branch reachable
    // through invoke()) proves the wiring is correct BEFORE it
    // activates. If a future refactor breaks the mapping (e.g.
    // routes Unauthorized to Failure by accident), this test
    // catches the regression at authorship time.
    //
    // The sibling integration test in
    // `tests/component_manager_shadow_denial.rs` covers the OTHER
    // layer — the SqlService-layer shadow-denied emission that
    // fires TODAY for CALLs targeting component-manager procedures
    // under the enforce=false + shadow_enforce=true default.
    // -----------------------------------------------------------------

    /// Build a manager wired with BOTH a recorder audit sink AND a
    /// recorder denial counter, so the denial-arm wiring test can
    /// observe both effects in one shot.
    fn make_manager_with_audit_and_metrics(
        sink: Arc<RecorderSink>,
        counter: Arc<RecorderCounter>,
        tenant: &str,
    ) -> ComponentManager<()> {
        ComponentManager::<()>::new_with_audit(
            Config::default(),
            Arc::clone(&sink) as Arc<dyn AuditSink>,
        )
        .expect("engine construction infallible in practice")
        .with_metrics(
            counter as Arc<dyn wasmos_metrics::DenialCounter>,
            tenant,
        )
    }

    #[test]
    fn emit_load_failure_denied_outcome_routes_to_denied_and_bumps() {
        // Directly synthesize the `Unauthorized` return the loader
        // would produce IF handler-internal enforcement were live,
        // and assert the shared failure emitter routes it to
        // `Outcome::Denied` on the audit stream AND bumps the
        // aggregate denial counter under the load-arm key.
        //
        // This is the entire wiring the `Denied` arm relies on;
        // covered here today so an accidental regression (e.g.
        // routing Unauthorized to Failure, or forgetting the
        // counter bump on the denied branch) fails a test rather
        // than shipping silently until the enforcement flip lands.
        let sink = Arc::new(RecorderSink::default());
        let counter = Arc::new(RecorderCounter::default());
        let cm = make_manager_with_audit_and_metrics(
            Arc::clone(&sink),
            Arc::clone(&counter),
            "acme-prod",
        );

        emit_load_failure(
            &cm,
            &ctx(None),
            "acme-widget",
            &ProcedureError::Unauthorized,
        );

        // Audit side: one event, `Outcome::Denied`, load-component
        // shape, resource references the attempted name.
        let events = sink.events();
        assert_eq!(events.len(), 1, "one audit event per denied load-attempt");
        let e = &events[0];
        assert_eq!(e.kind, "wasmos.components.component.load");
        assert_eq!(e.action, "load-component");
        assert_eq!(
            e.outcome,
            Outcome::Denied,
            "Unauthorized MUST route to Denied — policy denial is \
             distinct from system failure per ADR-0016 §Field conventions",
        );
        assert_eq!(e.subject.as_deref(), Some("test-principal"));
        assert_eq!(
            e.resource.as_deref(),
            Some("component:name=acme-widget"),
            "no component-id on failure ⇒ resource pivots on name",
        );
        let name = e
            .fields
            .iter()
            .find(|f| f.key == "component-name")
            .expect("component-name field");
        assert_eq!(name.value, "acme-widget");
        assert!(
            e.fields.iter().any(|f| f.key == "error"),
            "denied event must still carry an `error` field",
        );

        // Metrics side: one bump, load-arm key, tenant threads.
        let keys = counter.keys();
        assert_eq!(keys.len(), 1, "Unauthorized ⇒ exactly one counter bump");
        assert_eq!(keys[0].kind, "wasmos.components.load.denied");
        assert_eq!(keys[0].tenant, "acme-prod");
        assert_eq!(keys[0].capability, "wasmos:component-manager/load");
        assert!(keys[0].subject_kind.is_none());
    }

    #[test]
    fn emit_load_failure_non_unauthorized_still_routes_to_failure() {
        // Guard the other arm: a plain InvalidArgument (the shape
        // real loader failures produce today via `loader_err`)
        // routes to `Outcome::Failure` and does NOT bump the
        // denial counter. Mirrors the split the `Denied` arm test
        // above pins, from the opposite side.
        let sink = Arc::new(RecorderSink::default());
        let counter = Arc::new(RecorderCounter::default());
        let cm = make_manager_with_audit_and_metrics(
            Arc::clone(&sink),
            Arc::clone(&counter),
            "acme-prod",
        );

        emit_load_failure(
            &cm,
            &ctx(None),
            "acme-widget",
            &ProcedureError::InvalidArgument("bad bytes".into()),
        );

        let events = sink.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].outcome, Outcome::Failure);
        assert!(
            counter.keys().is_empty(),
            "non-Unauthorized ⇒ zero denial bumps; got {:?}",
            counter.keys(),
        );
    }
}
