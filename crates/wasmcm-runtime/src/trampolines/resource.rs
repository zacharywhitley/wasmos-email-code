//! `canon resource.*` trampolines — new, drop, rep.
//!
//! Extracted from `trampolines/mod.rs` as part of the sibling-split
//! reorganisation. See the module docstring on `trampolines/mod.rs`
//! for the parent structural review reference.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_host_api::{engine::HostFuncCallback, FuncHandle, HostEngine, Value};
use wasmcm_ir::{Component, TypeIdx};

use crate::{
    read_handle_arg, read_rep_arg, rep_value_to_core, resource_rep_core_ty, trace_record,
    InstanceResources, Runtime, RuntimeError,
};

impl<E: HostEngine> Runtime<E> {
    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon resource.new T`.
    ///
    /// Guest-visible signature is `[rep: rep_core_ty] -> [handle: i32]`;
    /// the callback locks the shared registry, mints a fresh owning
    /// handle stamped with this instance's [`InstanceOwner`], and
    /// returns the packed handle as an `i32`.
    ///
    /// wit-bindgen 0.36+ carryover — before this arm existed, hitting
    /// a `canon resource.new` in a core-func slot surfaced as an
    /// `Unsupported` synthesis error even at instantiate time, blocking
    /// the P3 adapter-component parse-and-instantiate probe.
    ///
    /// # Wire convention
    ///
    /// wit-bindgen 0.36-emitted guest code stores the returned wire
    /// verbatim and dereferences it directly as a `*mut T` (the `rep`
    /// value it just passed in — typically a `Box::into_raw` pointer)
    /// — the generated bodies never call `[resource-rep]` and never
    /// import it. Confirmed empirically by tracing the wasi-p2-fs
    /// shim's `descriptor.get-type` / `.get-flags` bodies (they
    /// `i32.load` at `wire + 0` for the `Kind` discriminant, `+12`
    /// for the flags byte — layout of the Rust `DescriptorImpl`).
    ///
    /// So this trampoline must return the *rep itself* as the wire
    /// under `[resource-new]` — otherwise the shim treats a
    /// packed-slot-generation handle as if it were a pointer and
    /// reads garbage from low memory (address 0..0x100000 is all
    /// zeros pre-data-segment, so a small handle like `1` silently
    /// resolves to `Kind::Preopen { index: 0 }` on every method
    /// call, which explains why `open-at` returns a wire that later
    /// resolves to the preopen — the M6 no-registry counter fixture
    /// happens to pass because its own reps are the same small ints
    /// as the packed handles).
    ///
    /// The registry entry is still minted so `resource_live_count`
    /// and the M6/M7 defined-resource paths continue to book-keep.
    /// The handle numeric value is intentionally discarded here —
    /// the wire is the rep, and `adopt_wire_handle` / `wire_of_by_id`
    /// on the LIFT/LOWER side of the wac boundary already pass raw
    /// values through for imported-resource conduits.
    ///
    /// §16.9.1 (M16 wasi:nn wac-plug crossing fix): the a55c9e4
    /// rep-on-wire convention above is the wit-bindgen 0.36
    /// dialect. wit-bindgen 0.44+ generates a symmetric
    /// `T::_resource_new(rep)` / `T::_resource_rep(handle)` pair
    /// where the guest STORES the trampoline's return value as an
    /// opaque handle-index and re-hands it to
    /// `[resource-rep]` on later methods to reach the rep. If the
    /// component imports `[resource-rep]T` (detected via
    /// [`InstanceResources::is_handle_on_wire_dialect`], populated at
    /// instance build from `component.canon`), return the
    /// handle-index instead so the guest's stored value round-trips
    /// through `resource.rep` correctly. Without this switch, a
    /// wac-plug crossing where the smoke consumer passes a tensor
    /// back to the satisfier's `compute` traps at
    /// `[resource-rep]tensor(handle=rep)` — rep unpacks as
    /// `(slot=rep&0xFFFF, gen=rep>>16)` and the satisfier's tensor
    /// table (2 entries) has no such slot.
    pub(crate) fn synthesize_resource_new_trampoline(
        &mut self,
        component: &Component,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let rep_ty = resource_rep_core_ty(component, target)?;
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![rep_ty],
            results: alloc::vec![wasmcm_host_api::ValType::I32],
        };
        // Session-14: resolve `target` to a `ResourceId` at synth
        // time via THIS instance's own map. Capturing the id (not the
        // TypeIdx) means the closure never consults `type_idx_to_id`
        // at all — and a nested shim's trampoline lands in the
        // outer's shared table without ever going through a
        // registry-scoped TypeIdx map.
        let id = resources.resource_id(target)?;
        // §16.9.1: capture the dialect flag at synth time; the
        // component's canon list is immutable-after-parse, so this
        // decision is stable for the lifetime of the trampoline.
        let handle_on_wire = resources.is_handle_on_wire_dialect(id);
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let rep_u64 = read_rep_arg(args, rep_ty).map_err(wasmcm_host_api::Error::Invalid)?;
                // §15.9 trace op 18: resource.new entry (task=target,
                // slot=0, value=rep_u64 as guest sees it).
                trace_record(18, target.0, 0, rep_u64);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let handle = reg.new_own(id, rep_u64).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon resource.new trampoline: {e}"
                    )))
                })?;
                // §15.9 trace op 19: resource.new result (task=target,
                // slot=minted_handle, value=rep_u64 stored).
                trace_record(19, target.0, handle.as_u32(), rep_u64);
                if handle_on_wire {
                    // §16.9.1: dialect 2 (wit-bindgen 0.44+). Return the
                    // handle-index; the guest stores it and re-hands
                    // it to `[resource-rep]` on later methods.
                    #[allow(clippy::cast_possible_wrap)]
                    Ok(alloc::vec![Value::I32(handle.as_u32() as i32)])
                } else {
                    // §15.9 a55c9e4: dialect 1 (wit-bindgen 0.36). The
                    // guest treats the wire as the rep pointer and
                    // never calls `[resource-rep]`.
                    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
                    Ok(alloc::vec![Value::I32(rep_u64 as u32 as i32)])
                }
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon resource.drop T`.
    ///
    /// Guest-visible signature is `[handle: i32] -> []`. The callback
    /// locks the shared registry and consumes the entry via
    /// [`CanonResourceRegistry::drop_own`] — which performs the
    /// ownership + stale-generation + outstanding-borrow checks. If
    /// the resource type declared a `(dtor F)` at parse time, the drop
    /// synthesised here still succeeds *without* firing the dtor: dtor
    /// invocation from inside a `HostFuncCallback` closure would
    /// require re-entering [`HostEngine::call`] mid-callback, which is
    /// not universally supported across engine adapters. The dtor
    /// still fires on the host-driven [`RuntimeInstance::drop_resource`]
    /// path. This gap is documented on the field docstring of
    /// [`RuntimeInstance::resource_dtors`] and by
    /// `CanonResourceRegistry::drop_own`.
    pub(crate) fn synthesize_resource_drop_trampoline(
        &mut self,
        _component: &Component,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: Vec::new(),
        };
        // Session-14: resolve `target` at synth time via THIS
        // instance's own map. Capturing the id shields the closure
        // from cross-instance TypeIdx collisions in a parent-shared
        // registry composition. See the synth-time resolution note
        // on `synthesize_resource_new_trampoline`.
        let id = resources.resource_id(target)?;
        // §16.9.1: capture THIS instance's owner (not the shared
        // registry's) so the drop's ownership check names the
        // satisfier when a satisfier's guest drops a self-minted
        // resource under wac-plug composition. See
        // [`InstanceResources::owner`].
        let caller = resources.owner;
        let registry = resources.registry.clone();
        // nm3 (F2 landing): Arc-clone of the per-instance observer
        // map. The trampoline consults it AFTER the drop finishes
        // (see the fire block below the match) so late registrations
        // — a JS driver wiring observers up after
        // `instantiateWithImports` returned — are visible to every
        // subsequent drop, even though the trampoline itself was
        // synthesised at instantiate time.
        let observers = resources.imported_drop_observers.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_handle_arg(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // §15.9 trace op 22: resource.drop entry.
                trace_record(22, target.0, handle.as_u32(), 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let mut reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (mut): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                // nm3: track whether this drop was "effective" — a
                // successful reclaim or the Wall-15 SlotOutOfBounds
                // spec-defined no-op. Both cases mean the guest is
                // done with this handle from the caller-visible
                // perspective, so the imported-resource-drop observer
                // fires for both. StaleHandle / OutstandingBorrows /
                // WrongOwner do NOT fire the observer — those arms
                // reject the drop and the handle stays live.
                let effective_drop;
                match reg.drop_own_by(id, handle, caller) {
                    Ok(_) => {
                        effective_drop = true;
                    }
                    // Wall 15: `SlotOutOfBounds` on canon.resource.drop
                    // is the wac-composed shim stack's borrow-cleanup
                    // arm — a wit-bindgen-emitted `Drop` on a Rust
                    // `Descriptor` / `TerminalOutput` etc. runs
                    // `[resource-drop]X(handle)` at scope-close time.
                    // Under the M6 shortcut the wire between the
                    // caller-side canon-lower and the shim's
                    // canon-lift carries the underlying `rep`, not the
                    // table's handle-index — the shim's Rust struct
                    // stores that rep as `.handle` and hands it to the
                    // drop trampoline. The shared resource table has
                    // no entry at that slot ordinal (it was never
                    // minted through `canon.resource.new`), so a
                    // strict drop traps with `SlotOutOfBounds` and
                    // aborts the pipeline mid-cleanup — even though
                    // the spec's `canon.resource.drop` on a borrowed
                    // handle is defined as a no-op that just removes
                    // the borrow marker.
                    //
                    // Treat `SlotOutOfBounds` as that spec-defined
                    // no-op. `StaleHandle` (generation mismatch) still
                    // traps — that arm names a genuine double-drop /
                    // forged-handle bug the diagnostic must surface.
                    // `OutstandingBorrows` and `WrongOwner` likewise
                    // still trap — those arms are the M7 cross-instance
                    // enforcement that this shortcut does not weaken.
                    Err(RuntimeError::Resource(
                        wasmcm_resources::ResourceError::SlotOutOfBounds { .. },
                    )) => {
                        // Wall-15 spec-defined no-op — still an
                        // effective drop from the guest's perspective.
                        effective_drop = true;
                    }
                    Err(e) => {
                        let live = reg.live_count(id);
                        let raw = handle.as_u32();
                        return Err(wasmcm_host_api::Error::Trap(
                            wasmcm_host_api::TrapCode::Other(alloc::format!(
                                "canon resource.drop trampoline: {e} \
                                 (target=type_idx#{ti}, resource_id={id:?}, \
                                 handle_raw={raw}, live_before={live})",
                                ti = target.0,
                            )),
                        ));
                    }
                }
                // Release the registry lock BEFORE firing the
                // observer. A well-behaved observer that reaches back
                // into the runtime (e.g. queries `live_count` for
                // telemetry, or drops a *different* resource on a
                // notification of THIS one) would otherwise deadlock
                // against the very lock we still hold.
                drop(reg);
                if effective_drop {
                    // Short critical section: clone the Arc, release
                    // the observers lock, then invoke outside. The
                    // observer itself may re-enter the observers map
                    // (registering / unregistering for a different
                    // ResourceId) without deadlocking on this same
                    // lock.
                    let observer = observers.try_lock().and_then(|map| map.get(&id).cloned());
                    if let Some(cb) = observer {
                        cb(handle);
                    }
                }
                Ok(Vec::new())
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }

    /// Synthesise a `HostFuncCallback`-backed trampoline for
    /// `canon resource.rep T`.
    ///
    /// Guest-visible signature is `[handle: i32] -> [rep: rep_core_ty]`.
    /// Locks the shared registry, reads the entry's `rep_value`, and
    /// returns it in the appropriate core-Wasm value shape.
    pub(crate) fn synthesize_resource_rep_trampoline(
        &mut self,
        component: &Component,
        target: TypeIdx,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        let rep_ty = resource_rep_core_ty(component, target)?;
        let core_ty = wasmcm_host_api::FuncType {
            params: alloc::vec![wasmcm_host_api::ValType::I32],
            results: alloc::vec![rep_ty],
        };
        // Session-14: same rationale as
        // `synthesize_resource_new_trampoline` — resolve at synth
        // time so the closure only touches the shared tables via a
        // known-good id.
        let id = resources.resource_id(target)?;
        let registry = resources.registry.clone();
        let callback: HostFuncCallback = Arc::new(
            move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
                let handle = read_handle_arg(args).map_err(wasmcm_host_api::Error::Invalid)?;
                // §15.9 trace op 20: resource.rep entry.
                trace_record(20, target.0, handle.as_u32(), 0);
                // Wall 27: try_lock — see canon-lower memfree trampoline for
                // the shared-registry re-entry story.
                let reg = registry.try_lock().ok_or_else(|| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(
                        alloc::string::String::from(
                            "wall27: canon-resource trampoline (ref): resource registry contended — outer marshalling holds the lock across a JSPI yield",
                        ),
                    ))
                })?;
                let rep = reg.rep(id, handle).map_err(|e| {
                    wasmcm_host_api::Error::Trap(wasmcm_host_api::TrapCode::Other(alloc::format!(
                        "canon resource.rep trampoline: {e}"
                    )))
                })?;
                // §15.9 trace op 21: resource.rep result — the rep the
                // guest gets back for its handle.
                trace_record(21, target.0, handle.as_u32(), rep);
                Ok(alloc::vec![rep_value_to_core(rep, rep_ty)])
            },
        );
        self.engine
            .create_host_func(core_ty, callback)
            .map_err(RuntimeError::Engine)
    }
}
