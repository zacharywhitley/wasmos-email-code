//! `wasmos.components.start` handler — workflow-class.
//!
//! ADR-0014 §S3 + ADR-0010 §Slice E — mint a real `cm:<uuid>`
//! workflow-id and drive a `WorkflowRecord` through the real
//! load + instantiate pipeline. On success the workflow ends in
//! `Completed`; on any failure it ends in `Failed` but the CALL
//! still returns the workflow-id (workflow-class contract: SQL
//! returns the id immediately; caller polls for outcome).
//!
//! Behaviour is unchanged from the pre-split `procedures.rs`
//! — this module is a straight extraction of the `handle_start`
//! surface plus its three workflow-side helpers
//! (`workflow_id_result`, `fail_workflow_now`,
//! `wall_clock_ns_for_workflow`). The extracted symbols stay
//! `pub(super)`-visible so [`super::dispatch`] can route to
//! [`handle_start`] via the sibling `use start::handle_start;` in
//! `mod.rs`.

use uuid::Uuid;
use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureError, ProcedureResult,
};
use wasmos_sql_types::Value;

use crate::loader;
use crate::provider::ComponentManager;

use super::helpers::{decode_load_args, lane_str};

pub(super) fn handle_start<S: Send + 'static>(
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
