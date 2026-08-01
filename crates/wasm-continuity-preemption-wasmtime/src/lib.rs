//! Wasmtime adapter for the Track #1(b) yield-injection preemption
//! mechanism.
//!
//! An instrumented guest — produced by `wasm-continuity-instrument` —
//! calls an imported host function `wasm-continuity:substrate::yield` at
//! every function entry. This crate binds that import on a
//! [`wasmtime::Linker`] against a
//! [`SubstrateYieldHandler`](wasm_continuity_driver::SubstrateYieldHandler)
//! supplied by the substrate.
//!
//! ## Preemption model
//!
//! On every yield the adapter consults the handler:
//!
//! * [`YieldDecision::Continue`](wasm_continuity_driver::YieldDecision::Continue)
//!   — the closure returns `Ok(())` and the guest resumes. This is the
//!   overwhelmingly common path.
//! * [`YieldDecision::RequestFreeze`](wasm_continuity_driver::YieldDecision::RequestFreeze)
//!   — the closure returns a [`wasmtime::Error`] wrapping a typed
//!   [`YieldPreemptionTrap`] error. Wasmtime propagates it as a trap
//!   out of whatever entry-point the substrate called into the guest.
//!   The [`PreemptibleRunner`] in this crate catches it via
//!   `err.downcast_ref::<YieldPreemptionTrap>()`, drives
//!   [`Substrate::begin_freeze`] against the same workload's fence,
//!   commits or aborts the fence per the caller-selected policy, and
//!   (on `ThawInPlace`) re-invokes the same export on the same
//!   instance.
//!
//! Because the injected yield sits at every function-entry safe point in
//! the guest, the operand stack is empty at the moment of the trap and
//! no compute state is left dangling on the Wasm side. The engine still
//! has to unwind its own stack; Wasmtime's `wasmtime::Trap` machinery
//! does that for us. Re-invoking the same export after the freeze is
//! therefore a valid continuation of the same workload — the guest's
//! linear memory and globals reflect the state at the moment of the
//! trap, and the workload's own `freeze` / `thaw` verbs handle any
//! workload-specific state reconciliation.
//!
//! ## MVP scope
//!
//! * Core modules AND components. The core-module surface
//!   ([`link_yield_handler`] / [`PreemptibleRunner`]) binds
//!   [`wasmtime::Linker`]; the component surface
//!   ([`link_yield_handler_component`] / [`PreemptibleComponentRunner`])
//!   binds [`wasmtime::component::Linker`]. Both share the same freeze
//!   pipeline internally.
//! * Synchronous (non-async) `Store<T>`. Wasmtime's async runtime with
//!   [`wasmtime::UpdateDeadline::YieldCustom`] is the natural extension
//!   point for a "yield-without-trap" flavour but is out of scope for
//!   the MVP.
//!
//! ## Component wiring shape
//!
//! `wasm-continuity-instrument` injects the yield import inside each
//! nested core module as `(import "wasm-continuity:substrate" "yield"
//! (func))`. `wasmtime::component::Linker` does not, however, expose a
//! way to bind a raw core-module import — its `func_wrap` binds
//! **component-level** interface exports and satisfies core-module
//! imports only via the component's own core-instantiation graph
//! (canonical lowering of a component-level function into the core
//! instance's `with` clauses).
//!
//! Consequently, for `wasmtime::component::Linker` to bind the yield
//! import, the component's outer surface must expose the yield as a
//! component-level import of the interface
//! [`YIELD_COMPONENT_IMPORT_INSTANCE`] with export
//! [`YIELD_COMPONENT_IMPORT_NAME`], canon-lowered into the nested core
//! module's `(import "wasm-continuity:substrate" "yield" …)`. This
//! shape is what [`link_yield_handler_component`] binds against.
//!
//! Today's [`wasm_continuity_instrument`] does NOT promote the yield to
//! a component-level import — it only mutates nested core modules. That
//! means real `cargo component`-built workloads (like
//! `wasm-continuity-example-form-recovery`) are not directly consumable
//! by [`PreemptibleComponentRunner`] until the instrument crate learns
//! to also emit the outer component-level import and rewire the
//! `core:instance` `with` clauses. The linker + runner surface in this
//! crate is stable; the missing piece is instrumentation-side.
//!
//! ## Backwards compatibility
//!
//! The [`YIELD_TRAP_REASON`] constant remains as the stable string
//! carried in the [`YieldPreemptionTrap`]'s `Display` impl. Older
//! consumers that string-match on the error message keep working; new
//! consumers should downcast to [`YieldPreemptionTrap`] instead.

#![forbid(unsafe_code)]

use std::marker::PhantomData;
use std::sync::Arc;

use anyhow::Result as AnyhowResult;
use wasm_continuity::{ContinuityEnvelope, WorkloadId};
use wasm_continuity_driver::{
    FreezeRequest, Substrate, SubstrateYieldHandler, YieldDecision,
    YieldPreemptionContext, YieldPreemptionTrap,
};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_instrument::{YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME};
use wasmtime::{Caller, Error as WasmtimeError, Func, Linker, Result as WasmtimeResult, Store, Val};

// Re-exported for backwards compatibility — the stable string body of
// the message a [`YieldPreemptionTrap`] carries in its `Display` impl.
// Older consumers may still pattern-match on this; new code should
// downcast the caught error to [`YieldPreemptionTrap`] instead.
pub use wasm_continuity_driver::YIELD_TRAP_REASON;

/// Component-level instance import name the component-side linker binds
/// against. A component that wants to be preempted by
/// [`link_yield_handler_component`] must declare an import
/// `(import "wasm-continuity:preemption/substrate" (instance
/// (export "yield" (func))))` and canon-lower that into its nested
/// core module's `(import "wasm-continuity:substrate" "yield" …)`
/// yield import.
pub const YIELD_COMPONENT_IMPORT_INSTANCE: &str = "wasm-continuity:preemption/substrate";

/// Component-level function export name within the substrate instance
/// import — see [`YIELD_COMPONENT_IMPORT_INSTANCE`].
pub const YIELD_COMPONENT_IMPORT_NAME: &str = "yield";

/// Bind the `wasm-continuity:substrate::yield` import on `linker` to a
/// closure that consults `handler` on every call. The closure returns
/// `Ok(())` for [`YieldDecision::Continue`] and a
/// [`wasmtime::Error`] carrying a typed
/// [`YieldPreemptionTrap`] (with an empty `workload_id`) for
/// [`YieldDecision::RequestFreeze`].
///
/// Callers that want the trap tagged with a per-store workload identity
/// should use [`link_yield_handler_with_context`] instead.
///
/// `T` is the store data type — this function does not touch it, so any
/// `T: 'static` is accepted; the closure ignores its [`Caller`].
///
/// # Errors
///
/// Returns whatever [`Linker::func_wrap`] returns — typically an error
/// only if the `(module, name)` pair is already defined on the linker.
pub fn link_yield_handler<T: 'static>(
    linker: &mut Linker<T>,
    handler: Arc<dyn SubstrateYieldHandler>,
) -> AnyhowResult<()> {
    let closure = move |_caller: Caller<'_, T>| -> WasmtimeResult<()> {
        match handler.on_yield() {
            YieldDecision::Continue => Ok(()),
            // Typed error path — carries `YIELD_TRAP_REASON` in Display.
            // Older callers that string-match on the message body still
            // succeed; new callers should downcast to
            // `YieldPreemptionTrap` instead.
            YieldDecision::RequestFreeze => Err(WasmtimeError::new(YieldPreemptionTrap::anonymous())),
        }
    };
    linker.func_wrap(YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME, closure)?;
    Ok(())
}

/// Bind the yield import with a context supplier that reads per-store
/// state on each preemption request. The supplier is called only on
/// [`YieldDecision::RequestFreeze`] — never on the [`YieldDecision::Continue`]
/// fast path — so the cost of walking `Store::data` is paid at most once
/// per real preemption.
///
/// The supplier receives a mutable [`Caller`] so it can inspect (or
/// mutate) `Store::data`. It returns `Option<String>` — the workload
/// identifier stamped into the emitted [`YieldPreemptionTrap`]. Returning
/// `None` produces a [`YieldPreemptionTrap::anonymous`] trap, matching
/// the plain [`link_yield_handler`] behaviour.
///
/// # Why a closure, not a trait bound on `T`
///
/// Store-data types are typically embedder-defined (a `T` that mixes
/// substrate state, WASI ctx, business logic, …). A trait bound on `T`
/// would force every embedder's `T` to implement a driver-crate trait,
/// pulling driver types into engine-facing bindings. A closure supplier
/// keeps this crate runtime-generic in `T` and lets the embedder decide
/// how to project the identity out of whatever `T` shape they built.
///
/// # Errors
///
/// Returns whatever [`Linker::func_wrap`] returns — typically an error
/// only if the `(module, name)` pair is already defined on the linker.
pub fn link_yield_handler_with_context<T, F>(
    linker: &mut Linker<T>,
    handler: Arc<dyn SubstrateYieldHandler>,
    context_supplier: F,
) -> AnyhowResult<()>
where
    T: 'static,
    F: Fn(&mut Caller<'_, T>) -> Option<String> + Send + Sync + 'static,
{
    let closure = move |mut caller: Caller<'_, T>| -> WasmtimeResult<()> {
        match handler.on_yield() {
            YieldDecision::Continue => Ok(()),
            YieldDecision::RequestFreeze => {
                let trap = match context_supplier(&mut caller) {
                    Some(id) if !id.is_empty() => YieldPreemptionTrap::new(id),
                    _ => YieldPreemptionTrap::anonymous(),
                };
                Err(WasmtimeError::new(trap))
            }
        }
    };
    linker.func_wrap(YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME, closure)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Shared freeze-pipeline machinery
// ---------------------------------------------------------------------------

/// What the runner should do after handling a single freeze cycle.
/// Extracted so [`PreemptibleRunner`] and [`PreemptibleComponentRunner`]
/// share exactly one implementation of the freeze pipeline.
#[derive(Debug)]
enum PostFreezeAction {
    /// Keep the loop going (ThawInPlace + under cap).
    Continue,
    /// Stop with [`TerminationCause::Preempted`] (ReturnEnvelope).
    StopPreempted,
    /// Stop with [`TerminationCause::MaxPreemptionsReached`] (ThawInPlace + cap tripped).
    StopMaxReached { count: usize },
}

/// Drive one freeze cycle after a yield trap: begin_freeze,
/// push the envelope, and either commit (ReturnEnvelope) or abort
/// (ThawInPlace) the fence per policy. The caller supplies the current
/// preemption count so this helper can decide when the safety cap
/// tripped. Extracted so the core-module and component runners share
/// exactly one implementation.
fn drive_freeze_cycle(
    substrate: &Arc<Substrate>,
    fence: &FenceGuard,
    request: FreezeRequest,
    envelopes: &mut Vec<ContinuityEnvelope>,
    policy: ResumePolicy,
    preemption_count: usize,
    max_preemptions: Option<usize>,
) -> AnyhowResult<PostFreezeAction> {
    let (envelope, handle) = substrate.begin_freeze(request, fence)?;
    envelopes.push(envelope);
    match policy {
        ResumePolicy::ReturnEnvelope => {
            // Terminal path: commit the fence (`Fenced`) so the source
            // releases authority. The caller will rebuild elsewhere
            // from the envelope.
            substrate.commit_fence(handle, fence)?;
            Ok(PostFreezeAction::StopPreempted)
        }
        ResumePolicy::ThawInPlace => {
            // Non-terminal path: abort the fence (back to `Active`)
            // with a reason identifying this as a checkpoint-in-place
            // rather than a real rejection. Then the caller loops and
            // re-invokes the same export on the same instance.
            substrate.abort_freeze(
                handle,
                fence,
                "thaw-in-place: yield-preemption".to_string(),
            )?;
            if let Some(cap) = max_preemptions {
                if preemption_count >= cap {
                    return Ok(PostFreezeAction::StopMaxReached { count: preemption_count });
                }
            }
            Ok(PostFreezeAction::Continue)
        }
    }
}

// ---------------------------------------------------------------------------
// PreemptibleRunner — the resume-after-freeze driver
// ---------------------------------------------------------------------------

/// What to do after a preemption produces an envelope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResumePolicy {
    /// After freeze commits, abort the fence back to `Active` and
    /// re-invoke the same guest export on the same store. This is the
    /// "thaw" semantics from
    /// `docs/design-preemption-and-lifecycle.md` — the same instance
    /// keeps authority and work continues where it left off. The
    /// operand stack is empty at the trap boundary (guaranteed by
    /// entry-point-only yield injection in
    /// `wasm-continuity-instrument`), so a fresh invocation of the same
    /// export is a valid continuation of the guest's logical thread of
    /// execution — the guest's linear memory and globals reflect the
    /// state at the moment of the trap, and any workload-specific
    /// reconciliation is the workload's own responsibility (its
    /// `freeze` / `thaw` verbs).
    ThawInPlace,
    /// After freeze commits, return the envelope to the caller and
    /// stop the run. The caller may rebuild the workload elsewhere via
    /// [`Substrate::restore`] on a fresh instance — the runner leaves
    /// the current instance in the `Fenced` state.
    ReturnEnvelope,
}

/// Cause of a [`PreemptibleRunner::run`] terminating.
#[derive(Debug)]
pub enum TerminationCause {
    /// Guest returned normally from `func.call(...)`.
    NormalReturn,
    /// A trap other than [`YieldPreemptionTrap`] propagated out of the
    /// guest.
    Trap(WasmtimeError),
    /// The [`ResumePolicy::ReturnEnvelope`] policy fired: an envelope
    /// was produced by a preemption and the caller asked for
    /// teardown-and-return.
    Preempted,
    /// The [`PreemptibleRunner::max_preemptions`] safety net tripped.
    /// Only produced under [`ResumePolicy::ThawInPlace`].
    MaxPreemptionsReached {
        /// Number of preemptions observed before the safety net fired.
        count: usize,
    },
}

/// Result of a single [`PreemptibleRunner::run`] call.
#[derive(Debug)]
pub struct RunOutcome {
    /// The guest's return value if it ran to completion. `Some(vec![])`
    /// on `NormalReturn` for a nullary export; `None` on any
    /// [`TerminationCause`] other than `NormalReturn`.
    pub value: Option<Vec<Val>>,
    /// Every envelope produced by a preemption during this run, in the
    /// order they were produced.
    pub envelopes: Vec<ContinuityEnvelope>,
    /// Why the run terminated.
    pub cause: TerminationCause,
}

/// Callback that snapshots the workload's current state at the moment
/// of a preemption trap, producing a [`FreezeRequest`] the runner
/// feeds into [`Substrate::begin_freeze`].
///
/// The callback receives `&mut Store<T>` so it can read the guest's
/// linear memory, globals, or embedder-side substrate state to build
/// the [`LogicalState`](wasm_continuity::LogicalState) and effect
/// list. The trap has already unwound the guest by the time the
/// callback runs — the store is safe to inspect and mutate.
pub type SnapshotFn<T> = Box<dyn FnMut(&mut Store<T>) -> FreezeRequest + Send>;

/// Drives an instrumented guest through a loop of
/// `call export → catch yield trap → begin_freeze → commit-or-abort → thaw-or-teardown`.
///
/// The runner owns a `&mut Store<T>` for the lifetime of the run so
/// each invocation of `func` can borrow it mutably. Construct via
/// [`PreemptibleRunner::new`], set the resume policy on
/// [`run`](Self::run).
///
/// # Correctness argument (thaw-in-place)
///
/// `wasm-continuity-instrument` injects a `call $yield` at every
/// function entry. When [`YieldDecision::RequestFreeze`] fires, the
/// trap raises **at the function-entry safe point** — the guest's
/// operand stack is empty (nothing has been pushed since the entry),
/// and Wasmtime's unwind restores the host's stack. Re-invoking the
/// same export on the same instance is therefore semantically
/// equivalent to letting the guest run past the yield: the linear
/// memory + globals are exactly as they were at the trap, and the
/// export starts a fresh invocation whose behaviour depends only on
/// that shared state. This is the operative correctness argument for
/// why entry-point-only yield injection is sound as a preemption
/// mechanism.
///
/// Loop-back-edge yields (the opt-in `inject_at_loop_backedge` mode)
/// have the same operand-stack-empty property inside a `loop` block:
/// Wasm loops restart with an empty operand stack on every iteration,
/// so a yield injected before a back-edge branch trapping is still at
/// a clean safe point. The re-invocation semantics are the same.
pub struct PreemptibleRunner<'run, T: 'static> {
    store: &'run mut Store<T>,
    func: Func,
    args: Vec<Val>,
    result_slots: Vec<Val>,
    substrate: Arc<Substrate>,
    fence: FenceGuard,
    #[allow(dead_code)] // held for future audit-tagging paths
    workload_id: WorkloadId,
    snapshot: SnapshotFn<T>,
    max_preemptions: Option<usize>,
    _phantom: PhantomData<T>,
}

impl<'run, T: 'static> PreemptibleRunner<'run, T> {
    /// Construct a runner bound to `store`, the entry-point `func`, and
    /// the substrate + fence that will drive freeze on preemption.
    ///
    /// `args` is the argument vector for `func.call`; `result_slots` is
    /// a pre-sized `Vec<Val>` the runner passes as the mutable results
    /// buffer. The runner rebuilds a fresh mutable slice from
    /// `result_slots` on each invocation (see `run`), so callers can
    /// pass an empty/`Val::I32(0)`-filled vec of the expected result
    /// arity.
    ///
    /// `snapshot` is the workload-side callback that builds a
    /// [`FreezeRequest`] from the store's current state at the moment
    /// of a preemption. The runner never introspects the guest itself
    /// — it delegates all workload-shape questions to this closure.
    #[allow(clippy::too_many_arguments)] // constructor threads 8 primitives; refactoring
                                         // into a builder adds ceremony without value.
    pub fn new(
        store: &'run mut Store<T>,
        func: Func,
        args: Vec<Val>,
        result_slots: Vec<Val>,
        substrate: Arc<Substrate>,
        fence: FenceGuard,
        workload_id: WorkloadId,
        snapshot: SnapshotFn<T>,
    ) -> Self {
        Self {
            store,
            func,
            args,
            result_slots,
            substrate,
            fence,
            workload_id,
            snapshot,
            max_preemptions: None,
            _phantom: PhantomData,
        }
    }

    /// Safety net for [`ResumePolicy::ThawInPlace`]: cap the number of
    /// preemption cycles per `run()`. If the cap is reached the run
    /// terminates with
    /// [`TerminationCause::MaxPreemptionsReached`]. Default (`None`)
    /// disables the cap — a poorly-written yield handler could then
    /// loop the runner indefinitely, so tests that don't have a
    /// natural termination should always set a cap.
    #[must_use]
    pub fn with_max_preemptions(mut self, cap: usize) -> Self {
        self.max_preemptions = Some(cap);
        self
    }

    /// Drive the loop.
    ///
    /// ```ignore
    /// loop {
    ///     match func.call(store, &args, &mut results) {
    ///         Ok(()) => return NormalReturn,
    ///         Err(e) if is_yield_trap(&e) => {
    ///             let request = snapshot(store);
    ///             let (env, handle) = substrate.begin_freeze(request, &fence)?;
    ///             envelopes.push(env);
    ///             match policy {
    ///                 ReturnEnvelope => {
    ///                     substrate.commit_fence(handle, &fence)?;  // Fenced
    ///                     return Preempted;
    ///                 }
    ///                 ThawInPlace => {
    ///                     substrate.abort_freeze(handle, &fence,
    ///                                            "thaw-in-place")?;  // Active
    ///                     continue;
    ///                 }
    ///             }
    ///         }
    ///         Err(e) => return Trap(e),
    ///     }
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `Err` only if the freeze pipeline itself fails
    /// ([`Substrate::begin_freeze`], `commit_fence`, or `abort_freeze`
    /// error). A guest-side trap that is *not* a
    /// [`YieldPreemptionTrap`] is a normal termination
    /// ([`TerminationCause::Trap`]) — not a runner error.
    pub fn run(&mut self, policy: ResumePolicy) -> AnyhowResult<RunOutcome> {
        let mut envelopes: Vec<ContinuityEnvelope> = Vec::new();
        let mut preemption_count: usize = 0;

        loop {
            // Fresh result buffer per invocation. `Func::call` mutates
            // its slice in place, and we want a clean slate every time.
            let mut results = self.result_slots.clone();
            let call_result = self.func.call(&mut *self.store, &self.args, &mut results);

            match call_result {
                Ok(()) => {
                    return Ok(RunOutcome {
                        value: Some(results),
                        envelopes,
                        cause: TerminationCause::NormalReturn,
                    });
                }
                Err(err) => {
                    if err.downcast_ref::<YieldPreemptionTrap>().is_some() {
                        preemption_count += 1;

                        // Build the freeze request from the workload
                        // side. The store has already unwound past the
                        // trap so it is safe to inspect.
                        let request = (self.snapshot)(self.store);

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
                    // Some other trap — not our preemption.
                    return Ok(RunOutcome {
                        value: None,
                        envelopes,
                        cause: TerminationCause::Trap(err),
                    });
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// YieldPreemptionContext helper for `T` types that carry one directly.
// ---------------------------------------------------------------------------

/// Convenience: an [`link_yield_handler_with_context`]-compatible
/// closure for a `Store<T>` whose `T` itself implements
/// [`YieldPreemptionContext`]. Reads the id straight off `caller.data()`.
///
/// This is the "one workload per store" shape — the common MVP case.
/// Embedders whose `T` mixes multiple workloads should supply a bespoke
/// closure to [`link_yield_handler_with_context`] instead.
pub fn context_from_store_data<T>() -> impl Fn(&mut Caller<'_, T>) -> Option<String>
       + Send
       + Sync
       + 'static
where
    T: YieldPreemptionContext + 'static,
{
    |caller: &mut Caller<'_, T>| Some(caller.data().workload_id().to_string())
}

// ---------------------------------------------------------------------------
// Component-model surface
// ---------------------------------------------------------------------------

use wasmtime::StoreContextMut;
use wasmtime::component::{Func as ComponentFunc, Linker as ComponentLinker, Val as ComponentVal};

/// Component-model counterpart to [`link_yield_handler`].
///
/// Binds the component-level import
/// `(import "wasm-continuity:preemption/substrate" (instance (export
/// "yield" (func))))` on `linker`. The bound host closure consults
/// `handler` on every call, returning `Ok(())` for
/// [`YieldDecision::Continue`] and a typed [`YieldPreemptionTrap`]
/// error for [`YieldDecision::RequestFreeze`]. The trap propagates
/// through `wasmtime::component::Func::call` unchanged and is
/// downcast-visible via `err.downcast_ref::<YieldPreemptionTrap>()` —
/// same contract the core-module surface satisfies.
///
/// The component being linked must have already been prepared with a
/// component-level import at [`YIELD_COMPONENT_IMPORT_INSTANCE`] +
/// [`YIELD_COMPONENT_IMPORT_NAME`] and canon-lowered that import into
/// its nested core module's `wasm-continuity:substrate::yield` slot.
/// See the crate-level docs for the wiring rationale.
///
/// # Errors
///
/// Returns whatever [`wasmtime::component::LinkerInstance::func_wrap`]
/// returns — typically an error only if the `(instance, name)` pair is
/// already defined on the linker, or on out-of-memory allocation.
pub fn link_yield_handler_component<T: 'static>(
    linker: &mut ComponentLinker<T>,
    handler: Arc<dyn SubstrateYieldHandler>,
) -> AnyhowResult<()> {
    let mut instance = linker.instance(YIELD_COMPONENT_IMPORT_INSTANCE)?;
    let closure = move |_store: StoreContextMut<'_, T>, (): ()| -> WasmtimeResult<()> {
        match handler.on_yield() {
            YieldDecision::Continue => Ok(()),
            YieldDecision::RequestFreeze => Err(WasmtimeError::new(YieldPreemptionTrap::anonymous())),
        }
    };
    instance.func_wrap(YIELD_COMPONENT_IMPORT_NAME, closure)?;
    Ok(())
}

/// Component-model counterpart to [`link_yield_handler_with_context`].
///
/// Same shape as [`link_yield_handler_component`] plus a per-store
/// `context_supplier` invoked only on [`YieldDecision::RequestFreeze`]
/// — never on the `Continue` fast path — so the cost of reading
/// `Store::data` is paid at most once per real preemption.
///
/// The supplier receives a mutable [`StoreContextMut`] and returns
/// `Option<String>` — the workload identifier stamped into the emitted
/// [`YieldPreemptionTrap`]. Returning `None` produces a
/// [`YieldPreemptionTrap::anonymous`] trap.
///
/// # Errors
///
/// Returns whatever [`wasmtime::component::LinkerInstance::func_wrap`]
/// returns — typically an error only if the `(instance, name)` pair is
/// already defined on the linker, or on out-of-memory allocation.
pub fn link_yield_handler_with_context_component<T, F>(
    linker: &mut ComponentLinker<T>,
    handler: Arc<dyn SubstrateYieldHandler>,
    context_supplier: F,
) -> AnyhowResult<()>
where
    T: 'static,
    F: Fn(&mut StoreContextMut<'_, T>) -> Option<String> + Send + Sync + 'static,
{
    let mut instance = linker.instance(YIELD_COMPONENT_IMPORT_INSTANCE)?;
    let closure = move |mut store: StoreContextMut<'_, T>, (): ()| -> WasmtimeResult<()> {
        match handler.on_yield() {
            YieldDecision::Continue => Ok(()),
            YieldDecision::RequestFreeze => {
                let trap = match context_supplier(&mut store) {
                    Some(id) if !id.is_empty() => YieldPreemptionTrap::new(id),
                    _ => YieldPreemptionTrap::anonymous(),
                };
                Err(WasmtimeError::new(trap))
            }
        }
    };
    instance.func_wrap(YIELD_COMPONENT_IMPORT_NAME, closure)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// PreemptibleComponentRunner
// ---------------------------------------------------------------------------

/// Callback that snapshots the workload's current state at the moment
/// of a preemption trap, producing a [`FreezeRequest`] the component
/// runner feeds into [`Substrate::begin_freeze`]. Mirrors [`SnapshotFn`]
/// on the core-module side, differing only in `Store<T>` context flavor.
pub type ComponentSnapshotFn<T> = Box<dyn FnMut(&mut Store<T>) -> FreezeRequest + Send>;

/// Component-model counterpart to [`PreemptibleRunner`]. Drives an
/// instantiated component's exported [`wasmtime::component::Func`]
/// through the same
/// `call export → catch yield trap → begin_freeze → commit-or-abort →
/// thaw-or-teardown` loop.
///
/// Semantics match [`PreemptibleRunner`] verbatim on
/// [`ResumePolicy::ReturnEnvelope`] — the internal freeze pipeline is
/// exactly the same helper. The only differences are the `func` type
/// ([`wasmtime::component::Func`]) and the `Val` type
/// ([`wasmtime::component::Val`]).
///
/// # ThawInPlace and Wasmtime's component-instance trap guard
///
/// Wasmtime's component runtime marks a component instance as
/// "trapped" on any trap that unwinds out of it, and refuses further
/// [`wasmtime::component::Func::call`] invocations against the same
/// instance with a `Trap::CannotEnterComponent` error (see
/// `may_enter` in `wasmtime::runtime::component::store`). That
/// includes our controlled [`YieldPreemptionTrap`] — the trap the
/// runner deliberately raises to preempt the guest.
///
/// Consequence: [`ResumePolicy::ThawInPlace`] cannot re-enter the
/// same component instance after a yield trap. The runner will still
/// call the freeze pipeline on the first preemption, `abort_freeze`
/// the fence back to `Active`, and attempt to re-invoke `func` — the
/// second call will trap immediately with `CannotEnterComponent`,
/// which is not a `YieldPreemptionTrap`, so the runner surfaces it as
/// [`TerminationCause::Trap`]. The one produced envelope is still in
/// `RunOutcome::envelopes`.
///
/// This is a genuine platform limitation, not something this crate
/// can paper over — the core-module runner is unaffected because
/// [`wasmtime::Func::call`] does not gate on the instance-trapped
/// flag. Callers who need ThawInPlace on components must
/// re-instantiate the component after each envelope (losing linear
/// memory continuity) — that path is not something the runner can
/// automate without workload-shape hints, so it is a caller
/// responsibility. In practice, [`ResumePolicy::ReturnEnvelope`] is
/// the intended path for component workloads: produce the envelope,
/// commit the fence, rebuild elsewhere from the envelope via
/// [`Substrate::restore`].
///
/// See [`PreemptibleRunner`] for the correctness argument on
/// entry-point-only yield injection.
pub struct PreemptibleComponentRunner<'run, T: 'static> {
    store: &'run mut Store<T>,
    func: ComponentFunc,
    args: Vec<ComponentVal>,
    result_slots: Vec<ComponentVal>,
    substrate: Arc<Substrate>,
    fence: FenceGuard,
    #[allow(dead_code)] // held for future audit-tagging paths
    workload_id: WorkloadId,
    snapshot: ComponentSnapshotFn<T>,
    max_preemptions: Option<usize>,
    _phantom: PhantomData<T>,
}

/// Result of a single [`PreemptibleComponentRunner::run`] call.
/// Mirrors [`RunOutcome`] but carries [`wasmtime::component::Val`]
/// return slots instead of [`wasmtime::Val`].
#[derive(Debug)]
pub struct ComponentRunOutcome {
    /// The guest's return value if it ran to completion. `Some(vec![])`
    /// on `NormalReturn` for a nullary export; `None` on any
    /// [`TerminationCause`] other than `NormalReturn`.
    pub value: Option<Vec<ComponentVal>>,
    /// Every envelope produced by a preemption during this run, in the
    /// order they were produced.
    pub envelopes: Vec<ContinuityEnvelope>,
    /// Why the run terminated.
    pub cause: TerminationCause,
}

impl<'run, T: 'static> PreemptibleComponentRunner<'run, T> {
    /// Construct a runner bound to `store`, the entry-point `func`, and
    /// the substrate + fence that will drive freeze on preemption.
    /// `args` is the argument vector for `func.call`; `result_slots` is
    /// a pre-sized `Vec<ComponentVal>` the runner passes as the mutable
    /// results buffer.
    #[allow(clippy::too_many_arguments)] // constructor threads 8 primitives; refactoring
                                         // into a builder adds ceremony without value.
    pub fn new(
        store: &'run mut Store<T>,
        func: ComponentFunc,
        args: Vec<ComponentVal>,
        result_slots: Vec<ComponentVal>,
        substrate: Arc<Substrate>,
        fence: FenceGuard,
        workload_id: WorkloadId,
        snapshot: ComponentSnapshotFn<T>,
    ) -> Self {
        Self {
            store,
            func,
            args,
            result_slots,
            substrate,
            fence,
            workload_id,
            snapshot,
            max_preemptions: None,
            _phantom: PhantomData,
        }
    }

    /// Safety net for [`ResumePolicy::ThawInPlace`]: cap the number of
    /// preemption cycles per `run()`. Mirrors
    /// [`PreemptibleRunner::with_max_preemptions`].
    #[must_use]
    pub fn with_max_preemptions(mut self, cap: usize) -> Self {
        self.max_preemptions = Some(cap);
        self
    }

    /// Drive the loop. See [`PreemptibleRunner::run`] for the full
    /// semantics; the only difference is that `func.call` here is
    /// [`wasmtime::component::Func::call`], and its errors carry the
    /// same anyhow-backed error chain as the core-module path — so
    /// `err.downcast_ref::<YieldPreemptionTrap>()` works identically.
    ///
    /// # Errors
    ///
    /// Returns `Err` only if the freeze pipeline itself fails
    /// ([`Substrate::begin_freeze`], `commit_fence`, or `abort_freeze`
    /// error). A guest-side trap that is *not* a
    /// [`YieldPreemptionTrap`] is a normal termination
    /// ([`TerminationCause::Trap`]) — not a runner error.
    pub fn run(&mut self, policy: ResumePolicy) -> AnyhowResult<ComponentRunOutcome> {
        let mut envelopes: Vec<ContinuityEnvelope> = Vec::new();
        let mut preemption_count: usize = 0;

        loop {
            let mut results = self.result_slots.clone();
            let call_result = self.func.call(&mut *self.store, &self.args, &mut results);

            match call_result {
                Ok(()) => {
                    // Wasmtime 47's `component::Func::call` handles
                    // post-return internally; no explicit call needed.
                    return Ok(ComponentRunOutcome {
                        value: Some(results),
                        envelopes,
                        cause: TerminationCause::NormalReturn,
                    });
                }
                Err(err) => {
                    if err.downcast_ref::<YieldPreemptionTrap>().is_some() {
                        preemption_count += 1;

                        // Build the freeze request from the workload
                        // side. The store has already unwound past the
                        // trap so it is safe to inspect.
                        let request = (self.snapshot)(self.store);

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
                                return Ok(ComponentRunOutcome {
                                    value: None,
                                    envelopes,
                                    cause: TerminationCause::Preempted,
                                });
                            }
                            PostFreezeAction::StopMaxReached { count } => {
                                return Ok(ComponentRunOutcome {
                                    value: None,
                                    envelopes,
                                    cause: TerminationCause::MaxPreemptionsReached { count },
                                });
                            }
                        }
                    }
                    // Some other trap — not our preemption.
                    return Ok(ComponentRunOutcome {
                        value: None,
                        envelopes,
                        cause: TerminationCause::Trap(err),
                    });
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Unit tests — narrow smoke checks. End-to-end integration lives in
// tests/yield_handler_e2e.rs, tests/preemptible_runner_e2e.rs, and
// tests/preemptible_component_runner_e2e.rs.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use wasm_continuity_driver::NoOpYieldHandler;
    use wasmtime::{Config, Engine};

    #[test]
    fn link_yield_handler_registers_the_import_name() {
        let engine = Engine::new(&Config::new()).unwrap();
        let mut linker: Linker<()> = Linker::new(&engine);
        let handler: Arc<dyn SubstrateYieldHandler> = Arc::new(NoOpYieldHandler);
        link_yield_handler(&mut linker, handler).expect("link");
        // A second link against the same linker must collide — that's
        // Wasmtime's contract for `func_wrap`.
        let handler2: Arc<dyn SubstrateYieldHandler> = Arc::new(NoOpYieldHandler);
        let err = link_yield_handler(&mut linker, handler2)
            .expect_err("second link on the same name should collide");
        let msg = format!("{err}");
        assert!(
            msg.contains("yield") || msg.contains("duplicate") || msg.contains("defined"),
            "collision message should mention the import (got: {msg})"
        );
    }

    #[test]
    fn link_yield_handler_with_context_registers_the_import_name() {
        let engine = Engine::new(&Config::new()).unwrap();
        let mut linker: Linker<()> = Linker::new(&engine);
        let handler: Arc<dyn SubstrateYieldHandler> = Arc::new(NoOpYieldHandler);
        link_yield_handler_with_context(&mut linker, handler, |_caller| Some("wl-x".into()))
            .expect("link with context");
    }

    #[test]
    fn link_yield_handler_component_registers_the_component_import() {
        let engine = Engine::new(&Config::new()).unwrap();
        let mut linker: ComponentLinker<()> = ComponentLinker::new(&engine);
        let handler: Arc<dyn SubstrateYieldHandler> = Arc::new(NoOpYieldHandler);
        link_yield_handler_component(&mut linker, handler).expect("link component");
        // A second link against the same linker instance must collide
        // — that's Wasmtime's contract for `func_wrap`.
        let handler2: Arc<dyn SubstrateYieldHandler> = Arc::new(NoOpYieldHandler);
        let err = link_yield_handler_component(&mut linker, handler2)
            .expect_err("second component-link on the same name should collide");
        let msg = format!("{err}");
        assert!(
            !msg.is_empty(),
            "collision message should be non-empty (got: {msg})"
        );
    }

    #[test]
    fn link_yield_handler_with_context_component_registers_the_import() {
        let engine = Engine::new(&Config::new()).unwrap();
        let mut linker: ComponentLinker<()> = ComponentLinker::new(&engine);
        let handler: Arc<dyn SubstrateYieldHandler> = Arc::new(NoOpYieldHandler);
        link_yield_handler_with_context_component(&mut linker, handler, |_store| {
            Some("wl-x".into())
        })
        .expect("link component with context");
    }
}
