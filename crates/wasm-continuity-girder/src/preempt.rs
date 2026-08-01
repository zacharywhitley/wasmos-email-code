//! Preemptive freeze for Girder-adjacent actors — Track #1(b) integration.
//!
//! The rest of this crate implements *cooperative* handoff: the host asks
//! the guest for its state at a natural safe point
//! ([`crate::GirderContinuity::relocate_with_continuity`]) and the guest's
//! own `lifecycle::freeze` hands the bytes back. That's the shape Girder's
//! `Runtime::call`-driven message dispatch supports today.
//!
//! This module adds a *preemptive* freeze surface on top. An external
//! decision — an operator API, a policy engine, a scheduler — can call
//! [`PreemptibleActorSupervisor::request_freeze`] and interrupt the actor
//! mid-execution: the next injected yield inside the actor's handle traps,
//! [`PreemptibleRunner`](wasm_continuity_preemption_wasmtime::PreemptibleRunner)
//! catches the trap, drives [`Substrate::begin_freeze`], commits (or aborts)
//! the fence per policy, and returns the sealed envelope to the caller.
//!
//! # Why a parallel supervisor
//!
//! Girder's `Runtime::spawn` instantiates every actor through its own
//! `TurnActorInstance::spawn`, which owns the `wasmtime::Store` and builds
//! its own `wasmtime::Linker` internally (see
//! `girder-wasmtime/src/lib.rs::TurnActorInstance::spawn`). Consumers of
//! `girder-runtime` cannot inject a custom linker or reach the store, so
//! we cannot bind the `wasm-continuity:substrate::yield` import an
//! instrumented actor expects onto a Girder-managed instance. Modifying
//! Girder is out of scope for this adapter (see the top-level `Do NOT`
//! constraints on this task), so this module runs preemption-enabled
//! actors on its own [`wasmtime::Engine`] + [`wasmtime::Store`]. Identity
//! (`ActorName`, [`workload_id_for_actor`]) is preserved so envelopes
//! produced here are shape-compatible with envelopes produced by the
//! cooperative path in [`crate::GirderContinuity::relocate_with_continuity`]
//! and can be fed into the same restore pipeline.
//!
//! # MVP scope
//!
//! * Core-module actors only. The `wasm-continuity-preemption-wasmtime`
//!   adapter is documented as core-module-only for the MVP; the
//!   component-model linker glue is deferred (a parallel agent tracks
//!   that follow-up — see the task description). Instrumented Girder
//!   *components* aren't supported by this supervisor yet.
//! * One `Store` per actor, rebuilt per-spawn. The supervisor keeps the
//!   store for as long as the actor is registered so linear memory
//!   persists across dispatches (matches actor semantics).
//! * External signal only. The supervisor does not itself watch for
//!   memory pressure, tenant quota, or wall-clock deadline — callers
//!   layer their own [`SubstrateYieldHandler`] on top by installing a
//!   different [`PreemptibleActorSupervisor::spawn`] handler.
//!
//! # Actor shape
//!
//! A "preemptible actor" here is a Wasm core module that exports a
//! nullary handle function (name configurable) that dispatches whatever
//! work the actor performs. The supervisor:
//!
//! * Instruments the module at spawn time via
//!   [`wasm_continuity_instrument::instrument`] (idempotent — an
//!   already-instrumented input passes through unchanged).
//! * Links the yield import with a per-actor context supplier so the
//!   emitted [`YieldPreemptionTrap`] carries the actor's workload id.
//! * On each [`ActorSlot::dispatch`], invokes the handle export via
//!   [`PreemptibleRunner`](wasm_continuity_preemption_wasmtime::PreemptibleRunner).
//!   A [`YieldDecision::RequestFreeze`] surfaces as a trap, becomes an
//!   envelope, and either terminates the dispatch
//!   ([`ResumePolicy::ReturnEnvelope`]) or re-invokes the same instance
//!   ([`ResumePolicy::ThawInPlace`]).
//!
//! # Coordination
//!
//! [`PreemptibleActorSupervisor::request_freeze`] is a synchronous API
//! that blocks up to `timeout` for the next envelope. It sets the actor's
//! atomic freeze flag (observed on the next yield by
//! [`FlagYieldHandler`]) and awaits a completion signal from an in-flight
//! [`ActorSlot::dispatch`]. Callers typically run `dispatch` on a
//! background thread via [`ActorSlot::dispatch_in_background`] and call
//! `request_freeze` from a supervisor thread.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use girder_core::ActorName;
use thiserror::Error;
use wasm_continuity::{
    ComponentIdentity, ContinuityEnvelope, EffectState, Generation, LogicalEncoding, LogicalState,
    WorkloadId,
};
use wasm_continuity_driver::{
    DriverError, FreezeHandle, FreezeRequest, Substrate, SubstrateYieldHandler, YieldDecision,
};
use wasm_continuity_fencing::FenceGuard;
use wasm_continuity_instrument::{instrument, InstrumentConfig, InstrumentError};
use wasm_continuity_preemption_wasmtime::{
    link_yield_handler_with_context, ResumePolicy, RunOutcome, TerminationCause,
};
use wasm_continuity_driver::YieldPreemptionTrap;
use wasmtime::{Caller, Config, Engine, Extern, Func, Instance, Linker, Module, Store, Val};

use crate::{synthetic_component, workload_id_for_actor};

// ---------------------------------------------------------------------------
// Public error
// ---------------------------------------------------------------------------

/// Errors returned by [`PreemptibleActorSupervisor`] and [`ActorSlot`].
#[derive(Debug, Error)]
pub enum SupervisorError {
    /// A wasmtime-side error (engine construction, module compile,
    /// instantiate, invoke) bubbled out.
    #[error("wasmtime error: {0}")]
    Wasmtime(String),
    /// Yield-injection instrumentation of the input module failed.
    #[error("instrumentation error: {0}")]
    Instrument(#[from] InstrumentError),
    /// Actor lookup failed — no actor with this name has been spawned on
    /// this supervisor.
    #[error("actor '{0}' not registered on this supervisor")]
    UnknownActor(String),
    /// Attempted to register an actor whose name already exists.
    #[error("actor '{0}' already registered")]
    Duplicate(String),
    /// The freeze pipeline itself returned an error
    /// ([`Substrate::begin_freeze`], `commit_fence`, or `abort_freeze`).
    #[error("driver error: {0}")]
    Driver(#[from] DriverError),
    /// [`PreemptibleActorSupervisor::request_freeze`] waited longer than
    /// the caller-supplied timeout without observing an envelope. Most
    /// commonly means no dispatch is in flight (nothing is executing to
    /// hit a yield) or the actor never reached a yield boundary before
    /// the deadline.
    #[error("no envelope produced within {0:?} — no dispatch in flight or no yield reached")]
    RequestTimeout(Duration),
    /// The guest trapped with something other than the yield-preemption
    /// trap during a dispatch. Carries the wasmtime error's Display.
    #[error("guest trap during dispatch: {0}")]
    GuestTrap(String),
}

// ---------------------------------------------------------------------------
// Store-data type carried by every preemptible actor's `Store<T>`.
// ---------------------------------------------------------------------------

/// The `T` in `Store<T>` for every preemptible actor this supervisor
/// runs. Exposes the actor's workload identifier to
/// [`link_yield_handler_with_context`] so the emitted
/// [`YieldPreemptionTrap`] carries the identity of the yielding actor.
///
/// Callers that want to carry additional per-actor state can hand
/// [`ActorSpawnConfig::user_data`] a value that will be attached to this
/// struct's `user` field, accessible via [`Self::user`] / [`Self::user_mut`].
pub struct SupervisedActorData<U = ()> {
    workload_id: String,
    user: U,
}

impl<U> SupervisedActorData<U> {
    /// The workload id this store's actor was spawned under, as the
    /// string form used by [`YieldPreemptionTrap::workload_id`].
    #[must_use]
    pub fn workload_id(&self) -> &str {
        &self.workload_id
    }

    /// Immutable borrow of the caller-supplied user data.
    #[must_use]
    pub fn user(&self) -> &U {
        &self.user
    }

    /// Mutable borrow of the caller-supplied user data.
    pub fn user_mut(&mut self) -> &mut U {
        &mut self.user
    }
}

// ---------------------------------------------------------------------------
// FlagYieldHandler — an atomic-flag-driven handler.
// ---------------------------------------------------------------------------

/// A [`SubstrateYieldHandler`] backed by a single [`AtomicBool`].
///
/// On the fast path (`Continue`) it is one atomic load. When the flag is
/// set — by [`PreemptibleActorSupervisor::request_freeze`] — the next
/// yield swaps the flag back to false and returns
/// [`YieldDecision::RequestFreeze`]. The swap serializes concurrent
/// yields so at most one preemption fires per external request.
///
/// Constructed internally by the supervisor; the caller obtains it via
/// [`ActorSlot::freeze_flag`] should they wish to raise the flag
/// directly rather than going through
/// [`PreemptibleActorSupervisor::request_freeze`] (which is the
/// documented supported surface — direct flag manipulation is a
/// lower-level tool).
#[derive(Debug)]
struct FlagYieldHandler {
    flag: Arc<AtomicBool>,
}

impl FlagYieldHandler {
    fn new(flag: Arc<AtomicBool>) -> Self {
        Self { flag }
    }
}

impl SubstrateYieldHandler for FlagYieldHandler {
    fn on_yield(&self) -> YieldDecision {
        if self.flag.swap(false, Ordering::AcqRel) {
            YieldDecision::RequestFreeze
        } else {
            YieldDecision::Continue
        }
    }
}

// ---------------------------------------------------------------------------
// Snapshot type — supplied by the caller at spawn time.
// ---------------------------------------------------------------------------

/// Snapshot closure supplied at spawn time. Called on every preemption
/// to produce the [`LogicalState`] bytes that ride in the envelope's
/// body. The default (see [`ActorSpawnConfig::default_snapshot`]) emits
/// an empty JSON-encoded body — enough for envelope integrity + audit
/// but insufficient for a full restore. Real workloads should supply a
/// snapshot closure that serializes their logical state.
///
/// The closure receives the `Store<T>` at the moment of the trap so it
/// can read linear memory, globals, or embedder-side state.
pub type SnapshotBytesFn<U> =
    Box<dyn FnMut(&mut Store<SupervisedActorData<U>>) -> Vec<u8> + Send + 'static>;

// ---------------------------------------------------------------------------
// ActorSpawnConfig — options for PreemptibleActorSupervisor::spawn.
// ---------------------------------------------------------------------------

/// Snapshot data plus fence handle collected by
/// [`PreemptibleActorSupervisor::request_freeze_deferred`]. Used by
/// coordinators (such as
/// [`crate::preempt`]'s peer in `wasm-continuity-graph-girder`) to
/// package N per-actor snapshots into one graph-level envelope, then
/// commit every fence atomically (or abort every fence atomically if
/// any collection failed).
///
/// The raw fields are what a coordinator needs to construct a
/// per-actor [`ContinuityEnvelope`] via
/// [`wasm_continuity::EnvelopeBody::new`] + `seal()` — identical in
/// shape to the envelope [`Substrate::begin_freeze`] would have sealed
/// itself. `fence_handle` is the single-use token the coordinator
/// hands to [`PreemptibleActorSupervisor::commit_deferred_freeze`]
/// (fence → `Fenced`) or
/// [`PreemptibleActorSupervisor::abort_deferred_freeze`] (fence →
/// `Active`) once the coordinator has decided the whole group's fate.
///
/// Individual (non-coordinator) callers should use
/// [`PreemptibleActorSupervisor::request_freeze`] instead — that path
/// produces a sealed envelope and commits the fence in one call.
#[derive(Debug)]
pub struct DeferredFreezeCapture {
    /// Deterministic workload id of the captured actor, matching
    /// [`workload_id_for_actor`].
    pub workload_id: WorkloadId,
    /// Generation the fence was `Active` at when the freeze started.
    /// Every downstream artifact (per-actor envelope, activated
    /// generation on the destination) is derived from this.
    pub source_generation: Generation,
    /// Component identity to stamp into the reconstructed envelope.
    /// Matches what [`ActorSlot::dispatch`] would have used.
    pub component_identity: ComponentIdentity,
    /// The guest-side snapshot bytes (via `ActorSpawnConfig::snapshot`).
    pub logical_state: LogicalState,
    /// In-flight or indeterminate effects the workload wanted carried
    /// across. Empty in the MVP — preempt-supervised actors have no
    /// resource-profile plumbing yet — but the field is present so a
    /// future extension does not break coordinator wire shape.
    pub effects: Vec<EffectState>,
    /// Single-use token gating the fence's `Quiescing → Fenced` or
    /// `Quiescing → Active` transition. Consumed by exactly one of
    /// [`PreemptibleActorSupervisor::commit_deferred_freeze`] or
    /// [`PreemptibleActorSupervisor::abort_deferred_freeze`].
    pub fence_handle: FreezeHandle,
}

/// Options for [`PreemptibleActorSupervisor::spawn`].
///
/// `handle_export` names the guest's dispatch entry point; the
/// supervisor invokes it via
/// [`PreemptibleRunner`](wasm_continuity_preemption_wasmtime::PreemptibleRunner).
/// The signature must
/// be nullary (no parameters, no return values) in the MVP — callers
/// that want to carry a message payload should stash the payload on
/// `user_data` and read it from inside the handle via a host import.
pub struct ActorSpawnConfig<U: 'static = ()> {
    /// Guest export the supervisor invokes per dispatch. Defaults to
    /// `"handle"`.
    pub handle_export: String,
    /// Payload attached to the store's `SupervisedActorData::user`
    /// field. Defaults to `()` when `U = ()`.
    pub user_data: U,
    /// Closure producing the [`LogicalState`] bytes at freeze time.
    /// Defaults to an empty JSON body (see [`Self::default_snapshot`]).
    pub snapshot: SnapshotBytesFn<U>,
    /// Extra [`Linker`] wiring the caller wants applied *after* the
    /// yield import is linked. Callers use this to bind their own host
    /// imports the guest depends on. Called at spawn time.
    pub extra_linker: Option<ExtraLinkerFn<U>>,
}

/// One-shot linker extension the caller can supply via
/// [`ActorSpawnConfig::extra_linker`]. Runs once, at spawn time, after
/// the supervisor has linked the yield import — so the caller's
/// closure can bind additional host imports the guest depends on
/// without competing with the yield import.
pub type ExtraLinkerFn<U> = Box<dyn FnOnce(&mut Linker<SupervisedActorData<U>>) + Send>;

impl<U: Default + Send + 'static> Default for ActorSpawnConfig<U>
where
    U: 'static,
{
    fn default() -> Self {
        Self {
            handle_export: "handle".to_string(),
            user_data: U::default(),
            snapshot: Self::default_snapshot(),
            extra_linker: None,
        }
    }
}

impl<U: Send + 'static> ActorSpawnConfig<U> {
    /// A snapshot closure that emits a small JSON marker. Enough for
    /// envelope integrity + audit; NOT enough for a real restore.
    #[must_use]
    pub fn default_snapshot() -> SnapshotBytesFn<U> {
        Box::new(|_store: &mut Store<SupervisedActorData<U>>| {
            br#"{"preempt":"snapshot"}"#.to_vec()
        })
    }
}

// ---------------------------------------------------------------------------
// PreemptibleActorSupervisor
// ---------------------------------------------------------------------------

/// Per-actor state the supervisor keeps for coordination between
/// [`ActorSlot::dispatch`] (which drives the guest) and
/// [`PreemptibleActorSupervisor::request_freeze`] (which signals from
/// outside).
///
/// `dispatch` locks `exec` for the duration of a run — the store is
/// `!Sync`, and only one dispatcher may hold it at a time. `request_freeze`
/// does NOT touch `exec`; it only flips `freeze_flag` (accessible via
/// `Arc<AtomicBool>`) and awaits an envelope through the
/// `envelope_waiters` channel list, so the flag can be raised even while
/// a dispatch is in flight.
pub struct ActorSlot {
    name: ActorName,
    workload_id: WorkloadId,
    /// Fence guarding this actor's continuity envelopes. `Substrate::begin_freeze`
    /// drives this from `Active → Quiescing`; the runner commits it (per
    /// [`ResumePolicy::ReturnEnvelope`]) or aborts it (per
    /// [`ResumePolicy::ThawInPlace`]).
    fence: FenceGuard,
    /// Set by [`PreemptibleActorSupervisor::request_freeze`], read + reset
    /// by [`FlagYieldHandler::on_yield`]. Held as `Arc<AtomicBool>` so
    /// the runner-side handler and the external request path share the
    /// same cell.
    freeze_flag: Arc<AtomicBool>,
    /// Channels the dispatch drains after each envelope is produced,
    /// waking every request_freeze awaiter with a clone of the envelope.
    envelope_waiters: Mutex<Vec<std::sync::mpsc::Sender<ContinuityEnvelope>>>,
    /// Channels the deferred-dispatch hand-off drains after each
    /// `begin_freeze` produces (envelope, handle). Used exclusively by
    /// [`PreemptibleActorSupervisor::request_freeze_deferred`] +
    /// [`ActorSlot::dispatch_deferred`] — the coordinator receives the
    /// (envelope, handle) pair, decides commit-or-abort, then calls
    /// [`PreemptibleActorSupervisor::commit_deferred_freeze`] or
    /// [`PreemptibleActorSupervisor::abort_deferred_freeze`] to release
    /// the fence. Kept separate from `envelope_waiters` so a single
    /// preemption is delivered to exactly one of the two APIs — the
    /// caller picks which shape they want by choosing which method
    /// they call, and dispatch picks which by choosing which method it
    /// invokes.
    deferred_waiters: Mutex<Vec<std::sync::mpsc::Sender<DeferredCaptureMsg>>>,
    /// Execution state guarded by a mutex — `Store<T>` is `!Sync`, and
    /// dispatch must hold it exclusively for the duration of a run.
    exec: Mutex<ActorExecInner>,
    substrate: Arc<Substrate>,
    component: ComponentIdentity,
}

/// Internal message carried by the [`ActorSlot::deferred_waiters`]
/// channel from `dispatch_deferred` to a coordinator awaiting a capture.
///
/// Not part of the public surface — coordinators consume a
/// [`DeferredFreezeCapture`] the supervisor builds from this on receipt.
struct DeferredCaptureMsg {
    envelope: ContinuityEnvelope,
    fence_handle: FreezeHandle,
}

struct ActorExecInner {
    /// Retained so the `Store` + `Instance` below outlive the module +
    /// linker they reference — wasmtime doesn't require this at the
    /// type level (they're `Arc`-shared internally) but keeping them
    /// alongside makes the ownership story readable.
    #[allow(dead_code)]
    engine: Engine,
    #[allow(dead_code)]
    module: Module,
    #[allow(dead_code)]
    linker: Linker<SupervisedActorDataErased>,
    store: Store<SupervisedActorDataErased>,
    #[allow(dead_code)]
    instance: Instance,
    handle_func: Func,
    snapshot: SnapshotBytesFn<()>,
}

// Erased user-data type: `ActorSlot` doesn't want to be generic over `U`
// because we need to store heterogeneous actors in one map. The
// supervisor threads `U = ()` through the linker plumbing internally; the
// public spawn API is generic over `U` and the config's `user_data` +
// `snapshot` closures are boxed. Extra caller-supplied user data flows
// through the `snapshot` closure's captures rather than through the
// erased store type.
type SupervisedActorDataErased = SupervisedActorData<()>;

impl std::fmt::Debug for ActorSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActorSlot")
            .field("name", &self.name)
            .field("workload_id", &self.workload_id)
            .field("fence_state", &self.fence.state())
            .field("freeze_flag", &self.freeze_flag.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl ActorSlot {
    /// This actor's stable identifier — matches the [`ActorName`] passed
    /// to [`PreemptibleActorSupervisor::spawn`].
    #[must_use]
    pub fn name(&self) -> &ActorName {
        &self.name
    }

    /// The workload id derived from [`workload_id_for_actor`]. Every
    /// envelope this actor produces carries the same id, so downstream
    /// callers can correlate envelopes with the actor's identity.
    #[must_use]
    pub fn workload_id(&self) -> WorkloadId {
        self.workload_id
    }

    /// Borrow the fence guard driving this actor's continuity envelopes.
    /// A caller that wants to reason about the source's authority state
    /// (Active / Quiescing / Fenced) reads it here.
    #[must_use]
    pub fn fence(&self) -> &FenceGuard {
        &self.fence
    }

    /// The shared atomic flag [`PreemptibleActorSupervisor::request_freeze`]
    /// flips. Exposed for callers that want to raise it directly
    /// (bypassing the wait-for-envelope loop of `request_freeze`).
    #[must_use]
    pub fn freeze_flag(&self) -> Arc<AtomicBool> {
        self.freeze_flag.clone()
    }

    /// Drive the actor's handle export with the caller's chosen
    /// [`ResumePolicy`]. Blocks the calling thread until the guest
    /// returns, the loop hits `max_preemptions`, or a non-yield trap
    /// propagates out.
    ///
    /// Each envelope produced by a preemption during this run is
    /// *streamed* — broadcast immediately to every waiter currently
    /// registered on this actor (see
    /// [`PreemptibleActorSupervisor::request_freeze`]) — rather than
    /// deferred to the end of the run. This is deliberately different
    /// from [`wasm_continuity_preemption_wasmtime::PreemptibleRunner::run`]'s
    /// "return envelopes at the end" shape: a `request_freeze` awaiter
    /// must be able to receive its envelope as soon as the freeze
    /// completes, not blocked waiting for the guest to finish under
    /// [`ResumePolicy::ThawInPlace`].
    ///
    /// # Semantics
    ///
    /// * [`ResumePolicy::ReturnEnvelope`]: on the first preemption trap
    ///   the freeze pipeline runs, `commit_fence` is called, the
    ///   envelope is broadcast + returned, and dispatch terminates with
    ///   [`TerminationCause::Preempted`]. Matches `PreemptibleRunner`'s
    ///   `ReturnEnvelope` behaviour verbatim.
    /// * [`ResumePolicy::ThawInPlace`]: on each preemption trap,
    ///   `abort_freeze` re-arms the fence, the envelope is broadcast,
    ///   and the loop re-invokes `handle_func`. Bounded by
    ///   `max_preemptions`; `None` means "no bound" (only appropriate
    ///   for guests that terminate naturally on some other signal).
    ///
    /// The freeze pipeline itself mirrors `PreemptibleRunner`'s inner
    /// loop step-for-step (`begin_freeze` → snapshot request build →
    /// `commit_fence` or `abort_freeze`) — we reimplement it here only
    /// so the "broadcast envelope" side-effect can fire *between*
    /// `begin_freeze` and the next iteration, which the runner's
    /// abstraction doesn't expose. The correctness argument is
    /// identical (see `PreemptibleRunner`'s crate-level docs).
    pub fn dispatch(
        &self,
        policy: ResumePolicy,
        max_preemptions: Option<usize>,
    ) -> Result<RunOutcome, SupervisorError> {
        let mut exec = self
            .exec
            .lock()
            .expect("preempt actor exec mutex poisoned");

        let workload_id = self.workload_id;
        let component = self.component.clone();
        let handle_func = exec.handle_func;

        let mut envelopes: Vec<ContinuityEnvelope> = Vec::new();
        let mut preemption_count: usize = 0;

        loop {
            let mut results: Vec<Val> = Vec::new();
            let call_result = handle_func.call(&mut exec.store, &[], &mut results);

            match call_result {
                Ok(()) => {
                    return Ok(RunOutcome {
                        value: Some(results),
                        envelopes,
                        cause: TerminationCause::NormalReturn,
                    });
                }
                Err(err) => {
                    if err.downcast_ref::<YieldPreemptionTrap>().is_none() {
                        // Non-yield trap — bubble up as a supervisor
                        // error. Do NOT emit a TerminationCause::Trap
                        // here because callers of dispatch() want a
                        // typed error for genuine guest crashes.
                        return Err(SupervisorError::GuestTrap(err.to_string()));
                    }

                    // Snapshot the workload's logical state via the
                    // caller-supplied closure.
                    let source_generation = active_generation(&self.fence).map_err(|e| {
                        SupervisorError::Driver(DriverError::FenceRejected(e))
                    })?;
                    // Split-borrow through a struct method so the
                    // borrow checker knows `snapshot` and `store` are
                    // disjoint fields of the same `&mut`.
                    let state_bytes = {
                        let ActorExecInner {
                            snapshot,
                            store,
                            ..
                        } = &mut *exec;
                        (snapshot)(store)
                    };
                    let request = FreezeRequest {
                        workload_id,
                        source_generation,
                        component: component.clone(),
                        logical_state: LogicalState::new(LogicalEncoding::Opaque, state_bytes),
                        resource_handles: Vec::new(),
                        effects: Vec::new(),
                        reason: Some(match policy {
                            ResumePolicy::ReturnEnvelope => {
                                "preempt: external request_freeze (return-envelope)".to_string()
                            }
                            ResumePolicy::ThawInPlace => {
                                "preempt: external request_freeze (thaw-in-place)".to_string()
                            }
                        }),
                    };

                    let (envelope, handle) =
                        self.substrate.begin_freeze(request, &self.fence)?;
                    preemption_count += 1;

                    // Broadcast IMMEDIATELY — a request_freeze caller
                    // awaiting an envelope must not have to wait for
                    // the guest to finish or a cap to hit.
                    self.broadcast_envelope(&envelope);
                    envelopes.push(envelope);

                    match policy {
                        ResumePolicy::ReturnEnvelope => {
                            self.substrate.commit_fence(handle, &self.fence)?;
                            return Ok(RunOutcome {
                                value: None,
                                envelopes,
                                cause: TerminationCause::Preempted,
                            });
                        }
                        ResumePolicy::ThawInPlace => {
                            self.substrate.abort_freeze(
                                handle,
                                &self.fence,
                                "thaw-in-place: external preempt request".to_string(),
                            )?;
                            if let Some(cap) = max_preemptions {
                                if preemption_count >= cap {
                                    return Ok(RunOutcome {
                                        value: None,
                                        envelopes,
                                        cause: TerminationCause::MaxPreemptionsReached {
                                            count: preemption_count,
                                        },
                                    });
                                }
                            }
                            // fall through to top of loop for the next
                            // `handle_func.call` iteration
                        }
                    }
                }
            }
        }
    }

    /// Broadcast `envelope` to every currently-registered
    /// [`PreemptibleActorSupervisor::request_freeze`] waiter, dropping
    /// waiters whose receivers have been dropped. Called from
    /// [`Self::dispatch`] on every preemption.
    fn broadcast_envelope(&self, envelope: &ContinuityEnvelope) {
        let mut waiters = self
            .envelope_waiters
            .lock()
            .expect("envelope_waiters mutex poisoned");
        // Deliver by draining: each envelope is delivered to AT MOST one
        // waiter, in FIFO order. This lets N back-to-back
        // `request_freeze` calls each receive its own distinct envelope
        // rather than every waiter seeing every envelope.
        while let Some(tx) = waiters.first() {
            match tx.send(envelope.clone()) {
                Ok(()) => {
                    waiters.remove(0);
                    return;
                }
                Err(_) => {
                    // Receiver dropped. Drop this waiter and try the
                    // next.
                    waiters.remove(0);
                }
            }
        }
    }

    /// Convenience: spin up a background thread that calls
    /// [`Self::dispatch`] with `policy` and return a [`JoinHandle`] the
    /// caller can join on. Panics inside the thread bubble up as a join
    /// error; the returned `Result` is the dispatch result.
    ///
    /// This is the natural pattern for the E2E test — kick off dispatch
    /// on a worker, call [`PreemptibleActorSupervisor::request_freeze`]
    /// from the main thread, join the worker to retrieve the run outcome.
    ///
    /// `max_preemptions` is the same parameter [`Self::dispatch`] takes;
    /// pass `None` for uncapped and `Some(n)` under
    /// [`ResumePolicy::ThawInPlace`] to guarantee termination.
    pub fn dispatch_in_background(
        self: &Arc<Self>,
        policy: ResumePolicy,
        max_preemptions: Option<usize>,
    ) -> JoinHandle<Result<RunOutcome, SupervisorError>> {
        let this = self.clone();
        thread::Builder::new()
            .name(format!("preempt-actor-{}", self.name))
            .spawn(move || this.dispatch(policy, max_preemptions))
            .expect("spawn background dispatch thread")
    }

    /// Coordinator-driven dispatch: runs the guest until the first
    /// preemption trap, calls [`Substrate::begin_freeze`] to produce
    /// `(envelope, handle)`, hands them off to a waiter registered by
    /// [`PreemptibleActorSupervisor::request_freeze_deferred`], and
    /// **terminates without committing or aborting the fence** — the
    /// coordinator is responsible for driving the fence to `Fenced`
    /// (commit) or back to `Active` (abort) via
    /// [`PreemptibleActorSupervisor::commit_deferred_freeze`] /
    /// [`PreemptibleActorSupervisor::abort_deferred_freeze`].
    ///
    /// This is the dispatch shape `PreemptibleGraphCoordinator` (in the
    /// `wasm-continuity-graph-girder` crate) uses to freeze N members
    /// atomically: each member's dispatch parks its
    /// freeze mid-commit so the coordinator can decide across all
    /// members before anyone's fence transitions terminally.
    ///
    /// # No waiter fallback
    ///
    /// If dispatch traps but no
    /// [`PreemptibleActorSupervisor::request_freeze_deferred`] awaiter
    /// is registered, dispatch degrades to [`ResumePolicy::ReturnEnvelope`]
    /// behaviour — commits the fence, terminates with
    /// [`TerminationCause::Preempted`]. This keeps a straggler
    /// deferred dispatch from leaving the fence stuck in `Quiescing`
    /// after a spontaneous flag set.
    ///
    /// # Termination cause
    ///
    /// Successful handoff returns [`TerminationCause::Preempted`] with
    /// the envelope in `RunOutcome::envelopes`. Normal guest return
    /// (unusual for a long-running actor) returns
    /// [`TerminationCause::NormalReturn`]. A non-yield trap returns
    /// [`SupervisorError::GuestTrap`].
    ///
    /// # Errors
    ///
    /// [`SupervisorError::Driver`] if `begin_freeze` or the fallback
    /// `commit_fence` fails; [`SupervisorError::GuestTrap`] on any
    /// non-yield guest trap.
    pub fn dispatch_deferred(
        &self,
        _max_preemptions: Option<usize>,
    ) -> Result<RunOutcome, SupervisorError> {
        let mut exec = self
            .exec
            .lock()
            .expect("preempt actor exec mutex poisoned");

        let workload_id = self.workload_id;
        let component = self.component.clone();
        let handle_func = exec.handle_func;

        // Deferred dispatch runs exactly ONE guest invocation and
        // returns on any outcome (normal return, non-yield trap,
        // yield trap → deferred handoff). There is no loop — the
        // handoff terminates dispatch so the coordinator can drive
        // the fence terminally.
        let envelopes: Vec<ContinuityEnvelope> = Vec::new();
        let mut results: Vec<Val> = Vec::new();
        let call_result = handle_func.call(&mut exec.store, &[], &mut results);

        match call_result {
            Ok(()) => Ok(RunOutcome {
                value: Some(results),
                envelopes,
                cause: TerminationCause::NormalReturn,
            }),
            Err(err) => {
                if err.downcast_ref::<YieldPreemptionTrap>().is_none() {
                    return Err(SupervisorError::GuestTrap(err.to_string()));
                }

                let source_generation = active_generation(&self.fence)
                    .map_err(|e| SupervisorError::Driver(DriverError::FenceRejected(e)))?;
                let state_bytes = {
                    let ActorExecInner {
                        snapshot,
                        store,
                        ..
                    } = &mut *exec;
                    (snapshot)(store)
                };
                let request = FreezeRequest {
                    workload_id,
                    source_generation,
                    component: component.clone(),
                    logical_state: LogicalState::new(LogicalEncoding::Opaque, state_bytes),
                    resource_handles: Vec::new(),
                    effects: Vec::new(),
                    reason: Some("preempt: coordinator-deferred external request".to_string()),
                };

                let (envelope, handle) = self.substrate.begin_freeze(request, &self.fence)?;

                let mut envelopes = envelopes;
                match self.hand_off_deferred(envelope.clone(), handle) {
                    Ok(()) => {
                        envelopes.push(envelope);
                        Ok(RunOutcome {
                            value: None,
                            envelopes,
                            cause: TerminationCause::Preempted,
                        })
                    }
                    Err(boxed) => {
                        // No waiter — fall back to committing (like
                        // ReturnEnvelope) so the fence doesn't get
                        // stuck in `Quiescing`. This handles the
                        // "coordinator raced dispatch and no waiter
                        // was registered before the flag was raised"
                        // defensive case.
                        let (env, returned_handle) = *boxed;
                        self.substrate.commit_fence(returned_handle, &self.fence)?;
                        envelopes.push(env);
                        Ok(RunOutcome {
                            value: None,
                            envelopes,
                            cause: TerminationCause::Preempted,
                        })
                    }
                }
            }
        }
    }

    /// Convenience: spin up a background thread that calls
    /// [`Self::dispatch_deferred`] and return a [`JoinHandle`].
    /// Symmetric to [`Self::dispatch_in_background`] — used by
    /// coordinator flows that need the deferred hand-off shape.
    pub fn dispatch_deferred_in_background(
        self: &Arc<Self>,
        max_preemptions: Option<usize>,
    ) -> JoinHandle<Result<RunOutcome, SupervisorError>> {
        let this = self.clone();
        thread::Builder::new()
            .name(format!("preempt-actor-deferred-{}", self.name))
            .spawn(move || this.dispatch_deferred(max_preemptions))
            .expect("spawn background deferred-dispatch thread")
    }

    /// Hand a `(envelope, handle)` capture off to the first registered
    /// deferred waiter, dropping stale waiters whose receivers were
    /// dropped. Returns `Ok(())` on successful handoff; returns
    /// `Err(Box<(envelope, handle)>)` if no live waiter exists — the
    /// caller is then responsible for committing or aborting the fence
    /// itself so it doesn't stall in `Quiescing`. Boxed so the error
    /// variant stays small (the combined tuple is ~344 bytes).
    ///
    /// Delivery is one-to-one FIFO (like [`Self::broadcast_envelope`]):
    /// N back-to-back deferred captures reach N distinct waiters, and
    /// a preemption that occurs with no waiter registered surfaces as
    /// the boxed-tuple fallback path.
    fn hand_off_deferred(
        &self,
        envelope: ContinuityEnvelope,
        handle: FreezeHandle,
    ) -> Result<(), Box<(ContinuityEnvelope, FreezeHandle)>> {
        let mut waiters = self
            .deferred_waiters
            .lock()
            .expect("deferred_waiters mutex poisoned");
        let mut current_handle = Some(handle);
        while !waiters.is_empty() {
            let handle = current_handle
                .take()
                .expect("hand_off_deferred loop invariant: handle present");
            let tx = waiters.remove(0);
            let msg = DeferredCaptureMsg {
                envelope: envelope.clone(),
                fence_handle: handle,
            };
            match tx.send(msg) {
                Ok(()) => return Ok(()),
                Err(std::sync::mpsc::SendError(returned)) => {
                    current_handle = Some(returned.fence_handle);
                }
            }
        }
        // No live waiter accepted the capture.
        Err(Box::new((
            envelope,
            current_handle.expect("hand_off_deferred: handle preserved through failure path"),
        )))
    }
}

/// Adapter-owned supervisor for preemption-enabled actors.
///
/// A supervisor owns a single [`wasmtime::Engine`] (with epoch
/// interruption *off* — the ONLY preemption is the injected yield trap)
/// and a substrate handle. Each [`spawn`](Self::spawn) instruments the
/// caller's wasm, builds a fresh `Store<T>`, links the yield import with
/// per-actor identity, instantiates, and registers the actor under a
/// stable [`ActorName`].
///
/// Dispatch is driven per-actor via [`ActorSlot::dispatch`] (or its
/// background convenience). External preemption is driven via
/// [`Self::request_freeze`].
pub struct PreemptibleActorSupervisor {
    engine: Engine,
    substrate: Arc<Substrate>,
    actors: Mutex<HashMap<ActorName, Arc<ActorSlot>>>,
}

impl PreemptibleActorSupervisor {
    /// Build a supervisor over a shared [`Substrate`]. Constructs its
    /// own [`wasmtime::Engine`] with epoch interruption disabled — every
    /// preemption observed in a spawned actor is caused by the injected
    /// yield trap.
    ///
    /// # Errors
    ///
    /// Returns [`SupervisorError::Wasmtime`] if the underlying wasmtime
    /// engine fails to construct (extremely rare — configuration is
    /// static).
    pub fn new(substrate: Arc<Substrate>) -> Result<Self, SupervisorError> {
        let mut config = Config::new();
        config.epoch_interruption(false);
        let engine = Engine::new(&config).map_err(|e| SupervisorError::Wasmtime(e.to_string()))?;
        Ok(Self {
            engine,
            substrate,
            actors: Mutex::new(HashMap::new()),
        })
    }

    /// The wasmtime engine backing every supervised actor. Exposed for
    /// tests + advanced integrations that want to compile a
    /// [`wasmtime::Module`] against the same engine before handing it to
    /// this supervisor.
    #[must_use]
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Spawn a preemption-enabled actor.
    ///
    /// `wasm` is the guest's raw wasm bytes; the supervisor calls
    /// [`instrument`] on them (idempotent — an already-instrumented input
    /// passes through unchanged) before compiling the module. `config`
    /// names the handle export and supplies the snapshot closure the
    /// runner invokes at freeze time.
    ///
    /// # Errors
    ///
    /// * [`SupervisorError::Duplicate`] — an actor with `name` already
    ///   registered on this supervisor.
    /// * [`SupervisorError::Instrument`] — the yield-injection pass
    ///   rejected the input.
    /// * [`SupervisorError::Wasmtime`] — module compile / linker /
    ///   instantiate failed, or the handle export doesn't exist on the
    ///   instantiated module.
    pub fn spawn(
        &self,
        name: ActorName,
        wasm: &[u8],
        config: ActorSpawnConfig<()>,
    ) -> Result<Arc<ActorSlot>, SupervisorError> {
        self.spawn_inner(name, wasm, config, Generation::new(1), None)
    }

    /// Spawn a preemption-enabled actor pre-hydrated from a continuity
    /// envelope.
    ///
    /// Identical to [`Self::spawn`] except:
    ///
    /// * The actor's [`FenceGuard`] starts at
    ///   `envelope.body.source_generation.next()` — the destination
    ///   activated generation, matching how [`Substrate::restore`]
    ///   advances generations across a cross-substrate handoff (§5.3).
    /// * The linker binds an `env::init_bytes(ptr: i32, len: i32) -> i32`
    ///   host import that copies the envelope's
    ///   `body.logical_state.bytes` into the guest's linear memory. The
    ///   guest calls this once at startup (typically from a `(start)`
    ///   function) to rehydrate its state. The bytes are consumable
    ///   exactly once — a second call returns `-1`.
    ///
    /// The bound `env::init_bytes` host import runs BEFORE
    /// [`ActorSpawnConfig::extra_linker`], so a caller-supplied
    /// `extra_linker` that also binds `env::init_bytes` will collide at
    /// linker registration time. Callers using this API must not
    /// re-bind `env::init_bytes` in their own `extra_linker` closure.
    ///
    /// This is the reverse-direction bridge to
    /// [`envelope_to_spawn_init_args`](crate::envelope_to_spawn_init_args):
    /// the cooperative path pulls raw bytes out of an envelope for
    /// [`girder_core::SpawnSpec::init_args`]; this path pulls raw
    /// bytes out of an envelope for a preempt-supervised guest's
    /// `env::init_bytes` host import. Both let a destination guest
    /// rehydrate from the source's frozen state.
    ///
    /// # Errors
    ///
    /// Same as [`Self::spawn`], plus:
    ///
    /// * [`SupervisorError::Driver`] wrapping
    ///   [`DriverError::GenerationOverflow`] if the envelope's
    ///   `source_generation` is at the counter maximum.
    pub fn spawn_from_envelope(
        &self,
        name: ActorName,
        wasm: &[u8],
        envelope: &ContinuityEnvelope,
        config: ActorSpawnConfig<()>,
    ) -> Result<Arc<ActorSlot>, SupervisorError> {
        let activated_generation = envelope.body.source_generation.next().ok_or(
            SupervisorError::Driver(DriverError::GenerationOverflow(
                envelope.body.source_generation,
            )),
        )?;
        let init_bytes = envelope.body.logical_state.bytes.clone();
        self.spawn_inner(name, wasm, config, activated_generation, Some(init_bytes))
    }

    /// Shared implementation of [`Self::spawn`] and
    /// [`Self::spawn_from_envelope`]. `initial_generation` is the
    /// fence's starting generation. `init_bytes = Some(v)` binds the
    /// `env::init_bytes` host import handing `v` to the guest on
    /// first-call.
    #[allow(clippy::too_many_lines)] // duplicate-check + instrument +
    // link-yield + optional init_bytes wiring + extra_linker + store +
    // instantiate + slot registration is one coherent unit; splitting
    // further just spreads the state across helpers without value.
    fn spawn_inner(
        &self,
        name: ActorName,
        wasm: &[u8],
        config: ActorSpawnConfig<()>,
        initial_generation: Generation,
        init_bytes: Option<Vec<u8>>,
    ) -> Result<Arc<ActorSlot>, SupervisorError> {
        {
            let actors = self.actors.lock().expect("actors mutex poisoned");
            if actors.contains_key(&name) {
                return Err(SupervisorError::Duplicate(name.0.clone()));
            }
        }

        let instrumented = instrument(wasm, &InstrumentConfig::default())?;
        let module = Module::from_binary(&self.engine, &instrumented)
            .map_err(|e| SupervisorError::Wasmtime(e.to_string()))?;

        let workload_id = workload_id_for_actor(&name);
        let fence = FenceGuard::new(workload_id, initial_generation);
        let freeze_flag = Arc::new(AtomicBool::new(false));

        let handler: Arc<dyn SubstrateYieldHandler> =
            Arc::new(FlagYieldHandler::new(freeze_flag.clone()));

        let mut linker: Linker<SupervisedActorDataErased> = Linker::new(&self.engine);
        link_yield_handler_with_context(
            &mut linker,
            handler,
            |caller: &mut Caller<'_, SupervisedActorDataErased>| {
                Some(caller.data().workload_id().to_string())
            },
        )
        .map_err(|e| SupervisorError::Wasmtime(e.to_string()))?;

        if let Some(bytes) = init_bytes {
            // One-shot init-bytes hand-off. Bound BEFORE extra_linker so
            // caller closures can layer their own imports on top; a
            // caller re-binding `env::init_bytes` will collide here and
            // fail spawn — documented on `spawn_from_envelope`.
            let slot: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(Some(bytes)));
            let slot_for_closure = slot.clone();
            linker
                .func_wrap(
                    "env",
                    "init_bytes",
                    move |mut caller: Caller<'_, SupervisedActorDataErased>,
                          ptr: i32,
                          len: i32|
                          -> i32 {
                        // Take the bytes on first call — return -1 on
                        // subsequent calls so the guest can detect the
                        // "already consumed" case.
                        let mut guard = slot_for_closure
                            .lock()
                            .expect("init_bytes slot mutex poisoned");
                        let Some(bytes) = guard.take() else {
                            return -1;
                        };
                        drop(guard);
                        if ptr < 0 || len <= 0 {
                            return -1;
                        }
                        let Some(Extern::Memory(mem)) = caller.get_export("mem") else {
                            return -1;
                        };
                        let write_ptr = usize::try_from(ptr).unwrap_or(usize::MAX);
                        let write_len = usize::try_from(len).unwrap_or(0);
                        let n = bytes.len().min(write_len);
                        if mem.write(&mut caller, write_ptr, &bytes[..n]).is_err() {
                            return -1;
                        }
                        i32::try_from(n).unwrap_or(i32::MAX)
                    },
                )
                .map_err(|e| SupervisorError::Wasmtime(e.to_string()))?;
        }

        if let Some(extra) = config.extra_linker {
            (extra)(&mut linker);
        }

        let store_data = SupervisedActorData {
            workload_id: workload_id.to_string(),
            user: config.user_data,
        };
        let mut store = Store::new(&self.engine, store_data);
        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| SupervisorError::Wasmtime(e.to_string()))?;

        let handle_func = instance
            .get_func(&mut store, &config.handle_export)
            .ok_or_else(|| {
                SupervisorError::Wasmtime(format!(
                    "handle export '{}' not found on actor '{}'",
                    config.handle_export, name
                ))
            })?;

        let exec = ActorExecInner {
            engine: self.engine.clone(),
            module,
            linker,
            store,
            instance,
            handle_func,
            snapshot: config.snapshot,
        };

        let slot = Arc::new(ActorSlot {
            name: name.clone(),
            workload_id,
            fence,
            freeze_flag,
            envelope_waiters: Mutex::new(Vec::new()),
            deferred_waiters: Mutex::new(Vec::new()),
            exec: Mutex::new(exec),
            substrate: self.substrate.clone(),
            component: synthetic_component(&name),
        });

        self.actors
            .lock()
            .expect("actors mutex poisoned")
            .insert(name, slot.clone());
        Ok(slot)
    }

    /// Look up an actor by name.
    #[must_use]
    pub fn actor(&self, name: &ActorName) -> Option<Arc<ActorSlot>> {
        self.actors
            .lock()
            .expect("actors mutex poisoned")
            .get(name)
            .cloned()
    }

    /// External preemption: ask the actor named `name` to freeze at its
    /// next yield safe point. Blocks up to `timeout` for the envelope
    /// produced by the freeze pipeline; returns it verbatim.
    ///
    /// Contract:
    ///
    /// * An in-flight dispatch of `name` must exist (typically via
    ///   [`ActorSlot::dispatch_in_background`]) or the guest never
    ///   reaches a yield and the wait times out.
    /// * The dispatch's [`ResumePolicy`] determines whether the actor
    ///   continues after freeze (`ThawInPlace`) or the dispatch
    ///   terminates (`ReturnEnvelope`). This method reports only the
    ///   envelope; the dispatch's [`RunOutcome`] surfaces via the
    ///   dispatcher's return.
    ///
    /// # Errors
    ///
    /// * [`SupervisorError::UnknownActor`] — no actor with this name.
    /// * [`SupervisorError::RequestTimeout`] — the wait deadline elapsed
    ///   before any envelope arrived.
    pub fn request_freeze(
        &self,
        name: &ActorName,
        timeout: Duration,
    ) -> Result<ContinuityEnvelope, SupervisorError> {
        let slot = self
            .actor(name)
            .ok_or_else(|| SupervisorError::UnknownActor(name.0.clone()))?;

        let (tx, rx) = std::sync::mpsc::channel::<ContinuityEnvelope>();
        {
            let mut waiters = slot
                .envelope_waiters
                .lock()
                .expect("envelope_waiters mutex poisoned");
            waiters.push(tx);
        }

        // Now raise the flag — the receiver is registered so the first
        // envelope produced after this point reaches us.
        slot.freeze_flag.store(true, Ordering::Release);

        rx.recv_timeout(timeout)
            .map_err(|_| SupervisorError::RequestTimeout(timeout))
    }

    /// Coordinator-mode preemption: ask the actor named `name` to
    /// freeze at its next yield safe point, but DEFER the fence
    /// commit/abort until the coordinator has decided the whole
    /// group's fate.
    ///
    /// Contract:
    ///
    /// * An in-flight [`ActorSlot::dispatch_deferred`] of `name` must
    ///   exist. `dispatch_deferred` is the coordinator's counterpart
    ///   to `dispatch(ResumePolicy::ReturnEnvelope)`: on trap it calls
    ///   `begin_freeze`, hands the resulting envelope + handle to
    ///   `request_freeze_deferred`, and terminates without touching
    ///   the fence.
    /// * The returned [`DeferredFreezeCapture::fence_handle`] MUST be
    ///   spent by exactly one of
    ///   [`Self::commit_deferred_freeze`] (fence → `Fenced`) or
    ///   [`Self::abort_deferred_freeze`] (fence → `Active`), otherwise
    ///   the fence remains `Quiescing` and mutations against this
    ///   workload will refuse forever.
    ///
    /// # Errors
    ///
    /// * [`SupervisorError::UnknownActor`] — no actor with this name.
    /// * [`SupervisorError::RequestTimeout`] — the deadline elapsed
    ///   before dispatch handed off a capture (no in-flight
    ///   `dispatch_deferred`, or the guest never reached a yield).
    pub fn request_freeze_deferred(
        &self,
        name: &ActorName,
        timeout: Duration,
    ) -> Result<DeferredFreezeCapture, SupervisorError> {
        let slot = self
            .actor(name)
            .ok_or_else(|| SupervisorError::UnknownActor(name.0.clone()))?;

        let (tx, rx) = std::sync::mpsc::channel::<DeferredCaptureMsg>();
        {
            let mut waiters = slot
                .deferred_waiters
                .lock()
                .expect("deferred_waiters mutex poisoned");
            waiters.push(tx);
        }
        slot.freeze_flag.store(true, Ordering::Release);

        let msg = rx
            .recv_timeout(timeout)
            .map_err(|_| SupervisorError::RequestTimeout(timeout))?;

        let DeferredCaptureMsg {
            envelope,
            fence_handle,
        } = msg;
        Ok(DeferredFreezeCapture {
            workload_id: envelope.body.workload_id,
            source_generation: envelope.body.source_generation,
            component_identity: envelope.body.component.clone(),
            logical_state: envelope.body.logical_state.clone(),
            effects: envelope.body.effect_state.clone(),
            fence_handle,
        })
    }

    /// Commit a fence held in `Quiescing` by a prior
    /// [`Self::request_freeze_deferred`] call. Transitions the fence
    /// `Quiescing → Fenced` — after this call the source releases
    /// authority permanently for the captured generation.
    ///
    /// # Errors
    ///
    /// * [`SupervisorError::UnknownActor`] — the actor has been dropped
    ///   from the supervisor between capture and commit.
    /// * [`SupervisorError::Driver`] — fence rejected the transition
    ///   (workload id mismatch, wrong state, wrong generation) or the
    ///   substrate's own audit path failed.
    pub fn commit_deferred_freeze(
        &self,
        name: &ActorName,
        handle: FreezeHandle,
    ) -> Result<(), SupervisorError> {
        let slot = self
            .actor(name)
            .ok_or_else(|| SupervisorError::UnknownActor(name.0.clone()))?;
        self.substrate.commit_fence(handle, &slot.fence)?;
        Ok(())
    }

    /// Abort a fence held in `Quiescing` by a prior
    /// [`Self::request_freeze_deferred`] call. Transitions the fence
    /// `Quiescing → Active` — after this call the source can resume
    /// serving mutations at the same generation.
    ///
    /// # Errors
    ///
    /// Same conditions as [`Self::commit_deferred_freeze`].
    pub fn abort_deferred_freeze(
        &self,
        name: &ActorName,
        handle: FreezeHandle,
        reason: String,
    ) -> Result<(), SupervisorError> {
        let slot = self
            .actor(name)
            .ok_or_else(|| SupervisorError::UnknownActor(name.0.clone()))?;
        self.substrate.abort_freeze(handle, &slot.fence, reason)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn active_generation(
    fence: &FenceGuard,
) -> Result<Generation, wasm_continuity_fencing::FenceError> {
    match fence.state() {
        wasm_continuity_fencing::FenceState::Active { generation } => Ok(generation),
        other => Err(wasm_continuity_fencing::FenceError::InvalidTransition {
            from: other,
            to: "preempt: dispatch (expected Active fence)",
        }),
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::ProfileRegistry;

    fn make_substrate() -> Arc<Substrate> {
        Arc::new(Substrate::new(ProfileRegistry::new()))
    }

    // A tiny bounded guest: increments a counter 200 times and returns.
    // Instrumented → yields fire at every function entry, but with the
    // FlagYieldHandler default (flag not set) the handler always says
    // Continue.
    const BOUNDED_WAT: &str = r#"
        (module
          (memory (export "mem") 1)
          (func (export "handle")
            (local $i i32)
            (local.set $i (i32.const 200))
            (loop $again
              (i32.store
                (i32.const 0)
                (i32.add (i32.load (i32.const 0)) (i32.const 1)))
              (local.set $i (i32.sub (local.get $i) (i32.const 1)))
              (br_if $again (i32.gt_s (local.get $i) (i32.const 0))))))
    "#;

    #[test]
    fn spawn_and_dispatch_returns_normally_without_preemption() {
        let substrate = make_substrate();
        let sup = PreemptibleActorSupervisor::new(substrate).expect("supervisor");

        let wasm = wat::parse_str(BOUNDED_WAT).expect("wat");
        let slot = sup
            .spawn(
                ActorName::new("bounded"),
                &wasm,
                ActorSpawnConfig::<()>::default(),
            )
            .expect("spawn");

        let outcome = slot
            .dispatch(ResumePolicy::ReturnEnvelope, None)
            .expect("dispatch");
        assert!(matches!(outcome.cause, TerminationCause::NormalReturn));
        assert!(outcome.envelopes.is_empty());
    }

    #[test]
    fn duplicate_spawn_is_rejected() {
        let substrate = make_substrate();
        let sup = PreemptibleActorSupervisor::new(substrate).expect("supervisor");
        let wasm = wat::parse_str(BOUNDED_WAT).expect("wat");
        sup.spawn(
            ActorName::new("dupe"),
            &wasm,
            ActorSpawnConfig::<()>::default(),
        )
        .expect("first spawn");
        let err = sup
            .spawn(
                ActorName::new("dupe"),
                &wasm,
                ActorSpawnConfig::<()>::default(),
            )
            .expect_err("duplicate must reject");
        match err {
            SupervisorError::Duplicate(name) => assert_eq!(name, "dupe"),
            other => panic!("expected Duplicate, got {other:?}"),
        }
    }

    #[test]
    fn request_freeze_on_unknown_actor_errors() {
        let substrate = make_substrate();
        let sup = PreemptibleActorSupervisor::new(substrate).expect("supervisor");
        let err = sup
            .request_freeze(&ActorName::new("nope"), Duration::from_millis(50))
            .expect_err("unknown actor");
        match err {
            SupervisorError::UnknownActor(name) => assert_eq!(name, "nope"),
            other => panic!("expected UnknownActor, got {other:?}"),
        }
    }

    #[test]
    fn request_freeze_times_out_when_no_dispatch_in_flight() {
        let substrate = make_substrate();
        let sup = PreemptibleActorSupervisor::new(substrate).expect("supervisor");
        let wasm = wat::parse_str(BOUNDED_WAT).expect("wat");
        sup.spawn(
            ActorName::new("idle"),
            &wasm,
            ActorSpawnConfig::<()>::default(),
        )
        .expect("spawn");
        let err = sup
            .request_freeze(&ActorName::new("idle"), Duration::from_millis(50))
            .expect_err("must time out");
        match err {
            SupervisorError::RequestTimeout(d) => assert_eq!(d, Duration::from_millis(50)),
            other => panic!("expected RequestTimeout, got {other:?}"),
        }
    }

    #[test]
    fn flag_yield_handler_returns_request_freeze_once_per_set() {
        let flag = Arc::new(AtomicBool::new(false));
        let h = FlagYieldHandler::new(flag.clone());
        assert_eq!(h.on_yield(), YieldDecision::Continue);
        flag.store(true, Ordering::Release);
        assert_eq!(h.on_yield(), YieldDecision::RequestFreeze);
        // After firing once, subsequent yields are Continue.
        assert_eq!(h.on_yield(), YieldDecision::Continue);
    }
}
