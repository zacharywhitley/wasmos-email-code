//! `RuntimeInstance` — per-component call-time state.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains:
//!   - `SharedAsyncTaskTable` — per-Runtime async-task table shared
//!     across every RuntimeInstance the runtime produces (§15.7
//!     option A alias)
//!   - `AsyncTaskGuard` — RAII guard that ends the in-flight task
//!     on scope exit
//!   - `pub struct RuntimeInstance` — the per-component call-time
//!     state produced by `Runtime::instantiate` (public API —
//!     re-exported at crate root)
//!   - `pub type WakeSink` — attach-a-callback surface for async
//!     wake events
//!   - `impl Debug for RuntimeInstance`
//!   - `impl RuntimeInstance` — the ~2650-line call-time API
//!     (call_export, call_export_no_auto_post_return, various
//!     future/waitable-set/stream host-side APIs, resource-drop-
//!     observer surface, task-return / wake wiring, delegate
//!     projection, etc.)
//!
//! Every method the rest of the crate calls is `pub(crate)`. The
//! `RuntimeInstance` struct's own fields are all `pub(crate)` so
//! sibling modules can construct / project instances during
//! bind-time / trampoline synthesis.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::{ComponentValue, ResourceHandle};
use wasmcm_host_api::{FuncHandle, HostEngine, MemoryHandle, ModuleHandle, Value};
use wasmcm_ir::{Component, FuncType, ResourceId, TypeIdx};
use wasmcm_resources::{InstanceOwner, ResourceError};

use crate::{
    nospin, reentrancy, waitable_event, AsyncTaskTable, ExportBinding, ExportBindingKind,
    FutureHandle, HostCallbackDispatch, HostProviderId, ImportSatisfaction, ImportSource,
    ImportedResourceDropObserver, InstanceResources, PendingPostReturn, PreemptClass,
    ResolvedCanonOpts, RuntimeCoreInstance, RuntimeError, StreamHandle, StreamTable,
    WaitableSetError, WaitableSetHandle,
};

mod dispatch;

/// §15.7 (option A): per-Runtime async-task table shared across every
/// [`RuntimeInstance`] the runtime produces — outer + nested alike.
///
/// M12c is single-task-per-runtime by design, so a shared table doesn't
/// need per-instance task-id namespacing. The sharing is load-bearing
/// because wit-bindgen 0.60's outer-with-shim composition synthesizes
/// the `[task-return]` trampoline against the OUTER instance at
/// instantiate time, then routes `call_export` through the NESTED
/// instance's dispatch loop — before this alias, the guest wrote to the
/// outer's table while the loop read from the nested's, and every M12c
/// end-to-end test silently missed. See
/// `docs/m12c-call-export-async-lift.md` §15.7.
pub(crate) type SharedAsyncTaskTable = Arc<nospin::Mutex<AsyncTaskTable>>;

/// RAII guard that ends the in-flight task on scope exit. Held by
/// [`RuntimeInstance::call_export_async_core`] so every `?` error
/// path and the callback-cap timeout still cycles the task id, which
/// keeps the next lift's `begin_task` from tripping its single-task
/// debug_assert and prevents `tasks` from leaking entries.
pub(crate) struct AsyncTaskGuard {
    pub(crate) table: SharedAsyncTaskTable,
}

impl Drop for AsyncTaskGuard {
    fn drop(&mut self) {
        self.table.lock().end_task();
    }
}

/// Per-component runtime state produced by [`Runtime::instantiate`].
pub struct RuntimeInstance {
    /// The parsed component, held live so the recursive type-walker
    /// in [`crate::marshal`] can chase `TypeIdx` references at call
    /// time. `Arc` because callers may want to keep a handle for
    /// their own introspection.
    pub(crate) component: Arc<Component>,
    /// Compiled core modules keyed by [`wasmcm_ir::CoreModuleIdx`].
    #[allow(dead_code)]
    pub(crate) modules: Vec<ModuleHandle>,
    /// Instantiated core instances keyed by
    /// [`wasmcm_ir::CoreInstanceIdx`].
    #[allow(dead_code)]
    pub(crate) core_instances: Vec<RuntimeCoreInstance>,
    /// Name → resolved canon-lift export.
    pub(crate) exports: BTreeMap<String, ExportBinding>,
    /// M5 post-return debt tracker. `Some` iff a
    /// [`Self::call_export_no_auto_post_return`] invocation is
    /// outstanding — i.e. its post-return has not yet fired via
    /// [`Self::consume_result_and_post_return`].
    ///
    /// The default [`Self::call_export`] path never leaves debt: it
    /// invokes post-return automatically as part of the same call.
    pub(crate) post_return_debt: Option<PendingPostReturn>,
    /// Cumulative count of post-return invocations across this
    /// instance's lifetime. Exposed via
    /// [`Self::post_return_invocation_count`] so tests can assert on
    /// the invocation actually happening without needing a spy on the
    /// guest side.
    pub(crate) post_return_invocation_count: usize,
    /// M6 identity of this instance in the parent [`Runtime`]'s
    /// space. Stamped on every entry in [`Self::resources`] at mint
    /// time, so any ownership-checked access
    /// ([`Self::drop_resource`], [`Self::begin_borrow`],
    /// [`Self::transfer_own_to`]) can reject a cross-instance action
    /// with a clean [`ResourceError::WrongOwner`].
    ///
    /// Kept as a plain field alongside the shared registry (which also
    /// caches the owner internally) so the cross-instance transfer
    /// path can read both sides' identities without acquiring either
    /// mutex.
    pub(crate) owner: InstanceOwner,
    /// Per-instance resource-side context — the (potentially
    /// parent-shared) [`SharedResourceRegistry`] paired with this
    /// instance's own [`TypeIdx`] → [`ResourceId`] map. See
    /// [`InstanceResources`] for the sharing / isolation split and
    /// [`CanonResourceRegistry`] for the registry's lock discipline.
    pub(crate) resources: InstanceResources,
    /// §15.7 (option A): the runtime-scoped async-task table. Clone
    /// of [`Runtime::async_task`] threaded through the composition
    /// path so every RuntimeInstance in a runtime — outer + nested —
    /// sees the SAME table. Trampolines (`task.return`, `context.*`,
    /// `backpressure.*`) capture their own Arc clone at synthesis
    /// time; the accessor methods below lock this handle instead of
    /// the resources registry.
    pub(crate) async_task: SharedAsyncTaskTable,
    /// M6 destructor cache: for every defined resource whose
    /// `(resource (rep i32) (dtor F))` declares a destructor, we
    /// stash the resolved [`FuncHandle`] once at instantiate time.
    /// [`Self::drop_resource`] consults this map and invokes the
    /// dtor with the entry's rep BEFORE reclaiming the slot. Empty
    /// when no defined resource in the component declares a `dtor`.
    pub(crate) resource_dtors: BTreeMap<ResourceId, FuncHandle>,
    /// M7: the per-import satisfactions recorded at instantiate time.
    /// Empty when the component declared no component-level imports.
    /// See [`ImportSatisfaction`] for what each row carries.
    pub(crate) import_satisfactions: Vec<ImportSatisfaction>,
    /// M7: nested-component instances materialised from
    /// [`Component::component_instances`] in wire order — one entry
    /// per `ComponentInstance::Instantiate`. Empty for a leaf
    /// component with no nested-component instantiations. Delegate
    /// export bindings (see [`ExportBindingKind::Delegate`]) look up
    /// their target instance here.
    pub(crate) nested_instances: Vec<RuntimeInstance>,
    /// M10 R1: how many of this instance's canon-lift exports carry a
    /// compiled [`GeneratedAdapter::Compiled`] binding. Populated once
    /// at instantiate time; equals the number of `Local` bindings
    /// whose `(FuncType, opts)` shape the R1 generator + host engine
    /// accepted.
    ///
    /// Tests use this to assert the generator/wiring path is active
    /// without instrumenting the interior of `bind_local_export`.
    pub(crate) adapter_generated_count: usize,
    /// M10 R1: cumulative count of [`Self::call_export`] invocations
    /// whose target export was a `Local` binding with a compiled
    /// adapter present. Since the R1 follow-through landed the actual
    /// dispatch wiring ([`wasmcm_host_api::ExternBinding::CoreFunc`]),
    /// this counter now bumps in lockstep with [`Self::adapter_used_count`]
    /// for every eligible call. The two-counter split is preserved so
    /// a future round routing some shapes back through the interpreter
    /// (for policy reasons — trap-observing, breakpoints, etc.) can
    /// re-introduce a "would-have-used" ratio without churning the
    /// observability contract.
    pub(crate) adapter_available_call_count: usize,
    /// M10 R1: cumulative count of [`Self::call_export`] invocations
    /// that actually dispatched through the generated adapter. Bumps
    /// alongside [`Self::adapter_available_call_count`] now that the
    /// wiring uses [`wasmcm_host_api::ExternBinding::CoreFunc`] to
    /// bind the target func directly into the adapter's import slot
    /// (no host-callback round trip).
    pub(crate) adapter_used_count: usize,
    /// M10 R3 (ADR-007): cumulative count of [`Self::call_export`]
    /// invocations where a compiled adapter existed AND the
    /// precompiled marshal plan short-circuited past the adapter
    /// frame (calling `core_func` directly instead of `adapter_func`).
    /// Bumps alongside [`Self::adapter_available_call_count`], and is
    /// disjoint from [`Self::adapter_used_count`] — the two together
    /// account for every "adapter was compiled" call.
    ///
    /// This is R3's honest observability wire: for the plan-covered
    /// arms, the adapter frame contributes nothing on top of a direct
    /// core-func call, so R3 skips it. See ADR-007 §Consequences.
    pub(crate) adapter_bypassed_by_plan_count: usize,
    /// M12e-beta.2: wake sink for auto-signalling waitable sets when
    /// futures / streams / subtasks change state. `None` when no
    /// scheduler has been attached. The closure is invoked from
    /// [`Self::future_resolve`] / [`Self::stream_write_host`] /
    /// [`Self::stream_drop_writer`] for every set the affected
    /// waitable has been joined into. Callers wire it to
    /// [`AsyncScheduler::signal_set_ready`] at attach time; see the
    /// module doc for the wiring pattern.
    ///
    /// Uses an `Arc<dyn Fn(...)>` rather than a `Box<dyn FnMut(...)>`
    /// so the closure can capture an `Arc<Mutex<AsyncScheduler>>` and
    /// interior-mutably signal without needing `&mut self` on the
    /// runtime instance.
    pub(crate) wake_sink: Option<WakeSink>,
    /// Tier-B / M12e-alpha: per-instance wake queue keyed by waitable-
    /// set handle. Populated by [`Self::fire_wake_on_sets`] alongside
    /// any external [`Self::wake_sink`] dispatch; drained by
    /// [`Self::call_export_async_core`]'s callback loop when it
    /// interprets a `CALLBACK_CODE_WAIT` / `_POLL` return from the
    /// guest. Lets the runtime service the guest's waitable-set.wait
    /// requests locally without needing an external scheduler on the
    /// stack — the shortcut path in the M12c holdout doc's follow-up
    /// discussion.
    pub(crate) wake_queue: Arc<nospin::Mutex<BTreeMap<u32, VecDeque<(u32, u32, u32)>>>>,
    /// ADR-015 INV-1: clone of the parent [`Runtime`]'s
    /// [`reentrancy::ReentrancyGuard`]. Consulted from
    /// [`Self::call_export_core`] on entry (see the `try_enter` call
    /// there). Cloning gives a per-instance handle that shares the
    /// same runtime-scoped set — Gap C coverage depends on the set
    /// being shared, so a nested [`RuntimeInstance`] materialised by
    /// [`Runtime::instantiate_with_ref_imports`] receives the same
    /// [`Arc`]-backed guard as its outer.
    pub(crate) reentrancy: reentrancy::ReentrancyGuard,
}

/// M12e-beta.2 wake-sink closure type. Fired on every waitable-state
/// change with `(set_handle, ordinal, payload)`. `ordinal` is one of
/// the [`waitable_event`] codes (FUTURE_READ / STREAM_READ /
/// SUBTASK_RETURNED); `payload` is the wire-level waitable handle
/// (reader end for futures/streams) so the guest's `waitable-set.wait`
/// resume can name which specific waitable fired.
pub type WakeSink = Arc<dyn Fn(u32, u32, u32) + Send + Sync + 'static>;

impl core::fmt::Debug for RuntimeInstance {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RuntimeInstance")
            .field("owner", &self.owner)
            .field("export_count", &self.exports.len())
            .field("core_instances", &self.core_instances.len())
            .field("nested_instances", &self.nested_instances.len())
            .field("post_return_invocation_count", &self.post_return_invocation_count)
            .field("adapter_generated_count", &self.adapter_generated_count)
            .field("adapter_used_count", &self.adapter_used_count)
            .field("wake_sink_attached", &self.wake_sink.is_some())
            .finish()
    }
}

impl RuntimeInstance {
    /// The names of every export we successfully bound at
    /// instantiation time.
    #[must_use]
    pub fn export_names(&self) -> Vec<&str> {
        self.exports.keys().map(String::as_str).collect()
    }

    /// D-009 (elena-wasm) pre-empt export list. Walks the export
    /// table and returns every name classified as
    /// [`PreemptClass::Preempt`] by
    /// [`PreemptClass::for_export_name`] — today that is any name
    /// beginning with the byte prefix `"cancel-"`.
    ///
    /// The classification is a pure function of the export name so a
    /// mis-spelled preempt method (`cancelfoo`, `Cancel-foo`, or
    /// `foo-cancel-x`) does NOT appear in this list — it gets the
    /// classic Gap-A / Gap-C rejection at dispatch time rather than
    /// silently receiving preempt semantics. That is the "verifiable
    /// at boot" property D-009 relies on for the prefix-only shape.
    ///
    /// Exposed so tests + runtime introspection tools can enumerate
    /// the preempt surface without having to grep exports themselves.
    /// The list is computed each call (cheap: it is one linear pass
    /// over the export map).
    #[must_use]
    pub fn preempt_export_names(&self) -> Vec<&str> {
        self.exports
            .keys()
            .filter(|name| PreemptClass::for_export_name(name) == PreemptClass::Preempt)
            .map(String::as_str)
            .collect()
    }

    /// D-009 audit accessor: how many times a preempt call bypassed
    /// the MAY_ENTER guard on the shared runtime-scoped
    /// [`reentrancy::ReentrancyGuard`] since the parent runtime was
    /// created. Monotonic — every instance in the same runtime sees
    /// the same counter (they share the guard via `Arc`).
    ///
    /// Operators can poll this to observe the `cancel-*` fast path
    /// firing; tests use it to assert that a preempt call actually
    /// took the bypass branch (versus falling through the normal
    /// insert path when the outer owner was not already active).
    #[must_use]
    pub fn preempt_bypass_count(&self) -> usize {
        self.reentrancy.bypass_count()
    }

    /// Holdout-3 probe: look up an inline-core-instance func export by
    /// name and return its [`FuncHandle`], if any.
    ///
    /// The runtime's normal invocation path is
    /// [`Self::call_export`] / [`Self::call_scalar_export`], which
    /// consume component-level exports.  The canon-lower trampoline
    /// synthesized by the runtime's internal `synthesize_canon_lower_func`
    /// helper lives one level below that — it's a core-func handle bound
    /// into the bag-of-exports side of an internal inline core-instance
    /// variant.  For tests that want to invoke that handle end-to-end
    /// without building a full component-level lift on top, this probe
    /// walks every inline instance and returns the first matching entry.
    #[must_use]
    pub fn inline_core_func_handle_for_probe(&self, name: &str) -> Option<FuncHandle> {
        for ci in &self.core_instances {
            if let RuntimeCoreInstance::Inline(inline) = ci {
                if let Some(h) = inline.funcs.get(name) {
                    return Some(*h);
                }
            }
        }
        None
    }

    /// ADR-0026 (wasmos) §F.6e step 4a — walk this instance's core
    /// instances and return the first [`MemoryHandle`] whose export
    /// name matches `name`.
    ///
    /// Enables a caller (embedder) to source a real workload memory
    /// handle to pass into
    /// [`Runtime`]'s `wasmcm_host_provider_attach_memory` companion
    /// export so a memory-mode host-provider can lift/lower
    /// aggregate params/results through the workload's own linear
    /// memory + `cabi_realloc`. Without this accessor, the only
    /// available `u64`s are stub sentinels the runtime would
    /// dispatch against — non-functional for anything beyond a
    /// scalar-flat callback.
    ///
    /// The walk covers both [`RuntimeCoreInstance`] flavours:
    /// - `Engine(InstanceHandle)` rows delegate to
    ///   [`HostEngine::instance_export_memory`] against the host
    ///   engine (may issue a host round-trip on some adapters).
    /// - `Inline(InlineCoreInstance)` rows consult the
    ///   already-resolved `mems: BTreeMap<String, MemoryHandle>`
    ///   map directly.
    ///
    /// Returns `Ok(None)` if no core instance exports a memory of
    /// this name (typical for a workload with only a "cabi" module
    /// that doesn't re-export the primary memory under a lookup
    /// name — passing the wrong name is a caller bug, not an
    /// engine error).
    ///
    /// # Errors
    ///
    /// Propagates any [`wasmcm_host_api::Error`] the engine surfaces
    /// on the `Engine` branch (typically only for stale handles).
    pub fn find_core_export_memory<E: HostEngine>(
        &self,
        engine: &E,
        name: &str,
    ) -> Result<Option<MemoryHandle>, wasmcm_host_api::Error> {
        for ci in &self.core_instances {
            match ci {
                RuntimeCoreInstance::Engine(inst) => {
                    if let Some(m) = engine.instance_export_memory(*inst, name)? {
                        return Ok(Some(m));
                    }
                }
                RuntimeCoreInstance::Inline(inline) => {
                    if let Some(m) = inline.mems.get(name).copied() {
                        return Ok(Some(m));
                    }
                }
            }
        }
        Ok(None)
    }

    /// ADR-0026 (wasmos) §F.6e step 4a — walk this instance's core
    /// instances and return the first [`FuncHandle`] whose export
    /// name matches `name`.
    ///
    /// Companion to [`Self::find_core_export_memory`]; used to
    /// source the workload's `cabi_realloc` handle for a
    /// `wasmcm_host_provider_attach_memory` call.
    ///
    /// The walk covers both [`RuntimeCoreInstance`] flavours,
    /// mirroring [`Self::find_core_export_memory`].
    ///
    /// Returns `Ok(None)` if no core instance exports a func of
    /// this name.
    ///
    /// # Errors
    ///
    /// Propagates any [`wasmcm_host_api::Error`] the engine surfaces
    /// on the `Engine` branch.
    pub fn find_core_export_func<E: HostEngine>(
        &self,
        engine: &E,
        name: &str,
    ) -> Result<Option<FuncHandle>, wasmcm_host_api::Error> {
        for ci in &self.core_instances {
            match ci {
                RuntimeCoreInstance::Engine(inst) => {
                    if let Some(f) = engine.instance_export_func(*inst, name)? {
                        return Ok(Some(f));
                    }
                }
                RuntimeCoreInstance::Inline(inline) => {
                    if let Some(f) = inline.funcs.get(name).copied() {
                        return Ok(Some(f));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Test-only probe returning a reference to the nested
    /// component-instance at ordinal `idx` (into this instance's
    /// [`Self::nested_instances`] vector, populated in wire order by
    /// [`Component::component_instances`]).
    ///
    /// The main runtime dispatch path never needs this — every
    /// nested export the outer re-exports is bound via
    /// [`ExportBinding`] and reached through the outer's own
    /// `call_export` surface. But regression tests for
    /// composition-time behaviour (in particular the m12c-follow-up
    /// parent-registry-adoption fix in
    /// [`build_resource_id_index`]'s parent arm) need to observe
    /// per-nested state that the outer's public API does not
    /// project — e.g. the nested's own
    /// [`InstanceResources::type_idx_to_id`] mapping through
    /// [`Self::resource_live_count`]. Follows the same "test-only
    /// probe" precedent as
    /// [`Self::inline_core_func_handle_for_probe`].
    #[must_use]
    pub fn nested_instance_for_probe(&self, idx: usize) -> Option<&RuntimeInstance> {
        self.nested_instances.get(idx)
    }

    /// How many times any export's `post-return` opt has fired on
    /// this instance since it was created. Tests use this to assert
    /// that a lift with a `(post-return F)` opt actually invokes
    /// `F` without needing to instrument the guest.
    #[must_use]
    pub const fn post_return_invocation_count(&self) -> usize {
        self.post_return_invocation_count
    }

    /// The currently-outstanding post-return debt, if any. Only
    /// populated by the manual-mode entry point
    /// (`call_export_no_auto_post_return` — scaffolded but not
    /// exposed at M5). The automatic [`Self::call_export`] path
    /// clears debt inline, so this is `None` after every successful
    /// call.
    #[must_use]
    pub const fn pending_post_return(&self) -> Option<&PendingPostReturn> {
        self.post_return_debt.as_ref()
    }

    /// This instance's [`InstanceOwner`] ordinal. Stable for the
    /// lifetime of the instance; each [`Runtime::instantiate_with_imports`]
    /// call mints a fresh one.  Exposed so ADR-015 tests can drive the
    /// runtime-scoped MAY_ENTER guard against a known identity.
    #[must_use]
    pub const fn owner(&self) -> InstanceOwner {
        self.owner
    }

    /// Trap-recovery: force-release this instance's entry on the
    /// runtime-scoped MAY_ENTER guard.
    ///
    /// [`Self::call_export`] and its manual-mode sibling acquire an
    /// [`reentrancy::EntryTicket`] whose RAII `Drop` clears the entry
    /// on any normal or `?`-propagated return. On
    /// `wasm32-unknown-unknown` guest targets a wasm trap or Rust
    /// panic (both lower to `unreachable`) unwinds the wasm stack
    /// WITHOUT running Rust destructors, so a call interrupted by
    /// such a trap leaves `self.owner` in the guard's active set
    /// forever — every subsequent `call_export` on this instance then
    /// fails with [`RuntimeError::ReentryIntoInstance`].
    ///
    /// This method is the escape hatch for a recovery caller that
    /// observed the trap (typically a JS-side `try/catch` on the
    /// promising-wrapped export, since that boundary sees rejected
    /// promises the wasm stack cannot). Returns `true` iff a stale
    /// entry was actually removed.
    ///
    /// # When NOT to call this
    ///
    /// Never call this while a legitimate `call_export` is JSPI-parked
    /// — see [`reentrancy::ReentrancyGuard::force_release_stale`] for
    /// the discipline. Callers who cannot distinguish parked-from-
    /// trapped stacks should not invoke this method.
    pub fn force_release_reentry_entry_for_recovery(&self) -> bool {
        self.reentrancy.force_release_stale(self.owner)
    }

    /// Wall 11: look up an [`ExportBindingKind::ImportedFunc`] binding
    /// by name and return its resolved [`FuncHandle`] plus the
    /// component-level func type. `None` if the export doesn't exist
    /// or is not an ImportedFunc binding.
    ///
    /// Crate-private because the callable it exposes has no
    /// canonical-ABI lift/lower shell — feeding it directly to
    /// arbitrary hosts would bypass every marshalling seam. The
    /// runtime-internal canon-lower target walker consumes it under a
    /// scalar-only signature discipline enforced by the calling code.
    ///
    /// Wall 7 followup: the live call sites now go through
    /// [`Self::imported_func_handle_and_opts`] which additionally
    /// returns the outer canon-lift's opts (needed to bridge the
    /// LIFT/LOWER retptr direction with the lift-to-lower adapter).
    /// This method is retained for callers that only need the raw
    /// handle + func_ty pair — none exist today, hence the
    /// `#[allow(dead_code)]`, but the accessor is kept as part of the
    /// documented crate surface for downstream integration tests /
    /// future sandwich-only callers that don't require the opts.
    #[allow(dead_code)]
    pub(crate) fn imported_func_handle(&self, name: &str) -> Option<(FuncHandle, FuncType)> {
        match &self.exports.get(name)?.kind {
            ExportBindingKind::ImportedFunc(b) => Some((b.handle, b.func_ty.clone())),
            _ => None,
        }
    }

    /// Wall 7 (lift-to-lower adapter): companion to
    /// [`Self::imported_func_handle`] that also returns the outer's
    /// canon-lift opts — captured on the shim's
    /// [`ImportedFuncBinding`] at instantiate time (see
    /// [`RefImportSource::Func::canon_opts`]) when the outer's
    /// canon-lift resolved cleanly. `None` on the outer opts side means
    /// the outer's fixture didn't materialise a callable core func (M4
    /// Wall-5 shape) — the adapter walker refuses cleanly in that
    /// case and the sandwich (scalar-only) path stays open.
    ///
    /// Crate-private for the same reason
    /// [`Self::imported_func_handle`] is: the returned handle has no
    /// canonical-ABI shell; the runtime-internal canon-lower target
    /// walker consumes it under the wall-6 shape check + wall-7
    /// adapter-synth discipline.
    pub(crate) fn imported_func_handle_and_opts(
        &self,
        name: &str,
    ) -> Option<(FuncHandle, FuncType, Option<ResolvedCanonOpts>)> {
        match &self.exports.get(name)?.kind {
            ExportBindingKind::ImportedFunc(b) => Some((
                b.handle,
                b.func_ty.clone(),
                b.local.as_ref().map(|l| l.canon_opts),
            )),
            _ => None,
        }
    }

    /// The parsed component this instance was built from.
    #[must_use]
    pub fn component(&self) -> &Component {
        &self.component
    }

    /// M7: how many component-level imports were satisfied when this
    /// instance was built. Zero for a top-level component with no
    /// imports; positive when
    /// [`Runtime::instantiate_with_imports`] populated the diary.
    #[must_use]
    pub fn satisfied_import_count(&self) -> usize {
        self.import_satisfactions.len()
    }

    /// M10 R1: how many of this instance's canon-lift exports were
    /// bound with a compiled adapter module. Populated once at
    /// instantiate time; equals the number of `Local` bindings the
    /// R1 generator + host engine accepted end-to-end. Tests use this
    /// to assert the generator path is exercised for a given fixture
    /// without instrumenting bind_local_export directly.
    #[must_use]
    pub const fn adapter_generated_count(&self) -> usize {
        self.adapter_generated_count
    }

    /// M10 R1: cumulative count of [`Self::call_export`] invocations
    /// whose target export was a `Local` binding with a compiled
    /// adapter available. Bumped even though the call currently falls
    /// through to the interpreter — see the field docstring for the
    /// R1-vs-R2 semantics.
    #[must_use]
    pub const fn adapter_available_call_count(&self) -> usize {
        self.adapter_available_call_count
    }

    /// M10 R1: cumulative count of [`Self::call_export`] invocations
    /// that dispatched through the generated adapter path. Zero until
    /// the follow-up round wires import targets; kept in the API so
    /// downstream callers can pin the observability contract now.
    #[must_use]
    pub const fn adapter_used_count(&self) -> usize {
        self.adapter_used_count
    }

    /// M10 R3 (ADR-007): cumulative count of [`Self::call_export`]
    /// invocations where a compiled adapter existed AND the precompiled
    /// marshal plan short-circuited past the adapter frame. See the
    /// field docstring on [`Self::adapter_bypassed_by_plan_count`].
    ///
    /// For the R3 covered surface (scalar / record / tuple / enum /
    /// flags / own / borrow) this counter should equal
    /// [`Self::adapter_available_call_count`]; for memory-mode
    /// fallback or the plan-disabled bench mode, it stays zero and
    /// [`Self::adapter_used_count`] carries the traffic instead.
    #[must_use]
    pub const fn adapter_bypassed_by_plan_count(&self) -> usize {
        self.adapter_bypassed_by_plan_count
    }

    /// M7: the wire names of every component-level import that was
    /// satisfied at instantiate time, in wire order.
    #[must_use]
    pub fn satisfied_import_names(&self) -> Vec<&str> {
        self.import_satisfactions
            .iter()
            .map(|r| r.name.as_str())
            .collect()
    }

    /// Wall 2: for the named component-level import, return the
    /// [`HostProviderId`] the caller supplied via
    /// [`ImportedInstance::HostCallback`] — or `None` when the name
    /// is not declared, when it was satisfied via
    /// [`ImportedInstance::Instance`] instead, or when this
    /// [`RuntimeInstance`] was built through the no-imports
    /// [`Runtime::instantiate`] entry point.
    ///
    /// Consumed by hosts that own the provider id-space (e.g. the
    /// wasmcm-runtime-guest side that assigns per-provider handles)
    /// to trace a satisfied import back to their registration; tests
    /// use it to assert the callback flavour actually took hold
    /// without instrumenting the runtime's internal diary shape.
    #[must_use]
    pub fn satisfied_import_provider_id(&self, name: &str) -> Option<HostProviderId> {
        for row in &self.import_satisfactions {
            if row.name == name {
                if let ImportSource::HostCallback { provider_id, .. } = &row.source {
                    return Some(*provider_id);
                }
            }
        }
        None
    }

    /// Wall 2: look up the dispatcher closure the caller supplied for
    /// a [`ImportedInstance::HostCallback`]-satisfied import.
    ///
    /// Returns `None` when the name is not declared or was satisfied
    /// through [`ImportedInstance::Instance`] instead. Exposed so a
    /// canon-lower ⇒ callback dispatch path (deferred beyond Wall 2)
    /// can reach the closure by name at call time; tests exercise it
    /// directly to prove the Arc-clone made it into the diary.
    #[must_use]
    pub fn host_callback_dispatch(&self, name: &str) -> Option<HostCallbackDispatch> {
        for row in &self.import_satisfactions {
            if row.name == name {
                if let ImportSource::HostCallback { dispatch, .. } = &row.source {
                    return Some(alloc::sync::Arc::clone(dispatch));
                }
            }
        }
        None
    }

    /// Number of currently-live handles in the resource table backing
    /// the resource identified by `type_idx`.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] if `type_idx` does not
    /// name a component-defined resource type.
    pub fn resource_live_count(&self, type_idx: TypeIdx) -> Result<usize, RuntimeError> {
        let id = self.resources.resource_id(type_idx)?;
        let reg = self.resources.registry.lock();
        Ok(reg.live_count(id))
    }

    // ------------------------------------------------------------------
    // nm3 (F2 landing) — imported-resource-drop observer surface.
    //
    // The F2-era bridge in @wasmos/runtime-guest-bridge captures every
    // per-plugin `[resource-drop]<res>` fn the wasi-polyfill exposes
    // into a structured `dropDispatchers` map. The runtime's
    // canon-resource-drop trampoline
    // (`synthesize_resource_drop_trampoline`) never called back to the
    // host on a successful drop, so those dispatchers had nowhere to
    // fire from. This surface closes the loop:
    //
    //   1. Callers register an observer per (component-instance,
    //      resource type). The `Arc<dyn Fn(ResourceHandle)>` shape
    //      keeps the Rust-native API narrow; the FFI in
    //      `wasmcm-runtime-guest` wraps a callback-id from the host
    //      into that shape.
    //   2. Every future drop of a handle for that resource fires the
    //      observer with the reclaimed handle — after the drop
    //      succeeds, and with the shared-registry lock released so
    //      the observer can safely re-enter the runtime.
    //   3. Both the strict `Ok` arm and the Wall-15
    //      `SlotOutOfBounds` no-op arm are counted as "effective"
    //      drops (the guest is done with the handle). The rejection
    //      arms — StaleHandle / OutstandingBorrows / WrongOwner —
    //      trap on the drop itself; the observer never fires there.
    //
    // Observer lifetime: an observer replaced by a later
    // `set_imported_resource_drop_observer` call is dropped when the
    // last live reference (the map entry) is released. An observer's
    // panic will unwind the drop trampoline like any other trampoline
    // panic — best kept to fire-and-forget bridge notifications.
    // ------------------------------------------------------------------

    /// Register a `(handle)`-taking observer for drops of the
    /// resource identified by `type_idx`. Returns the previously-
    /// registered observer for the same resource, if any, so a
    /// caller stacking hooks can chain the prior observer manually.
    ///
    /// The observer fires from the canon-resource-drop trampoline
    /// after a successful drop (or the Wall-15 `SlotOutOfBounds`
    /// spec-defined no-op). It runs with the shared resource
    /// registry lock released, so an observer that inspects
    /// [`Self::resource_live_count`] or drops a different resource
    /// does not deadlock.
    ///
    /// This is the runtime-side half of the nm3 (F2 landing) closing
    /// the loop between the Rust drop trampoline and the JS-side
    /// `dropDispatchers` scaffold. Callers driving the runtime from a
    /// host FFI (`wasmcm-runtime-guest`) wrap a host-side callback id
    /// in an [`ImportedResourceDropObserver`] closure and pass it
    /// here; callers using this crate directly hand in any
    /// `Arc<dyn Fn(ResourceHandle) + Send + Sync>` they want.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] if `type_idx` does not
    /// name a resource type known to THIS instance.
    pub fn set_imported_resource_drop_observer(
        &self,
        type_idx: TypeIdx,
        cb: ImportedResourceDropObserver,
    ) -> Result<Option<ImportedResourceDropObserver>, RuntimeError> {
        let id = self.resources.resource_id(type_idx)?;
        Ok(self.set_imported_resource_drop_observer_by_id(id, cb))
    }

    /// Lower-level variant of [`Self::set_imported_resource_drop_observer`]
    /// keyed directly by [`ResourceId`]. Useful for callers that
    /// already resolved the resource identity (composition-time
    /// tooling; runtime-internal wiring).
    ///
    /// Returns the previously-registered observer for the same
    /// resource, if any.
    pub fn set_imported_resource_drop_observer_by_id(
        &self,
        id: ResourceId,
        cb: ImportedResourceDropObserver,
    ) -> Option<ImportedResourceDropObserver> {
        let mut map = self.resources.imported_drop_observers.lock();
        map.insert(id, cb)
    }

    /// Unregister any observer for the resource identified by
    /// `type_idx`. Returns the removed observer, if one was
    /// registered.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] if `type_idx` does not
    /// name a resource type known to THIS instance.
    pub fn remove_imported_resource_drop_observer(
        &self,
        type_idx: TypeIdx,
    ) -> Result<Option<ImportedResourceDropObserver>, RuntimeError> {
        let id = self.resources.resource_id(type_idx)?;
        Ok(self.remove_imported_resource_drop_observer_by_id(id))
    }

    /// [`ResourceId`]-keyed variant of
    /// [`Self::remove_imported_resource_drop_observer`].
    pub fn remove_imported_resource_drop_observer_by_id(
        &self,
        id: ResourceId,
    ) -> Option<ImportedResourceDropObserver> {
        let mut map = self.resources.imported_drop_observers.lock();
        map.remove(&id)
    }

    /// How many resources currently have a registered
    /// imported-resource-drop observer. Exposed for tests + audit;
    /// bumps monotonically as observers register and decrements as
    /// they unregister.
    #[must_use]
    pub fn imported_drop_observer_count(&self) -> usize {
        self.resources.imported_drop_observers.lock().len()
    }

    // ------------------------------------------------------------------
    // M12a — error-context host-facing surface.
    //
    // These three methods mirror `canon error-context.{new,debug-
    // message,drop}` at the host boundary.  They are the counterpart
    // to the guest-side trampolines synthesised by
    // `Runtime::synthesize_error_context_*_trampoline`; both routes
    // land on the same per-instance `ErrorContextTable` so host and
    // guest calls interleave over one identity space.
    // ------------------------------------------------------------------

    /// Register a fresh error-context handle whose debug-message
    /// payload is `msg`, returning the guest-visible handle.
    ///
    /// Handles are `u32` slot indices — the canon spec prescribes no
    /// generation-tracking for error-context, so a stale reuse is
    /// distinguishable only by the slot-vacant check inside
    /// [`Self::error_context_debug_message`] / [`Self::drop_error_context`].
    pub fn new_error_context(&mut self, msg: String) -> u32 {
        let mut reg = self.resources.registry.lock();
        reg.error_contexts.insert(Some(msg))
    }

    /// Read the debug-message payload for `handle`.  Returns an empty
    /// string if the slot exists but was minted by a canon-side
    /// `error-context.new` whose guest-memory payload lift is deferred
    /// to the M12a.2 follow-up.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::Unsupported`] with a "out of range" or "already
    /// dropped" detail if `handle` does not name a live slot.
    pub fn error_context_debug_message(&self, handle: u32) -> Result<String, RuntimeError> {
        let reg = self.resources.registry.lock();
        reg.error_contexts.debug_message(handle)
    }

    /// Drop the slot at `handle`, releasing its payload and enqueuing
    /// the index for later reuse.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::Unsupported`] on an out-of-range or
    /// already-dropped handle.
    pub fn drop_error_context(&mut self, handle: u32) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.error_contexts.drop_handle(handle)
    }

    /// Number of currently-live error-context handles.  Used by the
    /// M12a smoke tests to assert insert / drop round-trip
    /// arithmetic.
    #[must_use]
    pub fn error_context_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.error_contexts.live_count()
    }

    // ---------------------------------------------------------------
    // M12b — Futures tier A: public host API
    //
    // The resolve-then-read invariant is the tier-A entry point: the
    // host mints a pair of handles via [`Self::future_new_pair`],
    // resolves the payload via [`Self::future_resolve`], then the
    // guest reads (or, in tier A where guest-side reads trap on the
    // memory copy, the host takes via [`Self::future_take_ready`]).
    // [`Self::future_drop_reader`] / [`Self::future_drop_writer`]
    // release the ends. [`Self::future_live_count`] introspects the
    // handle table for tests + observability.
    // ---------------------------------------------------------------

    /// Allocate a fresh `future<T>` slot and return the packed
    /// `(readable, writable)` [`FutureHandle`] pair. `ty` is
    /// captured verbatim on the slot; tier A does not validate that
    /// it names a resolved `future<_>` type — the trampoline arms
    /// treat the ty as opaque metadata.
    #[must_use]
    pub fn future_new_pair(&mut self, ty: TypeIdx) -> (FutureHandle, FutureHandle) {
        let mut reg = self.resources.registry.lock();
        let (r, w) = reg.futures.allocate(ty);
        (FutureHandle::new(r), FutureHandle::new(w))
    }

    /// Land a `future.write` from the host side: install `value` on
    /// the slot referenced by `writer`. Tier A is single-shot; a
    /// second call on the same slot returns
    /// [`RuntimeError::Unsupported`] with an `AlreadyResolved`
    /// diagnostic.
    ///
    /// **M12e-beta.2 wake-side subscription.** On success, every
    /// waitable-set the reader end of this future is joined to is
    /// notified via the [`WakeSink`] attached with
    /// [`Self::set_wake_sink`]. A guest fiber parked on
    /// `waitable-set.wait` for such a set is auto-woken; the caller
    /// no longer has to invoke `AsyncScheduler::signal_set_ready`
    /// separately.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    /// - Already-resolved slot → `Unsupported(AlreadyResolved)`.
    pub fn future_resolve(
        &mut self,
        writer: FutureHandle,
        value: ComponentValue,
    ) -> Result<(), RuntimeError> {
        // Compute the reader-end handle from the writer bits so we can
        // look up sets subscribed via `waitable.join(reader, set)`.
        // FutureTable packs low-bit=is_writer; readable = writer & !1.
        let reader_handle = writer.as_u32() & !1;
        let subscribed_sets = {
            let mut reg = self.resources.registry.lock();
            reg.futures
                .write(writer.as_u32(), value)
                .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_resolve: {e}")))?;
            reg.waitable_sets.sets_for(reader_handle)
        };
        self.fire_wake_on_sets(&subscribed_sets, waitable_event::FUTURE_READ as u32, reader_handle);
        Ok(())
    }

    /// M12e-beta.2: attach a wake sink to this instance. The closure
    /// is invoked whenever a future / stream / subtask state change
    /// should wake a subscribing waitable-set. Callers wire it to
    /// [`AsyncScheduler::signal_set_ready`] via an
    /// `Arc<Mutex<AsyncScheduler>>`; see the module doc for the
    /// canonical setup.
    ///
    /// Replaces any previously-attached sink. Pass `None` to detach.
    pub fn set_wake_sink(&mut self, sink: Option<WakeSink>) {
        self.wake_sink = sink;
    }

    /// M12e-beta.2: resolved `opts.callback` handle for the given
    /// export, if the canon lift bound it. `None` when the export
    /// doesn't exist, isn't a Local canon lift, or declared no
    /// callback opt.
    ///
    /// Callers that want the CM `opts.callback = Some(cb)` semantics
    /// invoke the returned handle via [`HostEngine::call`] with the
    /// CM-spec-defined `[event: i32, waitable: i32, payload: i32]`
    /// arg tuple after the lift's task completes. A scheduler-aware
    /// embedder wires this to
    /// [`AsyncScheduler::spawn_with_callback`]'s on-complete closure
    /// so the callback fires automatically on task return.
    ///
    /// Beta.2 does not automate the invocation from inside the
    /// runtime — the callback-surface closure has no engine handle,
    /// so the runtime cannot fire the callback itself. The
    /// scheduler-attached-embedder pattern (see the beta.2 tests)
    /// closes this by locking the scheduler mutex from the on-
    /// complete callback and calling `engine.call` with the handle
    /// this API returns.
    #[must_use]
    pub fn lift_callback_handle(&self, export_name: &str) -> Option<FuncHandle> {
        let binding = self.exports.get(export_name)?;
        if let ExportBindingKind::Local(l) = &binding.kind {
            l.canon_opts.callback
        } else {
            None
        }
    }

    /// M12e-beta.2 internal: fire the wake sink on every set in
    /// `sets` (host-side path — out-of-fiber). When called from
    /// inside a scheduler-managed fiber, use
    /// [`crate::scheduler::sched::signal_set`] instead so the wake
    /// suspends into the scheduler naturally.
    pub(crate) fn fire_wake_on_sets(&self, sets: &[u32], ordinal: u32, payload: u32) {
        if sets.is_empty() {
            return;
        }
        // Prefer the in-fiber path when the calling stack is inside a
        // scheduler-managed fiber. This is critical for correctness:
        // an in-fiber caller cannot lock the scheduler mutex (the
        // outer `sched.run_until_idle()` is holding it), so the sink
        // closure would deadlock.
        #[cfg(feature = "scheduler-fiber")]
        if crate::scheduler::sched::in_fiber() {
            for set in sets {
                let _ = crate::scheduler::sched::signal_set(*set, ordinal, payload);
            }
            return;
        }
        // M12e-alpha: enqueue on the per-instance wake queue so a
        // call_export_async_core loop that hits CALLBACK_CODE_WAIT on
        // this set can drain the wake locally. Non-exclusive with the
        // external wake_sink — a smart embedder may have both, and
        // both should observe the wake.
        {
            let mut q = self.wake_queue.lock();
            for set in sets {
                q.entry(*set)
                    .or_default()
                    .push_back((ordinal, payload, 0));
            }
        }
        if let Some(sink) = &self.wake_sink {
            for set in sets {
                sink(*set, ordinal, payload);
            }
        }
    }

    /// M12e-alpha: pop the oldest queued wake for `set_handle`, or
    /// `None` if no wake is ready. Returned tuple is
    /// `(ordinal, waitable_handle, code)` matching the guest's
    /// `callback(event0, event1, event2)` signature — `code` is 0 at
    /// this tier because `fire_wake_on_sets` doesn't carry a return-
    /// code (guests that need it will re-issue the read after wake).
    pub(crate) fn drain_wake_for_set(&self, set_handle: u32) -> Option<(u32, u32, u32)> {
        let mut q = self.wake_queue.lock();
        let entry = q.get_mut(&set_handle)?;
        let out = entry.pop_front();
        if entry.is_empty() {
            q.remove(&set_handle);
        }
        out
    }

    /// Land a `future.read` from the host side: consume the slot's
    /// resolved value. Tier A "resolve-then-read invariant" — a
    /// slot that has not been resolved traps with
    /// `Unsupported(ReadPending)`.
    ///
    /// Consumes the payload — a second call on the same slot
    /// returns `Unsupported(AlreadyConsumed)`.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    /// - Pending slot → `Unsupported(ReadPending)`.
    /// - Already-consumed slot → `Unsupported(AlreadyConsumed)`.
    pub fn future_take_ready(
        &mut self,
        reader: FutureHandle,
    ) -> Result<ComponentValue, RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.futures
            .read(reader.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_take_ready: {e}")))
    }

    /// Release the readable end of a future slot. When both ends
    /// have dropped, the slot itself is retired (grow-only table —
    /// the ordinal stays allocated so a leaked handle trips
    /// `StaleHandle` cleanly rather than aliasing).
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn future_drop_reader(
        &mut self,
        reader: FutureHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.futures
            .drop_end(reader.as_u32(), true)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_drop_reader: {e}")))
    }

    /// Release the writable end of a future slot. Symmetric to
    /// [`Self::future_drop_reader`].
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn future_drop_writer(
        &mut self,
        writer: FutureHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.futures
            .drop_end(writer.as_u32(), false)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("future_drop_writer: {e}")))
    }

    /// Number of currently-live future slots (a slot is "live" until
    /// both ends have dropped). Exposed for tests + observability.
    #[must_use]
    pub fn future_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.futures.live_count()
    }

    // ---------------------------------------------------------------
    // M12e-alpha — Waitable-set: public host API.
    //
    // Mirrors the M12b futures shape: thin lock+delegate wrappers
    // over [`WaitableSetTable`]. `waitable_set_wait` returns
    // `RuntimeError::Unsupported` unconditionally in alpha — the
    // scheduler M12e-beta lands is the unblock. See
    // `docs/m12e-scheduler-design.md` for the full alpha/beta split.
    //
    // These wrappers exist primarily for tests + observability; a
    // production embedder that wants to exercise the state-only
    // primitives from the host side (rather than via a guest core
    // module's canon imports) uses them directly.
    // ---------------------------------------------------------------

    /// Allocate a fresh waitable set. Returns its opaque host-side
    /// handle.
    #[must_use]
    pub fn waitable_set_new(&mut self) -> WaitableSetHandle {
        let mut reg = self.resources.registry.lock();
        WaitableSetHandle::new(reg.waitable_sets.allocate())
    }

    /// Push a `waitable` handle onto the set at `set`. Alpha:
    /// state-only push; the waitable u32 is opaque to alpha (beta
    /// will need a `WaitableKind` tag so wake events can route).
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(JoinOnStaleSet)`.
    pub fn waitable_set_join(
        &mut self,
        set: WaitableSetHandle,
        waitable: u32,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.waitable_sets
            .join(set.as_u32(), waitable)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_join: {e}")))
    }

    /// Non-blocking poll. Alpha returns `Ok(None)` unconditionally
    /// for a live set (no wake-side wired). Beta returns
    /// `Ok(Some((ordinal, payload)))` when a joined waitable is
    /// Ready.
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(StaleHandle)`.
    pub fn waitable_set_poll(
        &self,
        set: WaitableSetHandle,
    ) -> Result<Option<(u32, u32)>, RuntimeError> {
        let reg = self.resources.registry.lock();
        reg.waitable_sets
            .poll(set.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_poll: {e}")))
    }

    /// Blocking wait.
    ///
    /// - **M12e-beta.1 in-fiber**: when called from inside a fiber
    ///   managed by [`crate::scheduler::AsyncScheduler`] this
    ///   suspends the fiber into the scheduler's park queue for
    ///   `set` and resumes with the `(ordinal, payload)` of the
    ///   event that fired.
    /// - **Out-of-fiber**: traps with a
    ///   `WaitRequiresScheduler` diagnostic — the alpha
    ///   refuse-to-degrade contract for guests that reach `wait`
    ///   without a scheduler on the stack.
    ///
    /// # Errors
    /// - `Unsupported(StaleHandle)` for a released set handle.
    /// - `Unsupported(WaitRequiresScheduler)` when no scheduler is
    ///   on the stack.
    pub fn waitable_set_wait(
        &self,
        set: WaitableSetHandle,
    ) -> Result<(u32, u32), RuntimeError> {
        // Handle validation first so a stale handle surfaces its own
        // crisp diagnostic regardless of scheduler context.
        {
            let reg = self.resources.registry.lock();
            if !reg.waitable_sets.is_live(set.as_u32()) {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "waitable_set_wait: {}",
                    WaitableSetError::StaleHandle { raw: set.as_u32() }
                )));
            }
        }
        #[cfg(feature = "scheduler-fiber")]
        if crate::scheduler::sched::in_fiber() {
            return crate::scheduler::sched::wait_on_set(set.as_u32()).map_err(|e| {
                RuntimeError::Unsupported(alloc::format!("waitable_set_wait: {e}"))
            });
        }
        Err(RuntimeError::Unsupported(alloc::format!(
            "waitable_set_wait: {}",
            WaitableSetError::WaitRequiresScheduler
        )))
    }

    /// Drop a waitable set. Alpha refuses non-empty sets.
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(StaleHandle)`.
    /// - Non-empty set → `Unsupported(DropNonEmpty)`.
    pub fn waitable_set_drop(
        &mut self,
        set: WaitableSetHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.waitable_sets
            .drop_set(set.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_drop: {e}")))
    }

    /// Number of currently-live waitable sets on this instance.
    /// Exposed for tests + observability.
    #[must_use]
    pub fn waitable_set_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.waitable_sets.live_count()
    }

    /// Number of waitables currently joined to `set`. Exposed for
    /// tests.
    ///
    /// # Errors
    /// - Stale set handle → `Unsupported(StaleHandle)`.
    pub fn waitable_set_joined_count(
        &self,
        set: WaitableSetHandle,
    ) -> Result<usize, RuntimeError> {
        let reg = self.resources.registry.lock();
        reg.waitable_sets
            .joined_count(set.as_u32())
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("waitable_set_joined_count: {e}")))
    }

    // ---------------------------------------------------------------
    // M12d — Streams tier A: public host API
    //
    // Tier A's payload path is host-driven: the host mints a pair of
    // handles via [`Self::stream_new_pair`] (default capacity) or
    // [`Self::stream_new_pair_with_capacity`], pushes items via
    // [`Self::stream_write_host`], drops the writable end via
    // [`Self::stream_drop_writer`] to signal end-of-stream, and drains
    // via [`Self::stream_read_host`] until the reader observes the
    // CLOSED status. Guest-side trampolines can observe status words
    // (CLOSED / BLOCKED) but tier A cannot lift/lower payload into
    // guest memory — see the per-op trampoline notes.
    // ---------------------------------------------------------------

    /// Allocate a fresh `stream<T>` slot with the default ring-
    /// buffer capacity and return the packed `(readable, writable)`
    /// [`StreamHandle`] pair.
    #[must_use]
    pub fn stream_new_pair(&mut self, ty: TypeIdx) -> (StreamHandle, StreamHandle) {
        let mut reg = self.resources.registry.lock();
        let (r, w) = reg.streams.allocate(ty);
        (StreamHandle::new(r), StreamHandle::new(w))
    }

    /// Same as [`Self::stream_new_pair`] but with an explicit ring-
    /// buffer capacity — tests use this to make back-pressure
    /// observable at small item counts.
    #[must_use]
    pub fn stream_new_pair_with_capacity(
        &mut self,
        ty: TypeIdx,
        capacity: usize,
    ) -> (StreamHandle, StreamHandle) {
        let mut reg = self.resources.registry.lock();
        let (r, w) = reg.streams.allocate_with_capacity(ty, capacity);
        (StreamHandle::new(r), StreamHandle::new(w))
    }

    /// Host-driven push into the ring buffer. Returns the number of
    /// items actually accepted — a short count means the buffer
    /// filled mid-push and the caller has back-pressure information
    /// equivalent to the `{count, status}` word.
    ///
    /// **M12e-beta.2 wake-side subscription.** On success (accepted > 0),
    /// every waitable-set the reader end of this stream is joined to
    /// is notified via the [`WakeSink`] — a guest fiber parked on
    /// `waitable-set.wait` for such a set auto-wakes.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | WrongEnd)`.
    /// - Writer already dropped → `Unsupported(WriterDropped)`.
    pub fn stream_write_host(
        &mut self,
        writer: StreamHandle,
        items: impl IntoIterator<Item = ComponentValue>,
    ) -> Result<usize, RuntimeError> {
        let reader_handle = writer.as_u32() & !1;
        let (accepted, subscribed_sets) = {
            let mut reg = self.resources.registry.lock();
            let accepted = reg
                .streams
                .push(writer.as_u32(), items)
                .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_write_host: {e}")))?;
            let sets = if accepted > 0 {
                reg.waitable_sets.sets_for(reader_handle)
            } else {
                Vec::new()
            };
            (accepted, sets)
        };
        self.fire_wake_on_sets(&subscribed_sets, waitable_event::STREAM_READ as u32, reader_handle);
        Ok(accepted)
    }

    /// Host-driven drain from the ring buffer. Pops up to `max`
    /// items off the front (FIFO). Returns an empty vec when the
    /// buffer is drained; callers who want to distinguish "empty and
    /// writer-alive" from "empty and closed" consult
    /// [`Self::stream_is_closed`] after a short drain.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | WrongEnd)`.
    /// - Reader already dropped → `Unsupported(ReaderDropped)`.
    pub fn stream_read_host(
        &mut self,
        reader: StreamHandle,
        max: usize,
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.streams
            .pop(reader.as_u32(), max)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_read_host: {e}")))
    }

    /// Release the readable end of a stream slot. When both ends
    /// have dropped the slot itself is retired (grow-only table —
    /// the ordinal stays allocated).
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn stream_drop_reader(
        &mut self,
        reader: StreamHandle,
    ) -> Result<(), RuntimeError> {
        let mut reg = self.resources.registry.lock();
        reg.streams
            .drop_end(reader.as_u32(), true)
            .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_drop_reader: {e}")))
    }

    /// Release the writable end of a stream slot. Symmetric to
    /// [`Self::stream_drop_reader`]; a subsequent
    /// [`Self::stream_read_host`] drains what remains and then a
    /// [`Self::stream_is_closed`] check on the reader returns `true`.
    ///
    /// **M12e-beta.2 wake-side subscription.** Dropping the writer
    /// is an observable state change for readers (they will next see
    /// CLOSED once the buffer drains), so this fires the wake sink
    /// on every subscribing set. Guests parked on
    /// `waitable-set.wait` for such a set wake so they can observe
    /// the close.
    ///
    /// # Errors
    ///
    /// - Stale / wrong-end handle → `Unsupported(StaleHandle | EndAlreadyDropped)`.
    pub fn stream_drop_writer(
        &mut self,
        writer: StreamHandle,
    ) -> Result<(), RuntimeError> {
        let reader_handle = writer.as_u32() & !1;
        let subscribed_sets = {
            let mut reg = self.resources.registry.lock();
            reg.streams
                .drop_end(writer.as_u32(), false)
                .map_err(|e| RuntimeError::Unsupported(alloc::format!("stream_drop_writer: {e}")))?;
            reg.waitable_sets.sets_for(reader_handle)
        };
        self.fire_wake_on_sets(&subscribed_sets, waitable_event::STREAM_READ as u32, reader_handle);
        Ok(())
    }

    /// Whether the reader on `reader` will see CLOSED on the next
    /// guest-side `stream.read` — i.e. the buffer is empty AND the
    /// writable end has dropped. `false` for a stale handle so
    /// callers who want a strict "is-alive" check should combine
    /// with [`Self::stream_live_count`].
    #[must_use]
    pub fn stream_is_closed(&self, reader: StreamHandle) -> bool {
        let reg = self.resources.registry.lock();
        let (slot_idx, _) = StreamTable::unpack(reader.as_u32());
        reg.streams
            .slots
            .get(slot_idx)
            .and_then(Option::as_ref)
            .is_some_and(|s| !s.writer_alive && s.buffer.is_empty())
    }

    /// Number of items currently buffered for the given handle's
    /// slot — the exact count a `stream.read` would drain if the
    /// tier-A guest-memory copy were wired.
    #[must_use]
    pub fn stream_buffered_count(&self, handle: StreamHandle) -> usize {
        let reg = self.resources.registry.lock();
        reg.streams.buffered_count(handle.as_u32())
    }

    /// Number of currently-live stream slots (a slot is "live" until
    /// both ends have dropped). Exposed for tests + observability.
    #[must_use]
    pub fn stream_live_count(&self) -> usize {
        let reg = self.resources.registry.lock();
        reg.streams.live_count()
    }

    // ---------------------------------------------------------------
    // M12c — Async-task minimal: public host API
    //
    // Mirrors the five concrete async-task canon arms at the host
    // boundary.  `task.return` is one-way — the guest-side trampoline
    // captures the value into `AsyncTaskTable.return_value`; the host
    // observes it via [`Self::take_task_return`].  `context.{get,set}`
    // and `backpressure.{inc,dec}` are direct read/write access to
    // the same fields the guest-side trampolines mutate, so a host
    // that wants to pre-seed context slots (or observe backpressure
    // hints) sees the identical state.
    //
    // Single-task mode: no scheduler, no TaskId space; one implicit
    // task per instance.  A tier-B rework will thread per-TaskId
    // shape without changing this surface for callers who stay in
    // the single-task subset.
    // ---------------------------------------------------------------

    /// Read the current backpressure counter.  Guest-observable via
    /// `canon backpressure.inc` / `canon backpressure.dec`; the host
    /// consults it to gate its own scheduling decisions (a smart
    /// embedder can throttle callers when the counter climbs).
    #[must_use]
    pub fn backpressure_count(&self) -> u32 {
        self.async_task.lock().backpressure_count()
    }

    /// Read a task-local context slot's raw `u64` payload.  Unset
    /// slots read back as zero (CM spec's zero-init contract).
    /// Callers that store an i32 should narrow the return via the
    /// low 32 bits; i64 fits directly.
    #[must_use]
    pub fn context_get(&self, slot: u32) -> u64 {
        self.async_task.lock().get_context(slot)
    }

    /// Write a task-local context slot.  Grows the per-instance
    /// context array on demand.  Callers storing an i32 should
    /// widen with `u64::from(u32)`.
    pub fn context_set(&mut self, slot: u32, value: u64) {
        self.async_task.lock().set_context(slot, value);
    }

    /// Consume the value captured by the most recent `task.return`
    /// this instance saw, clearing the "completed" flag so the next
    /// task can capture cleanly.  Returns `None` if no
    /// `task.return` has fired since the last take.
    ///
    /// This is the M12c host-side counterpart to the guest-side
    /// `canon task.return` trampoline.  A host that instantiates a
    /// component whose lift declares `opts.always_task_return = true`
    /// invokes the lift as usual (via [`Self::call_export`]) and
    /// then reaches for the captured value here — the wasm-side
    /// return of a `task.return`-flavoured lift is always empty.
    #[must_use]
    pub fn take_task_return(&mut self) -> Option<ComponentValue> {
        self.async_task.lock().take_return_value()
    }

    /// Whether the current implicit task has fired `task.return` and
    /// its value is still queued (not yet observed by
    /// [`Self::take_task_return`]).
    #[must_use]
    pub fn task_return_completed(&self) -> bool {
        self.async_task.lock().task_return_completed()
    }

    /// Drop an owning handle in the resource table backing the
    /// resource identified by `type_idx`, returning the rep value the
    /// handle had at drop time.
    ///
    /// SPEC NOTE: `CanonicalABI.md` §canon `resource.drop` — this is
    /// the host-driven form. A future round wires the guest-side
    /// counterpart (guest imports `canon resource.drop` as a core
    /// func); the observable resource-table behaviour is identical.
    ///
    /// # Semantics (M6 cross-component extension)
    ///
    /// 1. Ownership check: the handle's `owning_instance` must equal
    ///    `self.owner`. A drop routed at a different instance from
    ///    the one that minted the handle surfaces as
    ///    [`ResourceError::WrongOwner`] BEFORE any dtor fires.
    /// 2. Borrow-scope check: if the entry's `num_lends` is still
    ///    positive the drop is rejected with
    ///    [`ResourceError::OutstandingBorrows`]; the dtor does NOT
    ///    fire — reclaiming a borrowed resource would violate the
    ///    borrow scope.
    /// 3. Dtor invocation: if the resource type declares a
    ///    `(dtor F)`, `F` is invoked as a core call with the entry's
    ///    rep BEFORE the slot is reclaimed. This matches
    ///    `CanonicalABI.md` §canon `resource.drop` — the guest gets
    ///    a chance to release backing state while the rep is still
    ///    live in the table's bookkeeping. If the dtor itself traps,
    ///    the slot is NOT reclaimed and the failure surfaces to the
    ///    caller — a rerun of `drop_resource` can retry once the
    ///    trap condition is resolved.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] on a bad typeidx,
    /// [`RuntimeError::Resource`] wrapping the concrete
    /// [`ResourceError`] arm for stale / forged / wrong-owner /
    /// borrow-locked handles, [`RuntimeError::Engine`] if the
    /// dtor call itself fails.
    pub fn drop_resource(
        &mut self,
        engine: &mut impl HostEngine,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        // Ownership + liveness + borrow-scope gate first so a
        // wrong-owner, stale, or borrow-locked access never reaches
        // the dtor path — the dtor's side-effects must not fire on
        // a rejected drop.
        let caller = self.owner;
        // Session-14: resolve TypeIdx via THIS instance's own map
        // before touching the shared registry.
        let id = self.resources.resource_id(type_idx)?;
        let (rep, dtor) = {
            let mut reg = self.resources.registry.lock();
            let table = reg
                .tables
                .get_mut(&id)
                .ok_or(RuntimeError::UnknownResourceId { id })?;
            let entry_owner = table.owning_instance_of(handle)?;
            if entry_owner != caller {
                let (slot, _) = wasmcm_resources::unpack_handle(handle);
                return Err(RuntimeError::Resource(ResourceError::WrongOwner {
                    slot,
                    minter: entry_owner.as_u32(),
                    caller: caller.as_u32(),
                }));
            }
            let entry = table.entry_mut(handle)?;
            if entry.num_lends > 0 {
                let (slot, _) = wasmcm_resources::unpack_handle(handle);
                return Err(RuntimeError::Resource(ResourceError::OutstandingBorrows {
                    slot,
                    lends: entry.num_lends,
                }));
            }
            let rep = entry.rep_value;
            let dtor = self.resource_dtors.get(&id).copied();
            (rep, dtor)
        };
        if let Some(dtor_handle) = dtor {
            // Dtor takes the rep as a single i32 arg per the CM spec
            // (`resourcetype = valtype core:funcidx?` — the funcidx
            // must have signature `[rep] -> []` at validate time).
            // Fire the dtor with the shared-registry lock RELEASED so
            // a dtor body that itself invokes a resource-canon
            // trampoline (which locks the same registry) doesn't
            // deadlock.
            #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
            let arg = Value::I32((rep as u32) as i32);
            let _ = engine.call(dtor_handle, &[arg])?;
        }
        let out = {
            let mut reg = self.resources.registry.lock();
            reg.drop_own(id, handle)?
        };
        // nm3 (F2 landing): mirror the trampoline's observer fire on
        // the host-driven drop path so a caller that drives drops via
        // this API (rather than via a guest-issued `canon
        // resource.drop`) still gets the drop notification. Kept
        // symmetric with `synthesize_resource_drop_trampoline`'s fire
        // block — same two-phase lock discipline, same fire-and-
        // forget semantics.
        let observer = self
            .resources
            .imported_drop_observers
            .try_lock()
            .and_then(|map| map.get(&id).cloned());
        if let Some(cb) = observer {
            cb(handle);
        }
        Ok(out)
    }

    /// M6 cross-component: begin a borrow lease on a handle this
    /// instance owns. Bumps the entry's `num_lends` counter and
    /// returns the rep the receiving instance would see across the
    /// wire.
    ///
    /// SPEC NOTE: `CanonicalABI.md` §canon `resource.rep` /
    /// §Handle Tables — a `borrow<T>` handed to another instance
    /// keeps the owner's table entry pinned until the lease ends.
    /// `RuntimeInstance::drop_resource` refuses to reclaim while a
    /// lease is outstanding.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] on a bad typeidx,
    /// [`RuntimeError::Resource`] wrapping [`ResourceError::WrongOwner`]
    /// if this instance is not the one that minted `handle`, or
    /// [`ResourceError::StaleHandle`] on a stale generation.
    pub fn begin_borrow(
        &mut self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        // Session-14: resolve via THIS instance's own map.
        let id = self.resources.resource_id(type_idx)?;
        let mut reg = self.resources.registry.lock();
        reg.begin_borrow(id, handle)
    }

    /// M6 cross-component: release a borrow lease taken out via
    /// [`Self::begin_borrow`]. Decrements `num_lends`; if the
    /// counter is already zero the call is rejected with
    /// [`ResourceError::BorrowUnderflow`].
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] on a bad typeidx,
    /// [`RuntimeError::Resource`] on stale / forged / underflowed
    /// leases.
    pub fn end_borrow(
        &mut self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<(), RuntimeError> {
        // Session-14: resolve via THIS instance's own map.
        let id = self.resources.resource_id(type_idx)?;
        let mut reg = self.resources.registry.lock();
        reg.end_borrow(id, handle)
    }

    /// M6 cross-component: transfer an `own<T>` handle from this
    /// instance to `other`.
    ///
    /// Semantically models what happens on the wire when instance A
    /// canon-lowers an `own<T>` into a call on instance B: A's
    /// handle is consumed, B mints a fresh handle from the same
    /// underlying rep, and any subsequent access to A's handle
    /// fails with [`ResourceError::StaleHandle`]. B's fresh handle
    /// carries B's [`InstanceOwner`], so a drop on A after transfer
    /// surfaces as [`ResourceError::WrongOwner`] (in fact the
    /// generation-bump on A's slot means it fails with
    /// [`ResourceError::StaleHandle`] first — the handle no longer
    /// resolves).
    ///
    /// The receiving instance MUST have a table for the same
    /// [`ResourceId`]. In the M6 cross-instance slice this
    /// invariant holds when the two instances share a resource
    /// type via component-level imports/exports; the runtime
    /// enforces it by looking up the resource identity on the
    /// target and returning [`RuntimeError::UnknownResourceType`]
    /// on mismatch.
    ///
    /// # Errors
    ///
    /// - [`RuntimeError::UnknownResourceType`] if either side does
    ///   not know about the resource identity.
    /// - [`RuntimeError::Resource`] wrapping
    ///   [`ResourceError::WrongOwner`] if `handle` was not minted
    ///   by `self`, or [`ResourceError::OutstandingBorrows`] if
    ///   the handle still has live borrows (transferring while
    ///   borrowed would strand the borrows).
    pub fn transfer_own_to(
        &mut self,
        other: &mut RuntimeInstance,
        type_idx: TypeIdx,
        other_type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<ResourceHandle, RuntimeError> {
        // Consume the source handle via the ownership-checked drop.
        // This also refuses on outstanding borrows — a transferred
        // handle cannot leave live borrows behind on the sender.
        //
        // Session-14: resolve both TypeIdxes via each instance's own
        // map. The identity check below still compares
        // `src_id == dst_id`, which is exactly the invariant that
        // both instances (regardless of composition) name the same
        // underlying resource type.
        let src_id = self.resources.resource_id(type_idx)?;
        let rep = {
            let mut src_reg = self.resources.registry.lock();
            src_reg.drop_own(src_id, handle)?
        };
        // Cross-instance identity check must run against the
        // destination's registry to catch the case where `other`
        // knows the same `TypeIdx` under a different `ResourceId`
        // (or does not know it at all).
        let dst_id = other.resources.resource_id(other_type_idx)?;
        let dst_handle = {
            let mut dst_reg = other.resources.registry.lock();
            if src_id != dst_id {
                return Err(RuntimeError::UnknownResourceType {
                    type_idx: other_type_idx,
                });
            }
            // Mint a fresh handle in the destination table. The new
            // handle carries `other`'s owner (per
            // `ResourceTable::new_own`) so a subsequent drop by
            // `self` would fail WrongOwner even if the caller kept
            // a reference-typed copy.
            dst_reg.new_own(dst_id, rep)?
        };
        Ok(dst_handle)
    }

    /// Look up the rep value the handle currently maps to in the
    /// resource table backing `type_idx`. Exposed so tests can check
    /// the runtime's view without going through a canon lift.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::drop_resource`]; stale / forged handles
    /// return [`RuntimeError::Resource`].
    pub fn resource_rep(
        &self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        // Session-14: resolve via THIS instance's own map.
        let id = self.resources.resource_id(type_idx)?;
        let reg = self.resources.registry.lock();
        reg.rep(id, handle)
    }
}
