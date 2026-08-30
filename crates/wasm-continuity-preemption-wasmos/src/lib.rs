//! wasmos-runtime-api adapter for the Track #1(b) yield-injection
//! preemption mechanism.
//!
//! Same shape as `wasm-continuity-preemption-wasmtime` but drives
//! the substrate freeze-pipeline through wasmos-runtime-api's
//! runtime-independent
//! [`wasmos_runtime_api::Instance::install_preemption_handler`] +
//! [`wasmos_runtime_api::Instance::call_export_preemptible`]
//! primitives instead of a direct `wasmtime::Linker` +
//! `err.downcast_ref::<YieldPreemptionTrap>()` pair.
//!
//! ## Why this crate exists
//!
//! ADR-0029 §7.1 exists to eliminate direct wasmtime coupling from
//! wasmos-adjacent consumer crates. Keeping
//! `-preemption-wasmtime` as the only preemption bridge leaves a
//! wasmtime API exposed at every call site that wires cooperative
//! preemption — the exact coupling ADR-0029 is designed to
//! eliminate. **D1 (bridge)** — this crate — insulates.
//!
//! Consumers pick per-workload:
//!
//! - `-preemption-wasmtime` — direct wasmtime coupling, useful when
//!   the caller already has a `wasmtime::Store<T>` in hand + wants
//!   the tightest possible integration.
//! - `-preemption-wasmos` — indirect via
//!   [`wasmos_runtime_api::Instance`], useful when the caller wants
//!   the ability to swap the underlying runtime (wasmtime edge, a
//!   future WAMR / browser wasmos adapter that grows the primitive)
//!   without touching the substrate call sites.
//!
//! ## Yield-import naming convention
//!
//! wasm-continuity's convention (per the -wasmtime crate's
//! [`YIELD_COMPONENT_IMPORT_INSTANCE`] +
//! [`YIELD_COMPONENT_IMPORT_NAME`]) is that instrumented components
//! declare their yield import as:
//!
//! ```text
//! (import "wasm-continuity:preemption/substrate"
//!         (instance (export "yield" (func))))
//! ```
//!
//! The wasmos primitive names the `(module, name)` pair explicitly
//! at [`wasmos_runtime_api::ExecutionContext::with_preemption_slot`]
//! time; [`preemption_slot`] returns the wasm-continuity-conventional
//! pair.
//!
//! ## Scope for this landing (Session 4)
//!
//! Component-model instances only. wasmos-runtime-api's preemption
//! primitive lives on `Instance` (component-model), not
//! `ModuleInstance` (core-Wasm); consumers wanting core-module
//! preemption fall back to `-preemption-wasmtime`. When wasmos
//! grows a core-Wasm preemption primitive, this crate mirrors.
//!
//! ## Shared freeze-pipeline machinery
//!
//! The engine-independent freeze-pipeline types
//! ([`ResumePolicy`], [`TerminationCause`], [`RunOutcome`],
//! [`drive_freeze_cycle`], `PostFreezeAction`) live in
//! [`wasm_continuity_preemption`]. Both this crate and
//! `-preemption-wasmtime` re-export them (or narrow them to
//! adapter-appropriate type aliases). Session 4 originally
//! duplicated these verbatim; the 2026-08-30 hygiene refactor
//! consolidated them.
//!
//! ## Correctness argument
//!
//! Same as [`wasm-continuity-preemption-wasmtime`]'s
//! `PreemptibleRunner` (entry-point-only yield injection guarantees
//! operand-stack-empty at the trap boundary, so re-invoking the
//! same export is a valid continuation). The wasmos primitive's
//! guarantee that `PreemptionOutcome::Preempted` is only ever
//! surfaced from a `RequestFreeze` yield decision (the adapter's
//! typed-trap downcast filters everything else into
//! `PreemptionOutcome::Trapped`) is what makes the
//! `ThawInPlace` semantics translatable across engines.

#![forbid(unsafe_code)]

use std::sync::Arc;

use anyhow::Result as AnyhowResult;

use wasm_continuity::{ContinuityEnvelope, WorkloadId};
use wasm_continuity_driver::{
    FreezeRequest, Substrate, SubstrateYieldHandler,
    YieldDecision as SubstrateYieldDecision,
};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_preemption::runner_shared::{
    drive_freeze_cycle, PostFreezeAction,
};

// Re-export the engine-independent primitives from
// wasm-continuity-preemption. `ResumePolicy` is used verbatim;
// `TerminationCause` + `RunOutcome` are narrowed to
// wasmos-appropriate type aliases below so callers see the
// familiar names without the generic parameters.
pub use wasm_continuity_preemption::runner_shared::ResumePolicy;

use wasmos_runtime_api::preemption::{
    PreemptionHandler as WasmosPreemptionHandler, PreemptionOutcome,
    YieldDecision as WasmosYieldDecision,
};
use wasmos_runtime_api::{Instance, RuntimeError, RuntimeResult, Value};

/// wasmos-adapter narrowing of the shared
/// [`wasm_continuity_preemption::runner_shared::TerminationCause`]
/// with the trap-error type pinned to
/// [`wasmos_runtime_api::RuntimeError`].
pub type TerminationCause =
    wasm_continuity_preemption::runner_shared::TerminationCause<RuntimeError>;

/// wasmos-adapter narrowing of the shared
/// [`wasm_continuity_preemption::runner_shared::RunOutcome`]
/// with `V = Value` and `E = RuntimeError`.
pub type RunOutcome =
    wasm_continuity_preemption::runner_shared::RunOutcome<Value, RuntimeError>;

// ---------------------------------------------------------------------------
// Constants — the wasm-continuity yield-import naming convention.
// ---------------------------------------------------------------------------

/// Component-level instance import name a wasm-continuity-instrumented
/// component declares its yield-import against. See the -wasmtime
/// crate's `YIELD_COMPONENT_IMPORT_INSTANCE` for the wire-shape
/// rationale; this constant is deliberately duplicated (not
/// re-exported from -wasmtime) so this crate has zero direct or
/// transitive dep on wasmtime.
pub const YIELD_COMPONENT_IMPORT_INSTANCE: &str = "wasm-continuity:preemption/substrate";

/// Component-level function export name within the substrate instance
/// import — see [`YIELD_COMPONENT_IMPORT_INSTANCE`].
pub const YIELD_COMPONENT_IMPORT_NAME: &str = "yield";

/// The `(module, name)` pair to pass to
/// [`wasmos_runtime_api::ExecutionContext::with_preemption_slot`]
/// so the wasmos adapter binds the yield-import a
/// wasm-continuity-instrumented component expects. Consumers can
/// call it directly:
///
/// ```ignore
/// use wasm_continuity_preemption_wasmos::preemption_slot;
/// use wasmos_runtime_api::ExecutionContext;
///
/// let (m, n) = preemption_slot();
/// let ctx = ExecutionContext::new().with_preemption_slot(m, n);
/// let instance = runtime.instantiate(&component, ctx).await?;
/// ```
#[must_use]
pub fn preemption_slot() -> (&'static str, &'static str) {
    (YIELD_COMPONENT_IMPORT_INSTANCE, YIELD_COMPONENT_IMPORT_NAME)
}

// ---------------------------------------------------------------------------
// SubstrateYieldHandler → wasmos PreemptionHandler adapter.
// ---------------------------------------------------------------------------

/// Adapts a wasm-continuity [`SubstrateYieldHandler`] to wasmos's
/// [`WasmosPreemptionHandler`] so
/// [`wasmos_runtime_api::Instance::install_preemption_handler`]
/// can install substrate handlers directly.
///
/// wasm-continuity's trait uses `&self` (with the atomic-load /
/// lock-free fast-path contract); wasmos's uses `&mut self`
/// (per-instance serialised via the adapter's `Mutex` cell).
/// The wasmos side's `&mut self` bound is stricter than
/// wasm-continuity's `&self` — this adapter compensates by
/// carrying the substrate handler via `Arc<dyn ...>` and
/// forwarding through the shared reference. Because the wasmos
/// adapter serialises all yield invocations on the per-instance
/// mutex, there's no correctness delta.
struct SubstrateHandlerAdapter {
    inner: Arc<dyn SubstrateYieldHandler>,
}

impl WasmosPreemptionHandler for SubstrateHandlerAdapter {
    fn on_yield(&mut self) -> WasmosYieldDecision {
        // The wasmos side gives us `&mut self`; the substrate side
        // takes `&self`. Both work — the mutex on the wasmos side
        // ensures no other thread races us regardless.
        match self.inner.on_yield() {
            SubstrateYieldDecision::Continue => WasmosYieldDecision::Continue,
            SubstrateYieldDecision::RequestFreeze => WasmosYieldDecision::RequestFreeze,
        }
    }
}

/// Install a wasm-continuity [`SubstrateYieldHandler`] on a wasmos
/// [`Instance`] that was instantiated with the preemption slot from
/// [`preemption_slot`].
///
/// Wraps the substrate handler in a [`SubstrateHandlerAdapter`] +
/// calls
/// [`wasmos_runtime_api::Instance::install_preemption_handler`]
/// with the wasm-continuity-conventional `(module, name)` pair.
///
/// # Errors
///
/// Returns whatever
/// [`wasmos_runtime_api::Instance::install_preemption_handler`]
/// returns — typically `RuntimeError::CapabilityUnavailable` if the
/// instance was not instantiated with a preemption slot, or the
/// runtime does not declare `wasmos:cooperative-preemption`.
pub async fn install_yield_handler(
    instance: &mut Instance,
    handler: Arc<dyn SubstrateYieldHandler>,
) -> RuntimeResult<()> {
    let (module, name) = preemption_slot();
    instance
        .install_preemption_handler(module, name, SubstrateHandlerAdapter { inner: handler })
        .await
}

// ---------------------------------------------------------------------------
// Freeze-pipeline machinery — engine-independent primitives live in
// `wasm_continuity_preemption::runner_shared`; the wasmos-adapter
// re-exports + narrows above.
// ---------------------------------------------------------------------------

/// Callback that snapshots the workload's current state at the
/// moment of a preemption trap, producing a [`FreezeRequest`] the
/// runner feeds into
/// [`Substrate::begin_freeze`]. Mirrors -wasmtime's `SnapshotFn`
/// but takes a `&mut Instance` instead of `&mut Store<T>` — the
/// wasmos primitive has no store-data concept exposed to the
/// consumer. Adapter-specific by nature; stays in this crate.
pub type SnapshotFn = Box<dyn FnMut(&mut Instance) -> FreezeRequest + Send>;

/// wasmos flavour of `-preemption-wasmtime::PreemptibleRunner`.
///
/// Drives an already-instantiated + already-handler-installed
/// [`wasmos_runtime_api::Instance`] through a loop of
/// `call_export_preemptible → classify PreemptionOutcome →
/// drive begin_freeze / commit_or_abort → thaw-or-teardown`.
///
/// The wasmos primitive does the trap-catching for us — the
/// runner just classifies the [`PreemptionOutcome`] variant + drives
/// the substrate pipeline on `Preempted`. No `err.downcast_ref`
/// dance; that's now the wasmos adapter's job.
pub struct PreemptibleRunner<'run> {
    instance: &'run mut Instance,
    export_name: String,
    args: Vec<Value>,
    substrate: Arc<Substrate>,
    fence: FenceGuard,
    #[allow(dead_code)] // held for future audit-tagging paths
    workload_id: WorkloadId,
    snapshot: SnapshotFn,
    max_preemptions: Option<usize>,
}

impl<'run> PreemptibleRunner<'run> {
    /// Construct a runner. `export_name` is the wasmos export-name
    /// convention (root export "name" or "iface#method"); `args` is
    /// the value-marshalled arguments; `substrate` + `fence` +
    /// `workload_id` + `snapshot` drive the freeze pipeline on
    /// `Preempted`.
    #[allow(clippy::too_many_arguments)] // constructor threads 7 primitives; refactoring
                                         // into a builder adds ceremony without value.
    pub fn new(
        instance: &'run mut Instance,
        export_name: impl Into<String>,
        args: Vec<Value>,
        substrate: Arc<Substrate>,
        fence: FenceGuard,
        workload_id: WorkloadId,
        snapshot: SnapshotFn,
    ) -> Self {
        Self {
            instance,
            export_name: export_name.into(),
            args,
            substrate,
            fence,
            workload_id,
            snapshot,
            max_preemptions: None,
        }
    }

    /// Safety net for [`ResumePolicy::ThawInPlace`]: cap the
    /// number of preemption cycles per `run()`. Mirrors
    /// -wasmtime's `PreemptibleRunner::with_max_preemptions`.
    #[must_use]
    pub fn with_max_preemptions(mut self, cap: usize) -> Self {
        self.max_preemptions = Some(cap);
        self
    }

    /// Drive the loop. Mirrors
    /// -wasmtime's `PreemptibleRunner::run` shape but delegates
    /// trap classification to the wasmos primitive.
    ///
    /// # Errors
    ///
    /// Returns `Err` only if the freeze pipeline itself fails
    /// (`Substrate::begin_freeze`, `commit_fence`, or
    /// `abort_freeze` error). A guest-side trap that is NOT a
    /// preemption trap surfaces as
    /// [`TerminationCause::Trap`] — not a runner error.
    ///
    /// A `CapabilityUnavailable` from
    /// `call_export_preemptible` (e.g. caller called `run` on an
    /// instance without a preemption slot) surfaces as an outer
    /// `Err`; classify it before calling `run` if you want to
    /// treat it non-fatally.
    pub async fn run(&mut self, policy: ResumePolicy) -> AnyhowResult<RunOutcome> {
        let mut envelopes: Vec<ContinuityEnvelope> = Vec::new();
        let mut preemption_count: usize = 0;

        loop {
            let outcome = self
                .instance
                .call_export_preemptible(&self.export_name, &self.args)
                .await
                .map_err(|e| anyhow::anyhow!("call_export_preemptible: {e}"))?;

            match outcome {
                PreemptionOutcome::Completed(values) => {
                    return Ok(RunOutcome {
                        value: Some(values),
                        envelopes,
                        cause: TerminationCause::NormalReturn,
                    });
                }
                PreemptionOutcome::Trapped(err) => {
                    return Ok(RunOutcome {
                        value: None,
                        envelopes,
                        cause: TerminationCause::Trap(err),
                    });
                }
                PreemptionOutcome::Preempted => {
                    preemption_count += 1;

                    let request = (self.snapshot)(self.instance);

                    match drive_freeze_cycle(
                        &self.substrate,
                        &self.fence,
                        request,
                        &mut envelopes,
                        policy,
                        preemption_count,
                        self.max_preemptions,
                    )? {
                        PostFreezeAction::Continue => continue,
                        PostFreezeAction::StopPreempted => {
                            return Ok(RunOutcome {
                                value: None,
                                envelopes,
                                cause: TerminationCause::Preempted,
                            });
                        }
                        PostFreezeAction::StopMaxReached { count } => {
                            return Ok(RunOutcome {
                                value: None,
                                envelopes,
                                cause: TerminationCause::MaxPreemptionsReached { count },
                            });
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use wasm_continuity_driver::NoOpYieldHandler;

    #[test]
    fn preemption_slot_uses_the_wasm_continuity_convention() {
        assert_eq!(
            preemption_slot(),
            ("wasm-continuity:preemption/substrate", "yield")
        );
    }

    #[test]
    fn substrate_handler_adapter_forwards_continue() {
        let mut adapter = SubstrateHandlerAdapter {
            inner: Arc::new(NoOpYieldHandler),
        };
        assert_eq!(adapter.on_yield(), WasmosYieldDecision::Continue);
    }
}
