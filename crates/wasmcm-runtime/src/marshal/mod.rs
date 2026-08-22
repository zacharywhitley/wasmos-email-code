//! Recursive Component-Model value marshalling for Milestone 4.
//!
//! The M3 runtime handled twelve scalar arms end-to-end by delegating
//! to [`wasmcm_canonical::flat_lift`] / [`wasmcm_canonical::flat_lower`]
//! for a single flat slot. M4 grows that surface to the full aggregate
//! vocabulary. That growth cannot happen at the canonical-ABI layer
//! alone: strings and lists need access to guest linear memory (via the
//! canon-opt `(memory M)`) and to a caller-supplied allocator (via
//! `(realloc R)`), neither of which the pure canonical crate can
//! materialise on its own.
//!
//! This module owns that bridge. It walks the [`wasmcm_ir::ValType`]
//! shape of a func's params / results, dispatches each leaf to either
//! the canonical scalar helpers or to engine-mediated memory ops, and
//! produces `Vec<CoreValue>` sequences that the runtime feeds to
//! [`wasmcm_host_api::HostEngine::call`].
//!
//! # Flat vs memory conventions
//!
//! For arg / result *packing*:
//! - A func's params or results ride *flat* when their concatenated
//!   flat sequence fits inside [`wasmcm_canonical::MAX_FLAT_PARAMS`] /
//!   [`wasmcm_canonical::MAX_FLAT_RESULTS`]. Each flat slot is one
//!   core arg or result.
//! - When they don't fit, the params / results *spill* into linear
//!   memory as a single tuple, and the flat wire carries just one
//!   pointer.
//!
//! For individual *aggregate values*, we always recurse structurally —
//! a `record { x: f32, y: f32 }` param whose function's overall params
//! ride flat still lowers to its two `f32` slots via
//! [`lower_flat_value`]. Strings and lists within a flat param
//! contribute their `(ptr, len)` pair after the payload has been
//! realloc'd + written into guest memory.
//!
//! # Engine access
//!
//! The runtime's canonical helpers take `&mut [u8]` slices for memory
//! access, but wasmcm's [`HostEngine`] surface exposes only bulk
//! `memory_read` / `memory_write` calls (adapters like wasmtime cannot
//! hand out a raw mutable slice into guest memory across a
//! `Func::call`). Rather than shoehorn the canonical helpers around
//! that mismatch, this module implements load / store directly against
//! the engine methods for every aggregate variant we support at M4.

use alloc::borrow::Cow;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use wasmcm_canonical::{
    align_up, alignment, alignment_list, alignment_of_enum, alignment_of_flags,
    alignment_of_record, alignment_of_tuple, alignment_of_variant, discriminant_size, flatten,
    flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple, flatten_variant,
    size_of, size_of_enum, size_of_flags, size_of_list, size_of_record, size_of_tuple,
    size_of_variant, variant_payload_offset, CanonError, ComponentValue, CoreFlatType,
    CoreValue, FieldLayout, ResourceHandle, StringEncoding, CANON_ABI_MAX_STRING_BYTES, UTF16_TAG,
};
use wasmcm_host_api::{FuncHandle, HostEngine, MemoryHandle, Value};
use wasmcm_ir::{
    Component, DefValType, PrimValType, RecordField, ResourceId, ResourceType, TypeDef, TypeIdx,
    ValType, VariantCase,
};
use crate::{CanonResourceRegistry, RuntimeError};
#[cfg(test)]
use crate::SharedResourceRegistry;

// Sibling submodules (extracted from this file across a series of
// mechanical splits; boundaries follow the `// ---` section headers
// in the source). `pub(crate) use` at the bottom of each block
// keeps every `crate::marshal::foo` external reference resolvable
// without touching the ~120 call sites across 17 files.
mod guards;
pub(crate) use guards::resolve_local_or_outer_public;
mod string_codec;
pub(crate) use string_codec::{call_realloc, decode_string, encode_string};
mod layout;
pub(crate) use layout::{align_of_vt, flatten_vt, size_of_vt};
// Cross-module private helpers layout.rs owns but the residual mod.rs
// body still consumes (both moved to `pub(super)` at the site).
use layout::{
    field_layout_vt, record_field_layouts, resolve_def,
    result_case_layouts, tuple_element_layouts, variant_case_flats,
    variant_payload_layouts,
};
mod layout_local;
pub(crate) use layout_local::{align_of_vt_local, resolve_resource_id_local, size_of_vt_local};
use layout_local::{
    def_kind_str, label_of, variant_case_flats_local, variant_case_index,
    variant_payload_layouts_local,
};
mod lower_flat;
pub(crate) use lower_flat::lower_flat_value;
use lower_flat::{
    cv_to_host, host_to_cv, resolve_labels, scalar_lower, type_mismatch,
    unsupported_missing, unsupported_overflow,
};
mod lift_flat;
pub(crate) use lift_flat::lift_flat_value;
use lift_flat::{handle_slot_i32, pair_i32};
mod memory;
pub(crate) use memory::{load_value_at, store_value_at};
use memory::{load_list, load_string};
mod holdout3_memfree;
pub(crate) use holdout3_memfree::{
    flatten_vt_local, is_flat_only_type, lift_flat_component_value_memfree,
    lower_flat_component_value_memfree,
};
mod holdout3_memfull;
pub(crate) use holdout3_memfull::{
    call_realloc_dyn, lift_flat_component_value_memfull, load_string_dyn,
    load_value_at_dyn, lower_flat_component_value_memfull, store_value_at_dyn,
};

/// §16.9.3 (M16 wasi:nn wac-plug crossing fix, output-return direction):
/// distinguishes `own<T>` from `borrow<T>` at the LOWER-into-definer
/// wire boundary so `ResourceCtx::wire_of` / `wire_of_by_id` can pick
/// the wit-bindgen 0.44+ dialect the callee's export dispatch expects.
///
/// Under the M16.9.1 handle-on-wire dialect (`[resource-rep]T` present
/// in the definer's canon table), wit-bindgen 0.44+ generates two
/// distinct wire conventions for the exporter's method-arg lift:
///
/// - `own<T>` → guest lifts via `T::from_handle(HANDLE)` and stores
///   the handle in a `_rt::Resource<T>` field. Later `_resource_rep`
///   is invoked on demand. Wire must carry the packed
///   [`ResourceHandle::as_u32`].
/// - `borrow<T>` → guest lifts via `TBorrow::lift(REP as usize)` and
///   uses the wire value DIRECTLY as `*mut _TensorRep<T>`. Wire must
///   carry the guest's rep pointer (looked up via the shared registry).
///
/// The M16.9.1 fix keyed off `Canon::ResourceRep(t)` alone and applied
/// handle-on-wire uniformly — which fixed the OWN direction (the
/// wac-plugged smoke consumer's `compute(inputs: list<own<tensor>>)`
/// input crossing) but broke the BORROW direction (the smoke consumer's
/// `[method]tensor.dimensions(self: borrow<tensor>)` output round-trip,
/// where the satisfier's `TensorBorrow::lift(HANDLE)` reads an
/// AdapterTensor at handle-index 65537 = `<slot=1, gen=1>` — a low
/// wasm-memory address that decodes as a default-initialised struct).
///
/// Consulted only under `!is_imported_resource(id) &&
/// is_handle_on_wire_dialect(id)` — the dialect-1 (wit-bindgen 0.36
/// rep-on-wire) path returns REP for both kinds unchanged, and the
/// imported-scope pass-through never touches the definer's rep table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WireKind {
    /// `own<T>` — ownership transfer to the callee. Callee's guest
    /// receives the packed handle via `T::from_handle(HANDLE)`.
    Own,
    /// `borrow<T>` — reference-only. Callee's guest receives the raw
    /// rep pointer via `TBorrow::lift(REP as usize)`.
    Borrow,
}

/// M6 resource-lift/lower bag threaded through every recursive
/// marshalling call. Holds a shared reference to the per-instance
/// [`SharedResourceRegistry`] so leaf handle ops can lock, mutate,
/// and immediately release — every access is a single
/// [`Self::with_registry`] call.
///
/// # Wall 27 (release the guard across `engine.call`)
///
/// Previous shape held `&'a mut CanonResourceRegistry` fields
/// (`tables`, `type_idx_to_id`, `owner`) borrowed from a
/// [`nospin::MutexGuard`](crate::nospin::MutexGuard) that the
/// trampoline / outer-lower callsite held for the whole marshalling
/// walk. That held the guard across every `engine.call(realloc)` the
/// walker fired for `string` / `list<T>` payloads — on the
/// `wasm32-unknown-unknown` JSPI build, the outer wasm activation
/// then parked lock-held while a fresh `dispatch-host-callback`
/// activation tried to re-lock the same registry and tripped the
/// `nospin::Mutex` re-entry panic.
///
/// The refactor moved every registry touch behind [`Self::with_registry`]
/// (which locks, calls the closure, drops the guard on the closure's
/// return path), leaving `call_realloc` and the memory ops naturally
/// outside any live guard. `engine.call` is now always invoked with
/// no wasmcm-owned lock held; a JSPI yield mid-realloc still parks
/// the outer activation, but the incoming re-entry can freshly lock
/// the registry without contending.
///
/// # Wall 12 (interface-local resource identity)
///
/// [`Self::local_to_outer_res`] carries the per-local-slot outer
/// [`TypeIdx`] preimage populated by [`crate::resolve_interface_func_slot`]
/// when the wall-7 lift-to-lower adapter synthesises its trampoline.
/// The interface's `type (sub resource)` exports land as `None`
/// bodies in `local_types`; their outer counterpart is an
/// `Alias::InstanceExport { sort: Type, instance, name }` slot in
/// the enclosing component's `types_by_idx`, and only that outer
/// slot is keyed in the registry's `type_idx_to_id`. Without the
/// preimage mapping the adapter walker would see a
/// `DefValType::Own(TypeIdx(k))` whose `k` is a local index
/// colliding with an unrelated outer slot, surfacing as
/// `UnknownResourceType` at call time.
///
/// Non-wall-7 call sites pass `None` — no local-space Refs reach
/// [`resolve_resource_id_local`], the outer's `type_idx_to_id` is
/// authoritative.
///
/// At M6 the wire's `i32` for `own<T>` / `borrow<T>` is translated
/// to and from the underlying `rep_value` inside the runtime: the
/// guest core func sees the rep, the host sees a
/// [`ComponentValue::Own`] / [`ComponentValue::Borrow`] wrapping the
/// runtime-allocated [`ResourceHandle`]. This diverges from the
/// pure Canonical-ABI story (where the guest sees the handle and
/// calls `canon resource.rep` to reach the rep) but keeps the fixture
/// hand-authorable — the full guest-side canon-builtin import wiring
/// lands with the M7 cross-component transfer round.
pub(crate) struct ResourceCtx<'a> {
    /// Per-instance resource-side context — shared registry (locked
    /// in tight scopes via [`Self::with_registry`]) plus this
    /// instance's own `TypeIdx` → [`ResourceId`] map. Session-14
    /// moved the map off the shared registry so shim / outer TypeIdx
    /// spaces are structurally isolated across a parent-shared
    /// composition (see [`InstanceResources`]).
    pub(crate) resources: &'a crate::InstanceResources,
    /// Wall 12: interface-local slot → outer [`TypeIdx`] preimage. See
    /// the type-level doc for the wac-composed shim shape that
    /// motivates it. `None` (the historical shape) short-circuits
    /// [`resolve_resource_id_local`] to the outer-only lookup path.
    pub(crate) local_to_outer_res: Option<&'a [Option<TypeIdx>]>,
}

impl ResourceCtx<'_> {
    /// Wall 27: lock the shared registry, run `f`, drop the guard on
    /// return. Every leaf handle op goes through here so no wasmcm-
    /// owned guard is ever live across an `engine.call` — the
    /// realloc / memory-op leaves that surround these calls sit
    /// naturally outside any `with_registry` scope.
    ///
    /// The lock is honest exclusive access on multi-threaded backends
    /// (`spin::Mutex`) and a `RefCell::borrow_mut` on the
    /// `wasm32-unknown-unknown` single-thread build. Re-entry on
    /// wasm32 (a leaf op that itself locks) would panic loudly — the
    /// nospin re-entry check catches that immediately. Callers must
    /// not nest `with_registry` calls.
    fn with_registry<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut CanonResourceRegistry) -> R,
    {
        let mut guard = self.resources.registry.lock();
        f(&mut *guard)
    }

    /// Resolve a `TypeIdx` against this instance's own map. No lock
    /// needed — Session-14 moved the map out of the shared registry
    /// and made it immutable-after-build.
    fn resource_id(&self, ty: TypeIdx) -> Result<ResourceId, RuntimeError> {
        self.resources.resource_id(ty)
    }

    #[allow(dead_code)]
    fn new_own(&self, ty: TypeIdx, rep_value: u64) -> Result<ResourceHandle, RuntimeError> {
        let id = self.resource_id(ty)?;
        self.with_registry(|reg| Self::new_own_by_id_locked(reg, id, rep_value))
    }

    #[allow(dead_code)]
    fn rep_of(&self, ty: TypeIdx, handle: ResourceHandle) -> Result<u64, RuntimeError> {
        let id = self.resource_id(ty)?;
        self.with_registry(|reg| Self::rep_of_by_id_locked(reg, id, handle))
    }

    /// Wall 12 (interface-local resource resolution): mint an owning
    /// handle addressing the resource table by [`ResourceId`] directly
    /// instead of by outer [`TypeIdx`]. Used by the `_dyn` walker
    /// chain when a `DefValType::Own(target)` was materialised
    /// through the interface's local type-space override — the
    /// `target` there is a *local* [`TypeIdx`], not a numeric index
    /// into the outer's `type_idx_to_id`, so the id must be resolved
    /// via [`resolve_resource_id_local`] first.
    #[allow(dead_code)]
    pub(crate) fn new_own_by_id(
        &self,
        id: ResourceId,
        rep_value: u64,
    ) -> Result<ResourceHandle, RuntimeError> {
        self.with_registry(|reg| Self::new_own_by_id_locked(reg, id, rep_value))
    }

    fn new_own_by_id_locked(
        reg: &mut CanonResourceRegistry,
        id: ResourceId,
        rep_value: u64,
    ) -> Result<ResourceHandle, RuntimeError> {
        let table = reg
            .tables
            .get_mut(&id)
            .ok_or(RuntimeError::Unsupported(alloc::format!(
                "resource id {id:?} has no live table in this instance"
            )))?;
        Ok(table.new_own(rep_value)?)
    }

    /// Wall 12 mirror of [`Self::new_own_by_id`] for the lower path.
    #[allow(dead_code)]
    pub(crate) fn rep_of_by_id(
        &self,
        id: ResourceId,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        self.with_registry(|reg| Self::rep_of_by_id_locked(reg, id, handle))
    }

    fn rep_of_by_id_locked(
        reg: &CanonResourceRegistry,
        id: ResourceId,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        let table = reg
            .tables
            .get(&id)
            .ok_or(RuntimeError::Unsupported(alloc::format!(
                "resource id {id:?} has no live table in this instance"
            )))?;
        Ok(table.rep(handle)?)
    }

    /// §16.9.3 (M16 wasi:nn wac-plug crossing fix, output-return
    /// direction — BORROW-of-imported case): scan every table in the
    /// shared registry for `handle`, returning the first matching
    /// entry's rep. Used by [`Self::wire_of`] / [`Self::wire_of_by_id`]
    /// when the current view is the IMPORTER (`is_imported_resource`
    /// on the resolved id is true) but the callee's raw core func
    /// expects REP for a `borrow<T>` arg — the shared registry is
    /// populated by whichever wac-plug peer defines the resource, and
    /// the (handle → rep) mapping lives there regardless of which
    /// side's view is doing the lower.
    ///
    /// Two-hop scoping story: wac-plug composition can wire two
    /// separate resource tables under different `ResourceId`s (one
    /// per definer) into a shared registry (Session-13 fix). The
    /// consumer's `type_idx_to_id` may resolve the imported tensor to
    /// a synthetic `(u32::MAX, N)` id whose table is empty, while the
    /// live entries sit under the SATISFIER's real id. This scan
    /// bypasses the id lookup by looking for the packed
    /// (slot,gen) pair across every table in the registry — the
    /// (slot,gen) key is registry-wide unique for a live handle
    /// because `ResourceTable::new_own` mints monotonic slots per
    /// table and gens are only bumped on drop; two different tables
    /// can only ever mint the same (slot,gen) for two independent
    /// handles at fresh slots below their own high-water mark, which
    /// is fine because a scan looking for a specific (slot,gen)
    /// returns the first hit and every hit is a valid slot+gen pair
    /// in SOME live table.
    ///
    /// `None` on a total miss — every table checked, no live entry
    /// at (slot,gen). Caller falls back to the Wall 17 pass-through
    /// so the wire round-trips as HANDLE and later hops (that DO see
    /// the resource as defined-scope) resolve it there.
    fn rep_of_handle_across_registry(&self, handle: ResourceHandle) -> Option<u64> {
        self.with_registry(|reg| {
            for table in reg.tables.values() {
                if let Ok(rep) = table.rep(handle) {
                    return Some(rep);
                }
            }
            None
        })
    }

    /// §16.9.3: crate-visible view of
    /// [`Self::rep_of_handle_across_registry`] for the Wall 7
    /// lift-to-lower adapter's FAST-path scalar-borrow translation
    /// in [`crate::Runtime::synthesize_lift_to_lower_adapter`]. See
    /// the private method's docstring for the full two-hop scoping
    /// story.
    pub(crate) fn rep_of_handle_across_registry_pub(
        &self,
        handle: ResourceHandle,
    ) -> Option<u64> {
        self.rep_of_handle_across_registry(handle)
    }

    /// M10 R3: public-in-crate view of [`Self::new_own`] so the plan
    /// executor in [`crate::plan`] can mint owned handles without
    /// funnelling through the interpreter's `lift_flat_value`. Reserved
    /// for M10 R3 wiring — the executor doesn't call it yet, but the
    /// shape is pinned so a later landing doesn't need to expose new
    /// surface. Kept `pub(crate)` + `#[allow(dead_code)]` rather than
    /// deleted so the M10 R3 patch is additive.
    #[allow(dead_code)]
    pub(crate) fn new_own_pub(
        &self,
        ty: TypeIdx,
        rep_value: u64,
    ) -> Result<ResourceHandle, RuntimeError> {
        self.new_own(ty, rep_value)
    }

    /// M10 R3: public-in-crate view of [`Self::rep_of`] — mirror of
    /// [`Self::new_own_pub`] for the lower path. Same reservation
    /// contract: pinned shape for the plan executor's future use.
    #[allow(dead_code)]
    pub(crate) fn rep_of_pub(
        &self,
        ty: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        self.rep_of(ty, handle)
    }

    /// Wall 15: public-in-crate view of [`Self::adopt_wire_handle_by_ty`]
    /// for [`crate::plan`]'s executor.
    pub(crate) fn adopt_wire_handle_pub(
        &self,
        ty: TypeIdx,
        raw: u32,
    ) -> Result<ResourceHandle, RuntimeError> {
        self.adopt_wire_handle_by_ty(ty, raw)
    }

    /// Wall 15: public-in-crate view of [`Self::wire_of`] for
    /// [`crate::plan`]'s executor.
    ///
    /// §16.9.3: threads the [`WireKind`] discriminator so plan-driven
    /// lowers pick the same OWN-vs-BORROW dialect the interpreter
    /// picks. See [`WireKind`] for the two-dialect story.
    pub(crate) fn wire_of_pub(
        &self,
        ty: TypeIdx,
        handle: ResourceHandle,
        kind: WireKind,
    ) -> Result<u32, RuntimeError> {
        self.wire_of(ty, handle, kind)
    }

    /// R3-Lower G7 Phase 2 (2026-08-13): id-keyed sibling of
    /// [`Self::adopt_wire_handle_pub`] for
    /// [`crate::plan::LeafKind::OwnById`] / [`crate::plan::LeafKind::BorrowById`].
    /// The [`ResourceId`] was resolved at plan-build time by
    /// `plan::resolve_local_own_borrow_id`. Executor bypasses
    /// `type_idx_to_id` (which is outer-keyed and would miss on an
    /// interface-local `TypeIdx`).
    pub(crate) fn adopt_wire_handle_by_id_pub(
        &self,
        id: ResourceId,
        raw: u32,
    ) -> Result<ResourceHandle, RuntimeError> {
        self.adopt_wire_handle(id, raw)
    }

    /// R3-Lower G7 Phase 2 (2026-08-13): id-keyed sibling of
    /// [`Self::wire_of_pub`]. See [`Self::adopt_wire_handle_by_id_pub`]
    /// for the rationale.
    pub(crate) fn wire_of_by_id_pub(
        &self,
        id: ResourceId,
        handle: ResourceHandle,
        kind: WireKind,
    ) -> Result<u32, RuntimeError> {
        self.wire_of_by_id(id, handle, kind)
    }

    /// Wall 17: is this [`ResourceId`] a synthetic id minted by
    /// [`crate::build_resource_id_index`] for an **imported** resource
    /// type (`component_scope == u32::MAX`)? Imported ids sit in the
    /// reserved scope so their handles never collide with a
    /// definer-scope id — see the docstring on
    /// [`crate::build_resource_id_index`] for the scope-allocation
    /// invariant.
    ///
    /// The lift/lower paths use this to decide whether to touch the
    /// enclosing component's resource table for a handle at all. See
    /// [`Self::adopt_wire_handle`] and [`Self::wire_of_by_id`] for
    /// how the imported-vs-defined distinction routes the wire.
    #[inline]
    fn is_imported_resource(id: ResourceId) -> bool {
        id.component_scope == u32::MAX
    }

    /// Wall 15 + Wall 17: bridge between three on-wire conventions for
    /// `own<T>` / `borrow<T>` at lift time.
    ///
    /// Under the M6 hand-authored fixture model (see the type-level
    /// doc), the guest core func's flat i32 is a raw `rep` value —
    /// e.g. the counter fixture's `counter-new` returns a
    /// self-managed slot ordinal, and wasm-cm's lift mints a table
    /// entry storing that value as the rep. Under the standard
    /// Canonical-ABI model that every wit-bindgen-compiled component
    /// (including the wasi-p2 shim stack) emits, the flat i32 is a
    /// **handle index** into the caller's resource table — the caller
    /// already minted (or looked up) the entry via `canon.resource.new`,
    /// and downstream `canon.resource.rep` / `canon.resource.drop`
    /// against the *same* i32 must resolve cleanly.
    ///
    /// The two conventions disagree on what to put on the wire, and
    /// wasm-cm needs to serve both simultaneously — the adopt-mode
    /// pipeline exercises the STD convention at every hop between
    /// inflect's wit-bindgen-emitted canon.lower and the wasi-p2 shim's
    /// wit-bindgen-emitted canon.lift, while the M6 counter tests still
    /// need the rep-mint fallback.
    ///
    /// This method resolves the ambiguity structurally:
    ///
    ///  1. **Wall 17 — imported-resource pass-through**: when the
    ///     target resource type is imported into the enclosing
    ///     component (synthetic id at
    ///     `component_scope == u32::MAX`, see
    ///     [`Self::is_imported_resource`]), the enclosing component
    ///     never owns the underlying entry — some other nested
    ///     component's resource table defines it. The wire is an
    ///     opaque handle-index in the *callee's* registry (a sibling
    ///     shim in the wac-composed shape, distinct from the current
    ///     component's registry), and this component is just a
    ///     conduit. Wrap `raw` as a [`ResourceHandle`] verbatim
    ///     without touching the enclosing component's table so a
    ///     subsequent [`Self::wire_of_by_id`] on the same handle
    ///     emits the byte-identical wire back out. This is the fix
    ///     for the wac-composed shim-boundary bug where
    ///     `descriptor.open-at` returns an `own<descriptor>` in the
    ///     shim's registry-local handle space and the outer's
    ///     lift/mint sequence would otherwise remap it to a fresh
    ///     outer-registry slot whose numeric handle no longer resolves
    ///     in the shim's registry on the next method call.
    ///  2. Interpret `raw` as a handle-index and probe the shared
    ///     table (via [`Self::rep_of_by_id`]). A live entry means we're
    ///     talking to a STD-emitting counterpart; reuse the same
    ///     handle so the callee's `canon.resource.rep/drop` on the
    ///     wire's value resolve to the same entry.
    ///  3. On probe miss (out-of-bounds slot OR stale generation),
    ///     mint a fresh entry with `raw` as the rep. This is the M6
    ///     hand-authored path; the guest's raw i32 is the rep the
    ///     fixture manages directly.
    ///
    /// Arms (2) and (3) fire only for **defined** resource types
    /// (`component_scope != u32::MAX`) — the resource identity lives
    /// in this component's own scope, so the enclosing table is the
    /// authoritative one for the entry.
    ///
    /// The ambiguity window on arm (2) is `raw` values that
    /// numerically coincide with a live handle-index in the shared
    /// table — those get treated as STD handles rather than fresh reps.
    /// That's the same direction the counter fixture already relies on
    /// (its slot ordinals `0`, `1`, `2` numerically match handles
    /// `<slot=0,gen=0>`, `<1,0>`, `<2,0>` for freshly-minted entries),
    /// so a repeat call from the M6 fixture path re-uses the earlier
    /// mint instead of stacking duplicate entries.
    pub(crate) fn adopt_wire_handle(
        &self,
        id: ResourceId,
        raw: u32,
    ) -> Result<ResourceHandle, RuntimeError> {
        if Self::is_imported_resource(id) {
            return Ok(ResourceHandle::new(raw));
        }
        self.with_registry(|reg| {
            if !reg.tables.contains_key(&id) {
                return Ok(ResourceHandle::new(raw));
            }
            let candidate = ResourceHandle::new(raw);
            match Self::rep_of_by_id_locked(reg, id, candidate) {
                Ok(_) => Ok(candidate),
                Err(_) => Self::new_own_by_id_locked(reg, id, u64::from(raw)),
            }
        })
    }

    /// Wall 15: `adopt_wire_handle` for lift sites whose target
    /// [`TypeIdx`] is an outer-space slot (not routed through the
    /// interface-local override). Kept parallel to [`Self::new_own`]
    /// / [`Self::rep_of`].
    pub(crate) fn adopt_wire_handle_by_ty(
        &self,
        ty: TypeIdx,
        raw: u32,
    ) -> Result<ResourceHandle, RuntimeError> {
        // Session-14: the `TypeIdx` → `ResourceId` map is per-instance
        // and immutable-after-build, so resolving outside the lock
        // scope loses no race window relative to the pre-Session-14
        // form (which held one lock across both halves).
        let id = self.resource_id(ty)?;
        self.with_registry(|reg| {
            if Self::is_imported_resource(id) {
                return Ok(ResourceHandle::new(raw));
            }
            if !reg.tables.contains_key(&id) {
                return Ok(ResourceHandle::new(raw));
            }
            let candidate = ResourceHandle::new(raw);
            match Self::rep_of_by_id_locked(reg, id, candidate) {
                Ok(_) => Ok(candidate),
                Err(_) => Self::new_own_by_id_locked(reg, id, u64::from(raw)),
            }
        })
    }

    /// Wall 15 + Wall 17 companion to [`Self::adopt_wire_handle`]:
    /// the on-wire value the lower path emits. Under the M6
    /// hand-authored fixture this equals the entry's rep (since the
    /// fixture's guest core func treats the wire as a rep and
    /// freshly-minted handles have `handle_raw == slot_ordinal == rep`
    /// on gen=0 slots). Under the standard Canonical-ABI counterpart
    /// (wit-bindgen-emitted shim), this equals the handle-index the
    /// callee needs for its `canon.resource.rep/drop` follow-ups to
    /// resolve.
    ///
    /// **Wall 17 — imported-resource pass-through**: when the target
    /// resource type is imported into the enclosing component (see
    /// [`Self::is_imported_resource`]), the enclosing component's
    /// table does not hold the entry — the handle was previously
    /// adopted via [`Self::adopt_wire_handle`]'s imported arm and
    /// carries the callee's original wire in its raw bits. Emit
    /// `handle.as_u32()` directly (byte-identical round-trip) and
    /// skip the staleness check — the check would trap because the
    /// entry does not live in this table. Any real ownership /
    /// generation enforcement for imported handles has to happen on
    /// the *defining* component's registry, which the wire visits
    /// once it reaches back to that component.
    ///
    /// The staleness check on the handle still runs against the
    /// entry's rep on the defined arm so a lower against a dropped
    /// handle traps with [`ResourceError::StaleHandle`] before the
    /// wire is emitted — same guarantee the M6 counter-drop test
    /// asserts.
    pub(crate) fn wire_of_by_id(
        &self,
        id: ResourceId,
        handle: ResourceHandle,
        kind: WireKind,
    ) -> Result<u32, RuntimeError> {
        if Self::is_imported_resource(id) {
            // §15.9 diag op 25: wire_of_by_id imported pass-through.
            crate::trace_record(25, id.slot, handle.as_u32(), 0xFFFF_FFFE);
            // §16.9.3 (M16 wasi:nn wac-plug crossing fix, output-return
            // direction — BORROW-of-imported case): under wit-bindgen
            // 0.44+, the callee's `TBorrow::lift(arg0 as usize)`
            // dereferences the wire DIRECTLY as `*mut _TensorRep<T>`.
            // For a wac-plug crossing where the current view is the
            // IMPORTER (e.g. consumer's Wall 7 adapter LOWERing a
            // `borrow<tensor>` toward the satisfier's raw core func),
            // the shared registry — populated by whichever peer OWNS
            // the resource — knows the (handle → rep) mapping via a
            // single lookup that ignores id. Scan every table in the
            // shared registry for the handle; on hit, return REP so
            // the callee's `TBorrow::lift(REP)` reads the correct
            // guest-owned struct. On miss, fall back to the Wall 17
            // pass-through — the wire round-trips as HANDLE and
            // whichever peer eventually redefines/looks-up the id
            // resolves it there. Only fires for `Borrow` — `Own`
            // ownership-transfer wires stay handle-shaped so
            // `T::from_handle(HANDLE)` on the receiving guest works
            // (M16.9.1's original fix).
            if matches!(kind, WireKind::Borrow) {
                if let Some(rep) = self.rep_of_handle_across_registry(handle) {
                    #[allow(clippy::cast_possible_truncation)]
                    return Ok(rep as u32);
                }
            }
            // Wall 17: byte-identical pass-through, no table touch.
            return Ok(handle.as_u32());
        }
        // §16.9.1: dialect-2 (wit-bindgen 0.44+ handle-on-wire)
        // pass-through — the defining component's guest stored the
        // handle verbatim and re-hands it to `resource.rep` to reach
        // the rep. Emitting the packed handle here so the round-trip
        // through a peer wac-plug component (which sees it as an
        // imported-scope wire and passes through) hands the exact
        // same u32 back to the defining component's `resource.rep`
        // trampoline. Under the dialect-1 rep-on-wire convention
        // below, the round-trip breaks — the peer stores REP, hands
        // REP back, and the defining component's `resource.rep`
        // unpacks REP as a handle-index that has no live slot.
        //
        // §16.9.3: BUT — this only applies to `own<T>` under
        // dialect-2. wit-bindgen 0.44+ generates a distinct
        // wire convention for `borrow<T>` at the exporter's method-
        // arg lift: the guest lifts via `TBorrow::lift(REP as usize)`
        // and dereferences the wire DIRECTLY as `*mut _TensorRep<T>`.
        // Passing HANDLE here for a `borrow<T>` crossing lands the
        // guest reading garbage at a low wasm-memory address (the
        // symptom: `dims=[]:ty=TensorType::Fp16` for a
        // freshly-`session.run`-populated waveform, since the guest
        // reads a default-initialised `AdapterTensor` struct at
        // handle-index 65537). Preserve the M16.9.1 HANDLE wire only
        // for [`WireKind::Own`]; fall through to the pre-M16.9.1
        // REP-on-wire path for [`WireKind::Borrow`]. See [`WireKind`]
        // for the fuller two-convention story.
        if matches!(kind, WireKind::Own) && self.resources.is_handle_on_wire_dialect(id) {
            return Ok(handle.as_u32());
        }
        self.with_registry(|reg| {
            // Wall 17: same conduit-only escape as
            // [`Self::adopt_wire_handle`]. When the id belongs to a
            // sibling nested component's registry (reached here via a
            // local-space alias chain), this component holds no
            // authoritative entry to stalness-check against — emit the
            // wire verbatim and let the defining component's registry
            // enforce ownership when the wire reaches back to it.
            if !reg.tables.contains_key(&id) {
                // §15.9 diag op 26: wire_of_by_id "no local table"
                // pass-through — the WALL 17 escape emitting the raw
                // handle. This is where 1 sneaks past our fix.
                crate::trace_record(26, id.slot, handle.as_u32(), 0xFFFF_FFFF);
                return Ok(handle.as_u32());
            }
            let rep = Self::rep_of_by_id_locked(reg, id, handle)?;
            // §15.9 diag op 24: wire_of_by_id returning.
            crate::trace_record(24, id.slot, handle.as_u32(), rep);
            // §15.9 fix (mirrors wire_of at line 525): wit-bindgen
            // 0.60 guest expects the REP as the wire, not the host's
            // opaque handle. Guest's Borrow::lift(rep as usize)
            // stores the value verbatim as *mut u8 and dereferences
            // it later — must be the guest's Box::into_raw pointer.
            #[allow(clippy::cast_possible_truncation)]
            Ok(rep as u32)
        })
    }

    /// Wall 15 + Wall 17: [`Self::wire_of_by_id`] for lower sites
    /// whose target [`TypeIdx`] is an outer-space slot.
    pub(crate) fn wire_of(
        &self,
        ty: TypeIdx,
        handle: ResourceHandle,
        kind: WireKind,
    ) -> Result<u32, RuntimeError> {
        // Session-14: resolve outside the guard — the per-instance
        // map is immutable-after-build.
        let id = self.resource_id(ty)?;
        // §16.9.1 + §16.9.3: same dialect switch as
        // [`Self::wire_of_by_id`] — see the fuller docstring there
        // for the OWN-vs-BORROW two-convention story. The M16.9.1
        // handle-on-wire short-circuit only applies under
        // [`WireKind::Own`]; the [`WireKind::Borrow`] path always
        // returns REP for the definer's `TBorrow::lift(REP)` shape.
        // Consulted BEFORE taking the registry lock so the OWN
        // pass-through path never contends the mutex.
        if !Self::is_imported_resource(id)
            && matches!(kind, WireKind::Own)
            && self.resources.is_handle_on_wire_dialect(id)
        {
            return Ok(handle.as_u32());
        }
        // §16.9.3 (M16 wasi:nn wac-plug crossing fix, output-return
        // direction — BORROW-of-imported case): see the fuller
        // docstring on [`Self::wire_of_by_id`]. When the current view
        // treats the target as IMPORTED but the callee's raw core
        // func is expecting REP for a `borrow<T>` arg (the
        // wit-bindgen 0.44+ `TBorrow::lift(REP)` convention), scan
        // the shared registry for the handle and return its rep.
        // Guarded by `WireKind::Borrow` so ownership-transfer wires
        // stay handle-shaped.
        if Self::is_imported_resource(id) && matches!(kind, WireKind::Borrow) {
            if let Some(rep) = self.rep_of_handle_across_registry(handle) {
                #[allow(clippy::cast_possible_truncation)]
                return Ok(rep as u32);
            }
        }
        self.with_registry(|reg| {
            if Self::is_imported_resource(id) {
                // §15.9 session-11 diag: report n_tables in this
                // registry. Trace evidence: n_tables=1, but the ONE
                // table has NO live entries for handles 0..8 —
                // meaning the guest's RES-new entry is in a
                // DIFFERENT registry than the one wire_of scans.
                // Root cause is now that multiple SharedResourceRegistry
                // instances exist (outer + nested / guest-scope +
                // host-scope), and wire_of accesses the wrong one for
                // method-arg resolution.
                let n_tables = reg.tables.len() as u32;
                crate::trace_record(31, ty.0, handle.as_u32(), u64::from(n_tables));
                crate::trace_record(28, ty.0, handle.as_u32(), 0xFFFF_FFFE);
                return Ok(handle.as_u32());
            }
            // Wall 17: conduit-only escape, same as
            // [`Self::wire_of_by_id`].
            if !reg.tables.contains_key(&id) {
                // §15.9 diag op 29: wire_of "no local table" escape.
                crate::trace_record(29, ty.0, handle.as_u32(), 0xFFFF_FFFF);
                return Ok(handle.as_u32());
            }
            // §15.9 fix: wit-bindgen 0.60 guest expects the REP (its
            // internal pointer/rep value) as the wire, not the host's
            // opaque handle. Sending handle causes the guest to
            // dereference garbage at a low address and read empty
            // strings (metadata) or trap on call_indirect (command).
            // Wall 15's rationale for returning handle predated
            // wit-bindgen 0.60 async-lift resource handling and is
            // now the wrong shape for guest-defined resources — the
            // guest maintains its own handle→rep table internally
            // via wit-bindgen; wasm-cm's wire must carry the rep so
            // the guest can materialize the actual object.
            //
            // §16.9.1 caveat: this arm now only fires for the
            // wit-bindgen 0.36 dialect-1 rep-on-wire shape. Dialect-2
            // (wit-bindgen 0.44+ handle-on-wire) short-circuits above
            // before touching the registry.
            let rep = Self::rep_of_by_id_locked(reg, id, handle)?;
            // §15.9 diag op 23: wire_of returning — task=ty.0,
            // slot=input handle, value=rep we're returning.
            crate::trace_record(23, ty.0, handle.as_u32(), rep);
            // Guest reps on wasm32 fit in u32; truncate the u64 stored
            // in the resource table. The high 32 bits are always zero
            // for wasm32-compiled guests.
            #[allow(clippy::cast_possible_truncation)]
            Ok(rep as u32)
        })
    }
}

// -----------------------------------------------------------------------------
// Public entry points used by lib.rs.
// -----------------------------------------------------------------------------

/// Convert a flat [`CoreValue`] sequence into the host-facing
/// [`Value`] vector that the engine's `call` expects.
pub(crate) fn to_host_values(vals: Vec<CoreValue>) -> Vec<Value> {
    vals.into_iter().map(cv_to_host).collect()
}

/// Convert a host-facing [`Value`] slice back into a canonical
/// [`CoreValue`] vector. Errors on non-flat variants (v128 / funcref /
/// externref) — the canonical ABI's flat vocabulary is a strict subset
/// of the core-Wasm value set.
pub(crate) fn from_host_values(vals: &[Value]) -> Result<Vec<CoreValue>, RuntimeError> {
    vals.iter().copied().map(host_to_cv).collect()
}


#[cfg(test)]
mod wall_12_layout_tests {
    //! Wall 12 (interface-local layout resolution) unit coverage.
    //!
    //! Pins the invariant motivating the wall-7 adapter's layout hop
    //! against a fixture where the outer component's `types_by_idx[0]`
    //! is an `Instance`-typed slot (the wall-12 failing shape at the
    //! wac-composed inflect-adopt boundary), while the interface's
    //! local slot 0 carries a `Prim(U32)` body. The outer-only helper
    //! `size_of_vt` returns the same "not a defined value type (got
    //! Discriminant(3))" refusal the adapter's `store_value_at_dyn`
    //! originally surfaced with; the new `size_of_vt_local` walks the
    //! interface-local body instead and returns the correct size.
    //!
    //! Guards against regressing the walker back to the outer-only
    //! resolver — the failure shape is subtle (layout looks fine on
    //! outer-only fixtures) so a lightweight collision fixture pins
    //! the divergence.
    use super::*;
    use alloc::boxed::Box;
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{
        Component, DefValType, InstanceTypeBody, PrimValType, TypeDef, TypeIdx, ValType,
    };

    #[test]
    fn wall_12_size_of_vt_local_wins_over_outer_instance_slot() {
        let mut comp = Component::empty(0);
        // Outer type-idx 0: an Instance-typed slot (the wall-12
        // failing shape — the outer component's first type-space slot
        // is the wac-composed shim's interface type body).
        comp.types.push(TypeDef::Instance(InstanceTypeBody {
            decls: Box::from([] as [wasmcm_ir::InstanceTypeDecl; 0]),
        }));
        comp.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));

        // The interface-local override: slot 0 carries a Prim(U32).
        // The wall-7 adapter's captured `local_types` looks like this
        // whenever the interface declares its aggregate types inline.
        let local_types: Vec<Option<TypeDef>> =
            alloc::vec![Some(TypeDef::Defined(DefValType::Prim(PrimValType::U32)))];
        let vt = ValType::Ref(TypeIdx(0));

        // Outer-only resolver refuses cleanly with the discriminant
        // fingerprint the wall-12 diagnostic surfaced.
        let outer_err = size_of_vt(&comp, &vt).expect_err(
            "outer-only size_of_vt against an Instance-typed slot must \
             refuse — pinning the pre-wall-12 shape",
        );
        match outer_err {
            RuntimeError::Unsupported(msg) => {
                assert!(
                    msg.contains("does not resolve to a defined value type"),
                    "outer-only resolver must surface the wall-12 diagnostic \
                     (got {msg:?})",
                );
            }
            other => panic!(
                "outer-only size_of_vt should be Unsupported; got {other:?}"
            ),
        }

        // Local-aware resolver walks the interface's own type space and
        // returns the Prim(U32) size — matching the CM canonical-ABI
        // spec for `u32` (4 bytes).
        let sz = size_of_vt_local(&comp, Some(&local_types), &vt).expect(
            "wall-12 fix: size_of_vt_local must consult local_types before \
             falling back to the outer component's types_by_idx",
        );
        assert_eq!(sz, 4, "u32 is a 4-byte canonical-ABI value");
        let al = align_of_vt_local(&comp, Some(&local_types), &vt).expect(
            "align_of_vt_local must mirror the size_of_vt_local resolver",
        );
        assert_eq!(al, 4, "u32 is 4-byte aligned");
    }

    #[test]
    fn wall_12_resolve_resource_id_local_uses_outer_preimage_for_abstract_slot() {
        // Wall 12's second half: an abstract `type (sub resource)`
        // export lands as `None` in `local_types` and its concrete
        // outer counterpart lives at some `Alias::InstanceExport
        // { sort: Type, ... }` slot in the outer's `types_by_idx`
        // (registered in `type_idx_to_id` at instantiate time). The
        // per-local-slot outer preimage vec threaded via
        // `ResourceCtx::local_to_outer_res` lets the walker's
        // Own/Borrow arms reach the shared table.
        let comp = Component::empty(0);
        let local_types: Vec<Option<TypeDef>> = alloc::vec![None];
        let local_to_outer: Vec<Option<TypeIdx>> = alloc::vec![Some(TypeIdx(7))];
        let outer_res_id = wasmcm_ir::ResourceId::new(comp.resource_scope, 42);
        let mut type_idx_to_id_map = alloc::collections::BTreeMap::new();
        type_idx_to_id_map.insert(7u32, outer_res_id);
        // Session-14: the TypeIdx → ResourceId map lives on
        // `InstanceResources` (per-instance) rather than on the
        // shared `CanonResourceRegistry`. Build a minimal
        // InstanceResources with an empty tables registry — the
        // resolver reads only the per-instance map.
        let registry: SharedResourceRegistry =
            alloc::sync::Arc::new(crate::nospin::Mutex::new(CanonResourceRegistry {
                tables: alloc::collections::BTreeMap::new(),
                owner: wasmcm_resources::InstanceOwner::new(0),
                error_contexts: crate::ErrorContextTable::new(),
                futures: crate::FutureTable::default(),
                waitable_sets: crate::WaitableSetTable::default(),
                streams: crate::StreamTable::default(),
            }));
        let resources = crate::InstanceResources {
            registry,
            imported_drop_observers: alloc::sync::Arc::new(
                crate::nospin::Mutex::new(alloc::collections::BTreeMap::new()),
            ),
            owner: wasmcm_resources::InstanceOwner::new(0),
            type_idx_to_id: alloc::sync::Arc::new(type_idx_to_id_map),
            types_with_rep_import: alloc::sync::Arc::new(
                alloc::collections::BTreeSet::new(),
            ),
        };
        let ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: Some(&local_to_outer),
        };
        // Target the local abstract slot; the preimage vec directs us
        // to outer TypeIdx(7), which resolves via type_idx_to_id.
        let id = resolve_resource_id_local(&comp, Some(&local_types), TypeIdx(0), &ctx)
            .expect(
                "wall-12 fix: abstract-resource local slot must resolve via \
                 the outer-preimage vec to the outer's registered ResourceId",
            );
        assert_eq!(
            id, outer_res_id,
            "resolve_resource_id_local must return the outer's ResourceId \
             for the abstract local slot mapped via the preimage vec"
        );
    }

    #[test]
    fn m15_7f_resolve_resource_id_local_synthesizes_pass_through_id_for_unaliased_abstract_slot() {
        // M15.7f: when a HostCallback trampoline walks the result of an
        // interface func whose declared type transits an `own<T>` /
        // `borrow<T>` for an abstract resource that the enclosing
        // composition never aliased into the outer's `types_by_idx`
        // (wac-plug shim declares more of an imported interface than
        // its Rust body directly uses), the resolver must NOT surface
        // `UnknownResourceType` — the shim is a conduit, not the
        // resource's authoritative registry, and the correct wire
        // behaviour is byte-identical pass-through.
        //
        // Concrete surface: browser:webgpu/gpu@0.8.0's
        // `command-encoder.finish` returns `own<command-buffer>`. The
        // TVM shim never touches `command-buffer` from Rust, so the
        // outer aliases table has no entry for it, the preimage
        // fallback is None, and the outer `type_idx_to_id` fallback
        // fails. Pre-fix this crashed the pipeline mid-inference.
        // Post-fix the resolver returns a synthetic imported-scope
        // id (`component_scope == u32::MAX`) which routes
        // `adopt_wire_handle` / `wire_of_by_id` through their
        // `is_imported_resource` pass-through branches.
        let comp = Component::empty(0);
        // Local slot 12 is present-but-None — matches the shape
        // `resolve_interface_func_slot` produces for a SubResource
        // export whose named-export scan did not find a matching
        // outer alias.
        let mut local_types: Vec<Option<TypeDef>> = Vec::with_capacity(13);
        for _ in 0..13 {
            local_types.push(None);
        }
        // Preimage present for the interface but empty at slot 12
        // (no outer alias projected `command-buffer` here).
        let mut local_to_outer: Vec<Option<TypeIdx>> = Vec::with_capacity(13);
        for _ in 0..13 {
            local_to_outer.push(None);
        }
        // Empty outer resource-id map — `resources.resource_id(*)`
        // returns UnknownResourceType.
        let registry: SharedResourceRegistry =
            alloc::sync::Arc::new(crate::nospin::Mutex::new(CanonResourceRegistry {
                tables: alloc::collections::BTreeMap::new(),
                owner: wasmcm_resources::InstanceOwner::new(0),
                error_contexts: crate::ErrorContextTable::new(),
                futures: crate::FutureTable::default(),
                waitable_sets: crate::WaitableSetTable::default(),
                streams: crate::StreamTable::default(),
            }));
        let resources = crate::InstanceResources {
            registry,
            imported_drop_observers: alloc::sync::Arc::new(
                crate::nospin::Mutex::new(alloc::collections::BTreeMap::new()),
            ),
            owner: wasmcm_resources::InstanceOwner::new(0),
            type_idx_to_id: alloc::sync::Arc::new(alloc::collections::BTreeMap::new()),
            types_with_rep_import: alloc::sync::Arc::new(
                alloc::collections::BTreeSet::new(),
            ),
        };
        let ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: Some(&local_to_outer),
        };
        let id = resolve_resource_id_local(&comp, Some(&local_types), TypeIdx(12), &ctx)
            .expect(
                "M15.7f: unaliased abstract resource slot must resolve to \
                 a synthetic imported-scope id (pass-through), not surface \
                 UnknownResourceType",
            );
        assert_eq!(
            id.component_scope, u32::MAX,
            "M15.7f: synthesized id must be imported-scope \
             (component_scope == u32::MAX) so the wire pass-through branches fire"
        );
        assert_eq!(
            id.slot, 12,
            "M15.7f: synthesized id's slot must derive from the local \
             TypeIdx so repeated calls into the same callback see a \
             stable id"
        );
        // Repeat with a different local TypeIdx — should produce a
        // different (still imported-scope) id.
        let id2 = resolve_resource_id_local(&comp, Some(&local_types), TypeIdx(9), &ctx)
            .expect("M15.7f: second unaliased slot must also resolve");
        assert_eq!(id2.component_scope, u32::MAX);
        assert_eq!(id2.slot, 9);
        assert_ne!(
            id, id2,
            "M15.7f: distinct local TypeIdxes must synthesize distinct ids"
        );
    }
}

#[cfg(test)]
mod marshal_cycle_guard_tests {
    //! Cycle-guard regression coverage for `flatten_vt_local` /
    //! `flatten_def_local` and their `is_flat_only_*` companions.
    //!
    //! Repro shape: an outer type table whose slot 0 is a `Record`
    //! whose only field is `Ref(TypeIdx(1))`, and slot 1 is a
    //! `Variant` whose sole payload is `Ref(TypeIdx(0))`. Structurally
    //! this alternates Record → Variant → Record → … forever. That's
    //! the exact shape that used to blow the guest wasm stack with
    //! `RangeError: Maximum call stack size exceeded` at DuckLink's
    //! `open(':memory:')` boot on V8 (7,868 frames, alternating
    //! Record / Variant) — see the design note on
    //! [`crate::project_instance_body_type_export_inlined`] and the
    //! task briefing for the fault-tree diagnosis. Post-fix the
    //! walker inserts each outer TypeIdx into a per-call visited set
    //! before descending; a duplicate hit surfaces
    //! [`super::recursion_error`] rather than recursing to death.
    //!
    //! The fixture doesn't require the full DuckLink shape (with its
    //! Alias::InstanceExport cross-scope projection) — the
    //! self-referential Record ↔ Variant pair is the minimum-viable
    //! repro for the walker-side loop the safety-net catches.
    use super::*;
    use alloc::boxed::Box;
    use wasmcm_ir::instances::{Origin, ResolvedRef};
    use wasmcm_ir::{
        Component, DefValType, RecordField, TypeDef, TypeIdx, ValType, VariantCase,
    };

    fn build_recursive_record_variant() -> Component {
        let mut comp = Component::empty(0);
        let case_name = comp.strings.intern("v");
        let field_name = comp.strings.intern("head");
        // TypeIdx(0): Record { head: Ref(1) }
        comp.types.push(TypeDef::Defined(DefValType::Record(Box::from([
            RecordField {
                name: field_name,
                ty: ValType::Ref(TypeIdx(1)),
            },
        ]))));
        comp.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        // TypeIdx(1): Variant { v(Ref(0)) }
        comp.types
            .push(TypeDef::Defined(DefValType::Variant(Box::from([
                VariantCase {
                    name: case_name,
                    ty: Some(ValType::Ref(TypeIdx(0))),
                    refines: None,
                },
            ]))));
        comp.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(1)));
        comp
    }

    #[test]
    fn flatten_vt_local_bails_on_record_variant_cycle_with_recursion_error() {
        let comp = build_recursive_record_variant();
        let vt = ValType::Ref(TypeIdx(0));
        let err = flatten_vt_local(&comp, None, &vt).expect_err(
            "cycle-guard: flatten_vt_local against a Record→Variant→Record cycle \
             must surface an Unsupported diagnostic rather than blowing the stack",
        );
        match err {
            RuntimeError::Unsupported(msg) => {
                assert!(
                    msg.contains("recursive value type at TypeIdx"),
                    "expected 'recursive value type at TypeIdx' in diagnostic, got {msg:?}"
                );
            }
            other => panic!(
                "cycle-guard: expected RuntimeError::Unsupported; got {other:?}"
            ),
        }
    }

    #[test]
    fn is_flat_only_type_bails_on_record_variant_cycle_with_recursion_error() {
        let comp = build_recursive_record_variant();
        let vt = ValType::Ref(TypeIdx(0));
        let err = is_flat_only_type(&comp, None, &vt).expect_err(
            "cycle-guard: is_flat_only_type against a Record→Variant→Record cycle \
             must refuse cleanly rather than recursing",
        );
        match err {
            RuntimeError::Unsupported(msg) => {
                assert!(
                    msg.contains("recursive value type at TypeIdx"),
                    "expected the recursive-type diagnostic, got {msg:?}"
                );
            }
            other => panic!("expected Unsupported diagnostic; got {other:?}"),
        }
    }

    /// Sanity check: the guard is *precise* — it does not false-positive
    /// on a legitimately shaped type graph where two different aggregate
    /// slots each reference the same leaf `Prim` slot on independent
    /// resolution paths. `Record { a: Ref(2), b: Ref(2) }` where
    /// `Ref(2) = Prim(U32)` should flatten to `[i32, i32]`, not trip the
    /// cycle guard.
    #[test]
    fn flatten_vt_local_does_not_false_positive_on_diamond_share() {
        let mut comp = Component::empty(0);
        let name_a = comp.strings.intern("a");
        let name_b = comp.strings.intern("b");
        // TypeIdx(0): Record { a: Ref(1), b: Ref(1) }
        comp.types.push(TypeDef::Defined(DefValType::Record(Box::from([
            RecordField {
                name: name_a,
                ty: ValType::Ref(TypeIdx(1)),
            },
            RecordField {
                name: name_b,
                ty: ValType::Ref(TypeIdx(1)),
            },
        ]))));
        comp.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        // TypeIdx(1): u32 leaf.
        comp.types
            .push(TypeDef::Defined(DefValType::Prim(wasmcm_ir::PrimValType::U32)));
        comp.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(1)));
        let vt = ValType::Ref(TypeIdx(0));
        let flat = flatten_vt_local(&comp, None, &vt).expect(
            "cycle-guard: sibling-branch shares of the same leaf must flatten cleanly",
        );
        assert_eq!(flat.len(), 2, "record {{ u32, u32 }} flattens to 2 slots");
    }

    // ------------------------------------------------------------------
    // FU-3 regression: extend the visited-set cycle guard beyond
    // `flatten_vt_local` / `is_flat_only_type` to the layout family
    // (size / align, both outer and interface-local). Un-guarded, the
    // same Record ↔ Variant fixture that used to blow the guest wasm
    // stack in `flatten_vt_local` also blew it here whenever a bind-
    // time `func_signature_needs_memory` probe reached `size_of_vt` /
    // `align_of_vt` over a canon-lift with a self-referential aggregate
    // projected through outer aliases. Post-fix each entry point mints
    // a fresh `RefVisited` set and threads it through every Ref descent,
    // so second entry surfaces `RuntimeError::Unsupported("recursive
    // value type at TypeIdx N")` — finite and diagnosable — instead.
    // ------------------------------------------------------------------

    fn assert_recursive_type_diag(err: RuntimeError, entry: &'static str) {
        match err {
            RuntimeError::Unsupported(msg) => {
                assert!(
                    msg.contains("recursive value type at TypeIdx"),
                    "{entry}: expected 'recursive value type at TypeIdx' in diagnostic, got {msg:?}"
                );
            }
            other => panic!(
                "{entry}: expected RuntimeError::Unsupported; got {other:?}"
            ),
        }
    }

    #[test]
    fn size_of_vt_bails_on_record_variant_cycle_with_recursion_error() {
        let comp = build_recursive_record_variant();
        let vt = ValType::Ref(TypeIdx(0));
        let err = size_of_vt(&comp, &vt).expect_err(
            "FU-3: size_of_vt against a Record→Variant→Record cycle must \
             surface an Unsupported diagnostic rather than blowing the stack",
        );
        assert_recursive_type_diag(err, "size_of_vt");
    }

    #[test]
    fn align_of_vt_bails_on_record_variant_cycle_with_recursion_error() {
        let comp = build_recursive_record_variant();
        let vt = ValType::Ref(TypeIdx(0));
        let err = align_of_vt(&comp, &vt).expect_err(
            "FU-3: align_of_vt against a Record→Variant→Record cycle must \
             surface an Unsupported diagnostic rather than blowing the stack",
        );
        assert_recursive_type_diag(err, "align_of_vt");
    }

    #[test]
    fn size_of_vt_local_bails_on_record_variant_cycle_with_recursion_error() {
        let comp = build_recursive_record_variant();
        let vt = ValType::Ref(TypeIdx(0));
        let err = size_of_vt_local(&comp, None, &vt).expect_err(
            "FU-3: size_of_vt_local (None local scope) against the same cycle \
             must surface an Unsupported diagnostic",
        );
        assert_recursive_type_diag(err, "size_of_vt_local");
    }

    #[test]
    fn align_of_vt_local_bails_on_record_variant_cycle_with_recursion_error() {
        let comp = build_recursive_record_variant();
        let vt = ValType::Ref(TypeIdx(0));
        let err = align_of_vt_local(&comp, None, &vt).expect_err(
            "FU-3: align_of_vt_local (None local scope) against the same cycle \
             must surface an Unsupported diagnostic",
        );
        assert_recursive_type_diag(err, "align_of_vt_local");
    }

    /// Precision check: the layout guard must not false-positive on a
    /// diamond share, mirroring `flatten_vt_local_does_not_false_positive_on_diamond_share`
    /// above. `Record { a: Ref(1), b: Ref(1) }` where `Ref(1) = u32`
    /// resolves to a well-defined size (align=4, size=8 after padding).
    #[test]
    fn size_align_of_vt_do_not_false_positive_on_diamond_share() {
        let mut comp = Component::empty(0);
        let name_a = comp.strings.intern("a");
        let name_b = comp.strings.intern("b");
        comp.types.push(TypeDef::Defined(DefValType::Record(Box::from([
            RecordField {
                name: name_a,
                ty: ValType::Ref(TypeIdx(1)),
            },
            RecordField {
                name: name_b,
                ty: ValType::Ref(TypeIdx(1)),
            },
        ]))));
        comp.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(0)));
        comp.types
            .push(TypeDef::Defined(DefValType::Prim(wasmcm_ir::PrimValType::U32)));
        comp.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(1)));
        let vt = ValType::Ref(TypeIdx(0));
        let size = size_of_vt(&comp, &vt).expect(
            "layout guard: sibling-branch shares of the same leaf must not \
             trip the cycle guard",
        );
        let align = align_of_vt(&comp, &vt).expect(
            "layout guard: align of the diamond record must resolve cleanly",
        );
        assert_eq!(size, 8, "record {{ u32, u32 }} occupies 8 bytes");
        assert_eq!(align, 4, "record {{ u32, u32 }} aligns to 4 bytes");
    }
}
