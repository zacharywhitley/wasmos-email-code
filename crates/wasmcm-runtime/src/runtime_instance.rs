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

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use wasmcm_canonical::{
    flat_or_memory_params, flat_or_memory_results, ComponentValue, CoreValue, ParamMode,
    ResourceHandle,
};
use wasmcm_host_api::{FuncHandle, HostEngine, InstanceHandle, MemoryHandle, ModuleHandle, Value};
use wasmcm_ir::{Component, FuncType, ResourceId, TypeIdx};
use wasmcm_resources::{InstanceOwner, ResourceError};

use crate::{
    marshal, marshal_align, marshal_size, nospin, params_tuple_layout, plan, reentrancy,
    waitable_event, AsyncTaskTable, CallExportCoreOutcome, CanonResourceRegistry,
    DelegateBinding, ErrorContextTable, ExportBinding, ExportBindingKind, FutureHandle,
    FutureTable, GeneratedAdapter, HostCallbackDispatch, HostProviderId, ImportSatisfaction,
    ImportSource, ImportedDropObservers, ImportedResourceDropObserver, InstanceResources,
    ParamSlot, PendingPostReturn, PreemptClass, ResolvedCanonOpts, ResultSlot,
    RuntimeCoreInstance, RuntimeError, SharedResourceRegistry, StreamHandle, StreamTable,
    WaitableSetError, WaitableSetHandle, WaitableSetTable,
};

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

    /// Call a scalar-signatured component-model export by name.
    ///
    /// Kept as a shim over [`Self::call_export`] so M3 callers do not
    /// have to change. Rejects non-scalar signatures up front with an
    /// [`RuntimeError::Unsupported`] naming the offending arm — this
    /// preserves the M3 diagnostic surface for callers that
    /// specifically wanted "scalar-only or nothing".
    ///
    /// # Errors
    ///
    /// See [`Self::call_export`].
    pub fn call_scalar_export(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        // Look up the binding once so we can surface the scalar-only
        // diagnostic without going through the general marshaller.
        let binding = self
            .exports
            .get(name)
            .ok_or_else(|| RuntimeError::MissingExport(name.into()))?;
        // Only the `Local` flavour caches a `signature` for the M3
        // scalar-only diagnostic; a `Delegate` binding forwards to a
        // nested instance whose own `call_scalar_export` (if any) is
        // what enforces the shape check.
        match &binding.kind {
            ExportBindingKind::Local(local) => {
                for slot in &local.signature.params {
                    if let ParamSlot::NonScalar { kind } = slot {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "export '{name}' has a non-scalar param ({kind}); \
                             scalar-only path used"
                        )));
                    }
                }
                if let ResultSlot::NonScalar { kind } = &local.signature.result {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}' has a non-scalar result ({kind}); \
                         scalar-only path used"
                    )));
                }
            }
            ExportBindingKind::Delegate(_)
            | ExportBindingKind::Instance(_)
            | ExportBindingKind::ImportedFunc(_) => {
                // Delegate, Instance-typed, and ImportedFunc bindings
                // surface as Unsupported from `call_export_core` on the
                // scalar-only path; the shim just forwards.
            }
        }
        self.call_export(engine, name, args)
    }

    /// Call a component-model export by name.
    ///
    /// General M4 entry point. Handles every value type in the M4
    /// scope: scalars, string, list, record, tuple, flags, enum.
    /// Aggregate variants outside the scope (variant / option /
    /// result / resources) surface as [`RuntimeError::Unsupported`].
    ///
    /// # Flow
    ///
    /// 1. Look up the cached internal export binding.
    /// 2. Verify param count matches the func's declared arity.
    /// 3. Compute the func's flat-param sequence; decide flat vs
    ///    memory mode via [`flat_or_memory_params`].
    /// 4. Lower each arg — recursing into aggregate arms and
    ///    stashing string / list payloads into guest memory via the
    ///    canon-opt `realloc`.
    /// 5. Call the core func through [`HostEngine::call`].
    /// 6. Decide flat vs memory mode for results; lift each result
    ///    accordingly.
    /// 7. If a `post-return` opt was declared, invoke it inline.
    ///    Manual-mode callers who want to observe post-return
    ///    ordering separately can use
    ///    [`Self::call_export_no_auto_post_return`] +
    ///    [`Self::consume_result_and_post_return`].
    ///
    /// # Errors
    ///
    /// [`RuntimeError::MissingExport`] on unknown export;
    /// [`RuntimeError::Unsupported`] for out-of-M4 types /
    /// arity mismatches; [`RuntimeError::Canonical`] on marshalling
    /// failures; [`RuntimeError::Engine`] on adapter failures;
    /// [`RuntimeError::PostReturnDebtViolation`] if a prior
    /// [`Self::call_export_no_auto_post_return`] left debt outstanding
    /// (the manual mode's post-return must fire before another call
    /// begins).
    pub fn call_export(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        // ADR-015 INV-1 (Gap A + Gap C): register this instance as
        // "currently entered" on the runtime-scoped MAY_ENTER guard
        // for the whole duration of the call, including any nested
        // delegate re-routing. A HostCallback fired from inside the
        // guest that tries to re-enter this instance sees the owner
        // in the set and gets `ReentryIntoInstance{ SameInstance }`;
        // an outer→nested→callback-into-outer sequence sees the outer
        // owner already there and gets `CrossInstanceNesting`.
        //
        // D-009 (elena-wasm): a `cancel-*` prefixed export is
        // classified as [`PreemptClass::Preempt`] and bypasses the
        // guard even when this owner is already active, so a
        // `cancel-command` reentry can reach the still-executing
        // outer `command()`'s instance. The bypass is recorded on
        // the guard's audit counter (surfaced by
        // [`Self::preempt_bypass_count`]).
        //
        // The RAII ticket releases on scope exit so `?` propagation
        // still tears down. See `crate::reentrancy` for the guard
        // contract and audit §6 Gap A/C for the rules cited.
        let _entry_ticket = self.reentrancy.try_enter(
            self.owner,
            "call_export",
            PreemptClass::for_export_name(name),
        )?;
        // M7 composition: a Delegate binding re-exports a nested-
        // component instance's canon-lift. Drive the call through the
        // nested instance's own `call_export` (which owns the correct
        // `Component`, resource tables, and canon opts for the
        // underlying lift), then propagate any post-return the nested
        // fired so the outer's counter reflects the aggregate
        // observable behaviour.
        if let Some(delegate) = self.delegate_binding_for(name) {
            let DelegateBinding {
                nested_idx,
                export_name,
            } = delegate;
            let nested = self.nested_instances.get_mut(nested_idx).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' delegates to nested instance #{nested_idx} which no \
                     longer exists (composition wiring corruption)"
                ))
            })?;
            let prev = nested.post_return_invocation_count;
            let results = nested.call_export(engine, &export_name, args)?;
            let delta = nested.post_return_invocation_count.saturating_sub(prev);
            self.post_return_invocation_count =
                self.post_return_invocation_count.saturating_add(delta);
            return Ok(results);
        }
        // Wall 10c: per-func projection out of an instance-typed
        // export. When the requested name isn't itself an export slot
        // (i.e. `call_export_core` would return `MissingExport`), see
        // whether it factors as `<iface_name><sep><inner_name>` where
        // `<iface_name>` names an instance-typed binding and
        // `<inner_name>` names an export on the projected nested
        // instance. The wit-bindgen 0.36 convention emits `#` as the
        // interface/func separator inside core-module export names
        // (`wasi:clocks/monotonic-clock@0.2.3#now`); the wit-parser CLI
        // + the wasm-cm inspector prefer `.`. Both are accepted here.
        if !self.exports.contains_key(name) {
            if let Some((nested_idx, inner)) = self.project_instance_export(name) {
                let nested = self.nested_instances.get_mut(nested_idx).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "export '{name}' projects nested instance #{nested_idx} which no \
                         longer exists (composition wiring corruption)"
                    ))
                })?;
                let prev = nested.post_return_invocation_count;
                let results = nested.call_export(engine, &inner, args)?;
                let delta = nested.post_return_invocation_count.saturating_sub(prev);
                self.post_return_invocation_count =
                    self.post_return_invocation_count.saturating_add(delta);
                return Ok(results);
            }
        }
        let (out, post_return_ctx) = self.call_export_core(engine, name, args)?;
        // Automatic mode: fire post-return inline, do NOT stash debt.
        if let Some((post_return_func, host_results)) = post_return_ctx {
            engine.call(post_return_func, &host_results)?;
            self.post_return_invocation_count = self.post_return_invocation_count.saturating_add(1);
        }
        Ok(out)
    }

    /// Manual-mode counterpart to [`Self::call_export`].
    ///
    /// Behaves identically through the lower / call / lift phases —
    /// including populating the returned `Vec<ComponentValue>` — but
    /// does NOT invoke the canon lift's `(post-return)` opt. Instead,
    /// if the lift declares one, the runtime stashes a
    /// [`PendingPostReturn`] on the instance and returns; the caller
    /// MUST subsequently drive
    /// [`Self::consume_result_and_post_return`] before beginning any
    /// other export call.
    ///
    /// This is the entry point for callers that need to observe the
    /// exact ordering of "guest returns → host consumes → post-return
    /// fires" (differential-harness pins, coroutine-shaped hosts,
    /// tests of the debt-tracker itself). When the lift has no
    /// `(post-return)` opt, this behaves exactly like
    /// [`Self::call_export`] and leaves no debt.
    ///
    /// # Errors
    ///
    /// Same as [`Self::call_export`], plus
    /// [`RuntimeError::PostReturnDebtViolation`] if a prior manual-mode
    /// call has not yet been discharged.
    pub fn call_export_no_auto_post_return(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        // ADR-015 INV-1: same MAY_ENTER guard as the auto-post-return
        // path — see [`Self::call_export`] for the rationale.
        // D-009: `cancel-*` exports bypass the guard (mirrored here so
        // the manual-mode entry point stays behaviour-parity with the
        // automatic one).
        let _entry_ticket = self.reentrancy.try_enter(
            self.owner,
            "call_export_no_auto_post_return",
            PreemptClass::for_export_name(name),
        )?;
        // A Delegate binding's post-return lives on the nested
        // instance; the outer cannot honour a debt against a func it
        // doesn't own. The nested's own manual-mode entry point is
        // available for callers who need it — surface that fact with
        // a clean diagnostic.
        if self.delegate_binding_for(name).is_some() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "export '{name}' delegates to a nested-component instance (M7 composition); \
                 manual-mode post-return debt must be discharged on the nested instance \
                 directly — call the nested's `call_export_no_auto_post_return` if you need \
                 that ordering"
            )));
        }
        let (out, post_return_ctx) = self.call_export_core(engine, name, args)?;
        if let Some((post_return_func, host_results)) = post_return_ctx {
            // Stash the debt; the caller must clear it via
            // `consume_result_and_post_return` before the next call.
            self.post_return_debt = Some(PendingPostReturn {
                export_name: name.into(),
                post_return_func,
                flat_result_values: host_results,
            });
        }
        Ok(out)
    }

    /// Look up an export by name and return its [`DelegateBinding`]
    /// (cloned so the borrow is released) if it is a delegate, else
    /// `None`. Callers can then split the `&mut self` borrow across
    /// [`Self::nested_instances`] without contention.
    pub(crate) fn delegate_binding_for(&self, name: &str) -> Option<DelegateBinding> {
        match &self.exports.get(name)?.kind {
            ExportBindingKind::Delegate(d) => Some(d.clone()),
            ExportBindingKind::Local(_)
            | ExportBindingKind::Instance(_)
            | ExportBindingKind::ImportedFunc(_) => None,
        }
    }

    /// Wall 10c: try to factor `name` as `<iface><sep><inner>` where
    /// `iface` names an instance-typed export ([`ExportBindingKind::Instance`])
    /// and `inner` is a callable export on that projected nested
    /// instance. Returns `(nested_idx, inner)` on hit, `None` on miss.
    ///
    /// Both `.` and `#` are accepted as the interface/func separator —
    /// the former mirrors the wasm-cm inspector's dotted rendering and
    /// the wit tooling's punctuation, the latter matches the wire-level
    /// core-module export names wit-bindgen emits
    /// (`wasi:clocks/monotonic-clock@0.2.3#now`). The interface name
    /// itself may contain `.` (versions like `@0.2.3` embed dots), so
    /// we scan the instance-typed export table and match by prefix
    /// rather than splitting on the punctuation first.
    pub(crate) fn project_instance_export(&self, name: &str) -> Option<(usize, String)> {
        for (export_name, binding) in &self.exports {
            let ExportBindingKind::Instance(inst_bind) = &binding.kind else {
                continue;
            };
            let Some(rest) = name.strip_prefix(export_name.as_str()) else {
                continue;
            };
            for sep in ['.', '#'] {
                if let Some(inner) = rest.strip_prefix(sep) {
                    if !inner.is_empty() {
                        // The nested instance is guaranteed to exist
                        // (its `nested_idx` was validated at bind time
                        // in `try_bind_instance_export`); we route
                        // unconditionally and let the nested's own
                        // `call_export` produce a
                        // [`RuntimeError::MissingExport`] keyed on
                        // `inner` if the projection points at a name
                        // the nested has not bound (that in turn is a
                        // cleaner diagnostic than a
                        // `MissingExport(composite)` at the outer).
                        //
                        // Wall 3 (M7 alias follow-through): when the
                        // binding carries a non-empty projection chain
                        // (the outer instance-typed export was
                        // introduced by `alias export instance` on a
                        // sibling's own instance-typed exports),
                        // prepend the chain to `inner` so the sibling's
                        // recursive `project_instance_export` walks
                        // through its own instance-typed exports to
                        // the ultimate sub-instance. Joining with `.`
                        // is safe because the sibling's projection
                        // logic matches by prefix scan and accepts
                        // both `.` and `#`.
                        let composed = if inst_bind.projection.is_empty() {
                            inner.into()
                        } else {
                            let mut acc = String::new();
                            for step in &inst_bind.projection {
                                if !acc.is_empty() {
                                    acc.push('.');
                                }
                                acc.push_str(step);
                            }
                            acc.push('.');
                            acc.push_str(inner);
                            acc
                        };
                        return Some((inst_bind.nested_idx, composed));
                    }
                }
            }
        }
        None
    }

    /// Discharge the pending post-return debt raised by
    /// [`Self::call_export_no_auto_post_return`].
    ///
    /// Invokes the stashed `(post-return)` func with the flat result
    /// values the guest handed back, then clears the debt and
    /// increments [`Self::post_return_invocation_count`]. The
    /// `export_name` argument MUST match the export whose call
    /// currently owes the debt — the runtime enforces LIFO-only
    /// discharge so a caller can't accidentally clear the wrong
    /// debt against a name that happens to type-match.
    ///
    /// # Errors
    ///
    /// - [`RuntimeError::PostReturnDebtViolation`] if no debt is
    ///   currently outstanding, or if `export_name` disagrees with
    ///   the export the debt was raised by.
    /// - [`RuntimeError::Engine`] if the underlying `post-return`
    ///   call itself fails.
    pub fn consume_result_and_post_return(
        &mut self,
        engine: &mut impl HostEngine,
        export_name: &str,
    ) -> Result<(), RuntimeError> {
        // ADR-015 diagnostic-clarity fix (Gap F): name the InstanceOwner
        // so a caller composing multiple RuntimeInstances can tell which
        // one owes the debt from the error string alone. The debt-owning
        // instance is `self`; its ordinal is `self.owner.as_u32()`.
        let owner_id = self.owner.as_u32();
        let debt = self.post_return_debt.take().ok_or_else(|| {
            RuntimeError::PostReturnDebtViolation(alloc::format!(
                "no pending post-return debt to discharge on instance #{owner_id} (called \
                 consume_result_and_post_return for '{export_name}' with no outstanding call)"
            ))
        })?;
        if debt.export_name != export_name {
            let owed = debt.export_name.clone();
            // Put the debt back so a subsequent call with the correct
            // name can still clear it.
            self.post_return_debt = Some(debt);
            return Err(RuntimeError::PostReturnDebtViolation(alloc::format!(
                "post-return debt on instance #{owner_id} is owed by export '{owed}', not \
                 '{export_name}' (LIFO-only discharge)"
            )));
        }
        engine.call(debt.post_return_func, &debt.flat_result_values)?;
        self.post_return_invocation_count = self.post_return_invocation_count.saturating_add(1);
        Ok(())
    }

    /// Shared core between [`Self::call_export`] and
    /// [`Self::call_export_no_auto_post_return`]. Runs the full
    /// lower / call / lift pipeline; returns the lifted result values
    /// AND — if the lift declares a `(post-return)` opt — the
    /// `(func_handle, host_results)` pair the caller still owes.
    /// When there is no post-return opt, the second tuple element is
    /// `None` and there is nothing to discharge.
    ///
    /// Refuses at the top with [`RuntimeError::PostReturnDebtViolation`]
    /// if a prior manual-mode call left debt outstanding — no export
    /// may begin while another export's post-return hasn't fired.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn call_export_core(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<CallExportCoreOutcome, RuntimeError> {
        // ADR-015 INV-1: the MAY_ENTER guard is acquired one level up
        // in [`Self::call_export`] / [`Self::call_export_no_auto_post_return`]
        // rather than here — those are the entry points that route
        // Delegate bindings through nested instances, so acquiring the
        // ticket at that layer keeps `self.owner` "active" for the
        // duration of the delegated nested call. See the module doc
        // in `crate::reentrancy` for the enforcement scope.
        //
        // Guard: don't let a new call begin while a prior manual-mode
        // call's post-return is still outstanding.
        //
        // ADR-015 diagnostic-clarity fix (Gap F): name the InstanceOwner
        // so composed instances remain distinguishable in the error string.
        if let Some(pending) = &self.post_return_debt {
            let owed = pending.export_name.clone();
            let owner_id = self.owner.as_u32();
            return Err(RuntimeError::PostReturnDebtViolation(alloc::format!(
                "cannot begin export call '{name}' on instance #{owner_id} while \
                 post-return debt owed by '{owed}' is still outstanding — call \
                 consume_result_and_post_return first"
            )));
        }
        let binding = self
            .exports
            .get(name)
            .ok_or_else(|| RuntimeError::MissingExport(name.into()))?;

        // Take copies of the pieces we need — the closure body below
        // wants `&mut self.engine` in principle but our engine is
        // externally borrowed via the `engine` arg, so we work off
        // handle copies.
        //
        // Only `Local`-flavoured bindings can be driven from
        // `call_export_core` today. `Delegate` bindings (M7
        // cross-component projection) still route through the
        // nested-instance dispatcher which is not wired here —
        // surface a clean Unsupported diagnostic rather than reaching
        // into a variant that would need a different call path.
        let local = match &binding.kind {
            ExportBindingKind::Local(l) => l,
            ExportBindingKind::Delegate(_) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' is a nested-component delegate (M7 composition) — \
                     cross-component invocation through the dispatcher-callback surface is \
                     not yet wired"
                )));
            }
            ExportBindingKind::Instance(_) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' is instance-typed (Wall 7b) — per-func projection out \
                     of an instance-typed binding is a separate wire; call the projected \
                     export on the underlying nested instance directly"
                )));
            }
            ExportBindingKind::ImportedFunc(b) => {
                // Wall 11 (call_export routing): the shim-component
                // re-export of an outer canon-lift arg. When the
                // outer's canon-lift opts resolved at instantiate
                // time, the binding carries a full [`LocalBinding`]
                // view we can drive through the ordinary marshalling
                // pipeline — same memory/realloc/string-encoding the
                // outer's own canon-lift export would have used
                // (adapter + marshal_plan intentionally NotAttempted /
                // None; the interpreter walker's output is
                // byte-identical for this hop). When the opts didn't
                // resolve, surface the pre-Wall-11 diagnostic and let
                // the sandwich path (which reads `handle` via
                // `imported_func_handle`) stay open.
                let Some(l) = b.local.as_ref() else {
                    let cause = b
                        .local_err
                        .as_deref()
                        .unwrap_or("(no captured resolve_canon_opts error)");
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}' is an Origin::Import re-export bound to a \
                         direct FuncHandle (Wall 11) but the outer's canon-lift did \
                         not supply resolvable canon opts — the call_export routing \
                         path needs a memory/realloc/string-encoding tuple to marshal \
                         through; the sandwich (canon-lower) path remains open. \
                         resolve_canon_opts diagnostic: {cause}"
                    )));
                };
                l
            }
        };
        // M10 R1: prefer the generated adapter when the export has
        // one bound. The adapter's flat signature matches the
        // target's, so the marshalling code that follows sees no
        // difference — only the FuncHandle it calls into.
        //
        // `adapter_available_call_count` bumps unconditionally when
        // a compiled adapter is present. `adapter_used_count` bumps
        // only when the call actually dispatched through the adapter
        // (which today is any time the adapter is present — R1 has
        // no fall-through path once the wiring succeeded at bind
        // time). The two counters were split back when the wiring
        // was deferred; keeping the split lets a future round route
        // some shapes through the interpreter for policy reasons
        // without churning the observability contract.
        // M10 R3 (ADR-007): dispatch decision has two axes.
        //
        // Axis 1 — which core function to invoke:
        // - Adapter compiled AND plan absent (memory-mode fallback,
        //   plan-disabled bench mode, or a genuine plan build error):
        //   route through `adapter_func`. The adapter wraps the target
        //   and is where the R4 fused-mode path will grow real memory
        //   ops.
        // - Adapter compiled AND plan present: the R1/R2 flat-
        //   passthrough body has nothing to add on top of a direct
        //   `core_func` call for the covered arms; skipping the
        //   adapter frame eliminates the wasmtime cross-instance call
        //   boundary cost. See ADR-007 §Consequences.
        // - No adapter: always call `core_func`.
        //
        // Axis 2 — which marshaller: the plan when present, otherwise
        // the interpreter walker. Independent of Axis 1.
        //
        // The counter split preserves observability:
        // `adapter_used_count` continues to mean "adapter frame was on
        // the call path" (so memory-mode fallback keeps its established
        // meaning). `adapter_bypassed_by_plan_count` reports how many
        // calls the plan short-circuited past the adapter frame.
        let marshal_plan = local.marshal_plan.clone();
        let (core_func, used_adapter, bypassed_by_plan) =
            match (&local.adapter, marshal_plan.is_some()) {
                (GeneratedAdapter::Compiled { .. }, true) => (local.core_func, false, true),
                (GeneratedAdapter::Compiled { adapter_func, .. }, false) => {
                    (*adapter_func, true, false)
                }
                (GeneratedAdapter::NotAttempted | GeneratedAdapter::Deferred { .. }, _) => {
                    (local.core_func, false, false)
                }
            };
        let func_ty = local.func_ty.clone();
        let opts = local.canon_opts;
        if used_adapter {
            self.adapter_available_call_count = self.adapter_available_call_count.saturating_add(1);
            self.adapter_used_count = self.adapter_used_count.saturating_add(1);
        }
        if bypassed_by_plan {
            self.adapter_available_call_count = self.adapter_available_call_count.saturating_add(1);
            self.adapter_bypassed_by_plan_count =
                self.adapter_bypassed_by_plan_count.saturating_add(1);
        }
        let component = self.component.clone();

        if args.len() != func_ty.params.len() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "arity mismatch on export '{name}': expected {expected}, got {got}",
                expected = func_ty.params.len(),
                got = args.len(),
            )));
        }
        // §15.9 diag op 27: call_export_core entry — log arg[0]'s
        // kind + payload so we can see whether wasm-cm receives
        // Borrow(H) or something else for method's `self` arg.
        // task_id encodes the arg's discriminant: 1=S32, 2=U32,
        // 21=Own, 22=Borrow, 99=other. value_lo = handle/value.
        if let Some(first) = args.first() {
            let (kind, value) = match first {
                ComponentValue::S32(v) => (1u32, u64::from(*v as u32)),
                ComponentValue::U32(v) => (2u32, u64::from(*v)),
                ComponentValue::Own(h) => (21u32, u64::from(h.as_u32())),
                ComponentValue::Borrow(h) => (22u32, u64::from(h.as_u32())),
                _ => (99u32, 0),
            };
            crate::trace_record(27, kind, args.len() as u32, value);
        }

        // M12c call-export follow-up: async lifts return a single
        // packed-i32 status word rather than the sync scalar / aggregate
        // / memory-mode flat return, so the sync marshalling walk
        // downstream would either trap or produce garbage. Branch to a
        // dedicated dispatch loop that drives the callback state
        // machine until `task.return` fires and the payload lands in
        // `AsyncTaskTable`. See `docs/m12c-call-export-async-lift.md`.
        if opts.async_lift {
            // Async lifts always take the raw core func, not the
            // generated adapter — the adapter's flat signature was
            // synthesised for the sync scalar / aggregate return
            // shape and won't match the async lift's packed-i32
            // return convention.
            return self.call_export_async_core(
                engine,
                name,
                &component,
                &func_ty,
                args,
                &opts,
                local.core_func,
                marshal_plan.as_deref(),
            );
        }

        // ---- Params ----
        //
        // Compute the func's flat-param sequence + tuple layout, then
        // decide Flat vs Memory.
        let mut params_flat_types: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
        for (_, vt) in &func_ty.params {
            params_flat_types.append(&mut marshal::flatten_vt(&component, vt)?);
        }
        let (params_size, params_align) = params_tuple_layout(&component, &func_ty)?;
        let params_mode = flat_or_memory_params(&params_flat_types, params_size, params_align);

        // Wall 27: build the shared-registry ctx without holding any
        // guard. `ResourceCtx::with_registry` acquires + drops the
        // lock at every leaf handle op, so `call_realloc` and the
        // memory writes below run OUTSIDE any wasmcm-owned guard.
        // Guest canon-resource trampolines invoked during
        // `engine.call` can safely lock the same registry mid-call.
        let host_args: Vec<Value> = {
            let mut resources = marshal::ResourceCtx {
                resources: &self.resources,
                local_to_outer_res: None,
            };
            match params_mode {
                ParamMode::Flat => {
                    // M10 R3 (ADR-007) fast path — use the precompiled
                    // marshal plan when available. Byte-identical result
                    // to the interpreter path below; the win is a shorter
                    // per-call code path (no recursive `flatten_vt`, no
                    // per-label String allocation, no `CoreValue -> Value`
                    // intermediate Vec).
                    if let Some(plan) = marshal_plan.as_ref() {
                        plan::lower_via_plan(plan, args, &mut resources)?
                    } else {
                        let mut flat: Vec<CoreValue> = Vec::new();
                        for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                            let mut sub = marshal::lower_flat_value(
                                &component,
                                vt,
                                val,
                                engine,
                                opts.memory,
                                opts.realloc,
                                opts.string_encoding,
                                &mut resources,
                            )?;
                            flat.append(&mut sub);
                        }
                        marshal::to_host_values(flat)
                    }
                }
                ParamMode::Memory { size, align } => {
                    let memory = opts.memory.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "params spill to memory but no (memory) canon opt was declared".into(),
                        )
                    })?;
                    let realloc = opts.realloc.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "params spill to memory but no (realloc) canon opt was declared"
                                .into(),
                        )
                    })?;
                    let base = marshal::call_realloc(engine, realloc, align, size)?;
                    let mut cursor = base;
                    for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                        let fa = marshal_align(&component, vt)?;
                        let fs = marshal_size(&component, vt)?;
                        cursor = wasmcm_canonical::align_up(cursor, fa);
                        marshal::store_value_at(
                            &component,
                            vt,
                            val,
                            engine,
                            memory,
                            cursor,
                            realloc,
                            opts.string_encoding,
                            &mut resources,
                        )?;
                        cursor = cursor.saturating_add(fs);
                    }
                    #[allow(clippy::cast_possible_wrap)]
                    let ptr_arg = Value::I32(base as i32);
                    alloc::vec![ptr_arg]
                }
            }
        };

        // ---- Call ----
        //
        // Wall 27: the marshalling walk never held a wasmcm-owned
        // guard across `engine.call`; guest-side canon-resource
        // trampolines can freely lock the registry during this call
        // without contending with an outer walker.
        let host_results = engine.call(core_func, &host_args)?;

        // ---- Results ----
        let result_ty = func_ty.result.clone();
        let result_flat_types: Vec<wasmcm_canonical::CoreFlatType> = match &result_ty {
            None => Vec::new(),
            Some(vt) => marshal::flatten_vt(&component, vt)?,
        };
        let (results_size, results_align) = match &result_ty {
            None => (0, 1),
            Some(vt) => (
                marshal_size(&component, vt)?,
                marshal_align(&component, vt)?,
            ),
        };
        let results_mode = flat_or_memory_results(&result_flat_types, results_size, results_align);

        // Wall 27: same shape as the lower phase above. `ResourceCtx`
        // no longer borrows from a live guard; per-leaf locking sits
        // inside `with_registry`.
        let out: Vec<ComponentValue> = {
            let mut resources = marshal::ResourceCtx {
                resources: &self.resources,
                local_to_outer_res: None,
            };
            match (&result_ty, results_mode) {
                (None, _) => {
                    if !host_results.is_empty() {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "export '{name}' returned {n} core values but its component \
                             signature has no result",
                            n = host_results.len(),
                        )));
                    }
                    Vec::new()
                }
                (Some(vt), ParamMode::Flat) => {
                    // M10 R3 fast path (mirror of the lower side above).
                    // The plan's lift emits positional field labels;
                    // `plan::apply_result_labels` patches the declared
                    // labels back in from the func type so the caller-
                    // facing ComponentValue is bit-identical to the
                    // interpreter path.
                    if let Some(plan) = marshal_plan.as_ref() {
                        // R3: the plan pre-encoded declared field labels
                        // into the EnterRecord op, so the lifted value
                        // already carries the same labels the interpreter
                        // would produce; no post-lift walk needed.
                        let _ = vt;
                        if let Some(lifted) =
                            plan::lift_via_plan(plan, &host_results, &mut resources)?
                        {
                            alloc::vec![lifted]
                        } else {
                            alloc::vec![]
                        }
                    } else {
                        let core_vals = marshal::from_host_values(&host_results)?;
                        let mut cursor = 0usize;
                        let lifted = marshal::lift_flat_value(
                            &component,
                            vt,
                            &core_vals,
                            &mut cursor,
                            engine,
                            opts.memory,
                            opts.string_encoding,
                            &mut resources,
                        )?;
                        alloc::vec![lifted]
                    }
                }
                (Some(vt), ParamMode::Memory { .. }) => {
                    let memory = opts.memory.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "result spills to memory but no (memory) canon opt was declared"
                                .into(),
                        )
                    })?;
                    let ptr = match host_results.as_slice() {
                        [Value::I32(p)] => {
                            #[allow(clippy::cast_sign_loss)]
                            {
                                *p as u32
                            }
                        }
                        other => {
                            return Err(RuntimeError::Unsupported(alloc::format!(
                                "memory-mode result expects one i32 pointer, got {n} core values",
                                n = other.len()
                            )));
                        }
                    };
                    let lifted = marshal::load_value_at(
                        &component,
                        vt,
                        engine,
                        memory,
                        ptr,
                        opts.string_encoding,
                        &mut resources,
                    )?;
                    alloc::vec![lifted]
                }
            }
        };

        // ---- M5 post-return (delegated to caller) ----
        //
        // Per CanonicalABI.md §canon lift, when a lifted export
        // declares a `(post-return)` opt, the runtime MUST invoke
        // that func AFTER the caller has consumed the returned
        // values so the guest can reclaim any memory it realloc'd
        // for the return payload. The post-return receives the same
        // flat core values the lift returned.
        //
        // `call_export_core` returns the (func, flat_values) pair
        // for the caller to sequence — `call_export` fires it
        // immediately (automatic mode), while
        // `call_export_no_auto_post_return` stashes it as debt on the
        // instance (manual mode).
        let post_return_ctx = opts
            .post_return
            .map(|post_return_func| (post_return_func, host_results));

        Ok((out, post_return_ctx))
    }

    /// M12c call-export follow-up — dispatch loop for async lifts.
    ///
    /// The async lift ABI differs from the sync path on the return
    /// side only: the core func returns a single packed-i32 status
    /// word instead of a flat scalar / aggregate / memory-mode value.
    /// The lift's payload (if any) leaves the guest through the
    /// `task.return` trampoline, which stashes a `ComponentValue`
    /// into [`AsyncTaskTable`] out-of-band. This method:
    ///
    ///   1. Marshals params byte-identically to the sync path.
    ///   2. Invokes the async lift's core func, ignoring the packed
    ///      status word — the guest's own body-side `task.return`
    ///      call is the load-bearing signal.
    ///   3. Short-circuits when [`Self::task_return_completed`] fires,
    ///      which happens for any lift whose body invokes `task.return`
    ///      before returning to the runtime (the common M12c
    ///      "synchronous body" shape wit-bindgen 0.60 emits for an
    ///      `async fn` whose future resolves immediately).
    ///   4. If task.return has NOT fired after the initial call and a
    ///      callback is bound, drives the callback state machine per
    ///      the design doc §5.3 until [`Self::task_return_completed`]
    ///      goes true or the callback loop hits an unsupported wait
    ///      state (surfaced as a clean `Unsupported` diagnostic
    ///      naming the export).
    ///   5. Retrieves the value via [`Self::take_task_return`] and
    ///      wraps it as the lifted result.
    ///
    /// Non-goals for this M12c-follow-up implementation (per design
    /// §10): interleaved subtasks, backpressure-triggered pauses,
    /// host-initiated cancellation, stream reads inside the lift
    /// body, and lifts with `opts.callback = None` (rejected with an
    /// Unsupported diagnostic — every wit-bindgen 0.60 async emit
    /// pairs `async_` with a callback).
    ///
    /// # `post_return` on async lifts
    ///
    /// Refused for M12c: no fixture covers the async lifecycle point
    /// for `post_return` and defaulting to the sync path's timing
    /// (after caller consumes the value) is a guess. Surfaces as an
    /// explicit `Unsupported` diagnostic if a component declares
    /// `async_ + post_return`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn call_export_async_core(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        component: &Arc<Component>,
        func_ty: &FuncType,
        args: &[ComponentValue],
        opts: &ResolvedCanonOpts,
        core_func: FuncHandle,
        marshal_plan: Option<&plan::MarshalPlan>,
    ) -> Result<CallExportCoreOutcome, RuntimeError> {
        // §10 non-goal 5: refuse async lifts without a callback. wit-
        // bindgen 0.60 always pairs `async_` with `callback`; a lift
        // declaring `async_ = true, callback = None` is a producer-
        // side error we can't drive the state machine for.
        let callback = opts.callback.ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "export '{name}' declares opts.async_ (or opts.always_task_return) but no \
                 opts.callback — the M12c call-export loop needs the callback to sequence \
                 the async state machine. wit-bindgen 0.60 pairs both; a lift with async \
                 but no callback is a producer-side error."
            ))
        })?;

        // §10 non-goal (post-return): refuse until the async lifecycle
        // point for post_return is fixture-verified. Sync path invokes
        // post_return after caller consumes; whether the async path
        // fires at the same point (after `take_task_return`) is a
        // Canon-spec-defined assumption not yet exercised.
        if opts.post_return.is_some() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "export '{name}' declares opts.async_ + opts.post_return: async post_return \
                 follow-up not wired in this M12c pass — no fixture covers the lifecycle \
                 timing. Sync post_return works; async is deferred."
            )));
        }

        // Tier-B: allocate a fresh task id and mark it current for the
        // whole lift + callback loop. Every `context.set`/`context.get`
        // from the guest keys against this id via the trampolines
        // synthesized in `synthesize_context_{get,set}_trampoline`, so
        // a JSPI-driven callback re-entry that unwinds the wasm-cm
        // host stack still reads the pointer the lift stashed. Task-#14
        // audit's per-lift reset is subsumed by this begin/end pair.
        //
        // Scope guard ends the task on any exit path (success, `?`
        // error, or the callback-cap timeout) — leaving a task
        // in-flight would cause the next call_export_async_core to
        // trip `begin_task`'s single-task-per-runtime debug_assert.
        let _task_id = self.async_task.lock().begin_task();
        let _task_guard = AsyncTaskGuard {
            table: Arc::clone(&self.async_task),
        };

        // ---- Params (byte-identical to the sync path in
        // `call_export_core`) ----
        let mut params_flat_types: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
        for (_, vt) in &func_ty.params {
            params_flat_types.append(&mut marshal::flatten_vt(component, vt)?);
        }
        let (params_size, params_align) = params_tuple_layout(component, func_ty)?;
        let params_mode = flat_or_memory_params(&params_flat_types, params_size, params_align);

        let host_args: Vec<Value> = {
            let mut resources = marshal::ResourceCtx {
                resources: &self.resources,
                local_to_outer_res: None,
            };
            match params_mode {
                ParamMode::Flat => {
                    if let Some(plan) = marshal_plan {
                        plan::lower_via_plan(plan, args, &mut resources)?
                    } else {
                        let mut flat: Vec<CoreValue> = Vec::new();
                        for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                            let mut sub = marshal::lower_flat_value(
                                component,
                                vt,
                                val,
                                engine,
                                opts.memory,
                                opts.realloc,
                                opts.string_encoding,
                                &mut resources,
                            )?;
                            flat.append(&mut sub);
                        }
                        marshal::to_host_values(flat)
                    }
                }
                ParamMode::Memory { size, align } => {
                    let memory = opts.memory.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "async-lift params spill to memory but no (memory) canon opt was declared".into(),
                        )
                    })?;
                    let realloc = opts.realloc.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "async-lift params spill to memory but no (realloc) canon opt was declared"
                                .into(),
                        )
                    })?;
                    let base = marshal::call_realloc(engine, realloc, align, size)?;
                    let mut cursor = base;
                    for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                        let fa = marshal_align(component, vt)?;
                        let fs = marshal_size(component, vt)?;
                        cursor = wasmcm_canonical::align_up(cursor, fa);
                        marshal::store_value_at(
                            component,
                            vt,
                            val,
                            engine,
                            memory,
                            cursor,
                            realloc,
                            opts.string_encoding,
                            &mut resources,
                        )?;
                        cursor = cursor.saturating_add(fs);
                    }
                    #[allow(clippy::cast_possible_wrap)]
                    let ptr_arg = Value::I32(base as i32);
                    alloc::vec![ptr_arg]
                }
            }
        };

        // ---- Initial async-lift invocation ----
        //
        // Return convention per Canon.md §Async lift is a single packed
        // i32 whose low bits carry a `SubtaskState`-shaped code and
        // whose high bits carry a waitable handle when the state is a
        // wait state. The `RETURNED` state carries handle=0 because the
        // runtime consults `AsyncTaskTable::take_return_value` for the
        // payload; the design doc's earlier "three-word return"
        // description was pre-verification and is retracted in §15.1
        // of `docs/m12c-call-export-async-lift.md`.
        //
        // We don't currently unpack the status word: for the M12c
        // single-task synchronous body shape (the only shape this pass
        // covers — see §10 non-goals for what's out of scope), the
        // guest's lift body invokes `task.return` before returning, so
        // `task_return_completed()` is `true` after this call and the
        // callback loop below no-ops on iteration 1. Documenting the
        // packed-status semantics here so a future extension for
        // scheduler-driven bodies has the wire evidence in reach.
        let _packed_status = engine.call(core_func, &host_args)?;

        // ---- Callback state-machine loop ----
        //
        // Per design doc §5.3: check `task_return_completed` first. In
        // the M12c synchronous-body shape (foo/bar in the fixture,
        // counter's mount/command in the parent's guest) this short-
        // circuits on iteration 1 and the callback is never invoked.
        //
        // Otherwise, decode the callback's return code and dispatch
        // the next event accordingly. wit-bindgen 0.44 encodes the
        // guest's next-state request in the return word:
        //
        //   low 4 bits: CALLBACK_CODE_{EXIT, YIELD, WAIT, POLL}
        //   high bits (WAIT/POLL only): waitable-set handle to wait on
        //
        // Per `~/.cargo/registry/.../wit-bindgen-rt-0.44.0/src/async_support.rs`
        // lines 306-309. The callback ABI is `(event: i32,
        // waitable_handle: i32, code: i32) -> i32` per
        // `docs/m12c-call-export-async-lift.md` §15.2 (wire-verified).
        //
        // Actions:
        //   * EXIT → break; the guest is done (task.return likely
        //     already fired, or the guest is exiting from a cancel).
        //   * YIELD → re-invoke with EVENT_NONE (waker-driven self-
        //     reschedule); resets the consecutive-NONE cap.
        //   * WAIT | POLL → extract set handle, drain the local wake
        //     queue for that set (populated by `fire_wake_on_sets`).
        //     If a wake is ready, re-invoke with (ordinal, waitable,
        //     code). If empty on WAIT, we have no scheduler on the
        //     stack — refuse with a diagnostic. If empty on POLL,
        //     tick EVENT_NONE (POLL asks "is anything ready?" and
        //     tolerates "no").
        //
        // The cap counts CONSECUTIVE EVENT_NONE ticks without
        // progress — YIELD and wake-fed WAIT/POLL don't trip it.
        // Prevents both hangs and misclassification of legitimate
        // event-driven progress.
        //
        // Constants match wit-bindgen-rt 0.44:
        const CALLBACK_CODE_EXIT: i32 = 0;
        const CALLBACK_CODE_YIELD: i32 = 1;
        const CALLBACK_CODE_WAIT: i32 = 2;
        const CALLBACK_CODE_POLL: i32 = 3;
        const CALLBACK_CODE_MASK: i32 = 0xf;
        const CONSECUTIVE_NONE_CAP: u32 = 8;

        let mut consecutive_none: u32 = 0;
        // Prime with EVENT_NONE — wit-bindgen's `start_task` also
        // begins with EVENT_NONE from its inline callback invocation
        // (async_support.rs:374), so this matches the shape the guest
        // already saw when its wrapper returned control to us.
        #[allow(clippy::cast_possible_wrap)]
        let mut next_event: (i32, i32, i32) = (waitable_event::NONE as i32, 0, 0);
        while !self.task_return_completed() {
            let cb_rets = engine.call(
                callback,
                &[
                    Value::I32(next_event.0),
                    Value::I32(next_event.1),
                    Value::I32(next_event.2),
                ],
            )?;
            let cb_ret = match cb_rets.first() {
                Some(Value::I32(x)) => *x,
                _ => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}': async callback returned no i32 (got {n} values)",
                        n = cb_rets.len(),
                    )));
                }
            };
            match cb_ret & CALLBACK_CODE_MASK {
                CALLBACK_CODE_EXIT => break,
                CALLBACK_CODE_YIELD => {
                    #[allow(clippy::cast_possible_wrap)]
                    {
                        next_event = (waitable_event::NONE as i32, 0, 0);
                    }
                    consecutive_none = 0;
                }
                code @ (CALLBACK_CODE_WAIT | CALLBACK_CODE_POLL) => {
                    #[allow(clippy::cast_sign_loss)]
                    let set_handle = (cb_ret >> 4) as u32;
                    match self.drain_wake_for_set(set_handle) {
                        Some((ordinal, waitable, payload_code)) => {
                            #[allow(clippy::cast_possible_wrap)]
                            {
                                next_event = (
                                    ordinal as i32,
                                    waitable as i32,
                                    payload_code as i32,
                                );
                            }
                            consecutive_none = 0;
                        }
                        None if code == CALLBACK_CODE_POLL => {
                            #[allow(clippy::cast_possible_wrap)]
                            {
                                next_event = (waitable_event::NONE as i32, 0, 0);
                            }
                            consecutive_none = consecutive_none.saturating_add(1);
                        }
                        None => {
                            return Err(RuntimeError::Unsupported(alloc::format!(
                                "export '{name}': callback requested WAIT on set \
                                 0x{set_handle:x} with no wake ready and no scheduler on the \
                                 stack. M12e-beta.4 follow-up. See \
                                 docs/m12c-call-export-async-lift.md §15.8."
                            )));
                        }
                    }
                }
                other => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}': callback returned unknown code {other} (raw \
                         cb_ret=0x{cb_ret:x}); wit-bindgen-rt 0.44 defines EXIT=0, \
                         YIELD=1, WAIT=2, POLL=3."
                    )));
                }
            }
            if consecutive_none >= CONSECUTIVE_NONE_CAP {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}': {CONSECUTIVE_NONE_CAP} consecutive EVENT_NONE polls \
                     without task.return or a wake — guest appears stuck. Suggests a \
                     wake source (host stream.write, subtask return) never fired."
                )));
            }
        }

        // ---- Take the captured task.return payload ----
        //
        // `synthesize_task_return_trampoline` (`lib.rs:8017`) captured
        // a fully-lifted `ComponentValue` into `AsyncTaskTable` when
        // the guest called `task.return` from the lift body — no
        // additional marshalling is needed here.
        //
        // A lift declaring `always_task_return = true` MUST invoke
        // `task.return` before returning; a lift with `async_ = true`
        // that returns unit-shaped may skip `task.return` entirely.
        // We treat "no capture and no declared result" as an empty
        // return; "no capture but a declared result" is a guest bug
        // (the lift finished without producing the value it promised)
        // and surfaces as an `Unsupported` diagnostic naming the export.
        let captured = self.take_task_return();
        let out: Vec<ComponentValue> = match (func_ty.result.as_ref(), captured) {
            (None, None) => Vec::new(),
            (Some(_), Some(v)) => alloc::vec![v],
            (Some(vt), None) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}': async lift declared result type {vt:?} but never \
                     called `task.return` before completion — either the guest body \
                     exited without producing the promised value or the task.return \
                     trampoline is not synthesised on this instance"
                )));
            }
            (None, Some(_)) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}': async lift declared no result type but the guest \
                     called `task.return` with a value — producer-side type mismatch"
                )));
            }
        };

        // No post-return on async lifts (refused above).
        Ok((out, None))
    }
}
