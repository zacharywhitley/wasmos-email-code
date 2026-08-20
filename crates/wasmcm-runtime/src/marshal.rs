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
// Type walker.
//
// Recursively resolves size / alignment / flat-type sequence for a
// component-level ValType by chasing `TypeIdx` references through
// `component.types`. Aggregate arms outside the M4 scope surface as
// `RuntimeError::Unsupported` with a diagnostic naming the offending
// arm.
// -----------------------------------------------------------------------------

/// Compute the canonical-ABI size of a value type.
pub(crate) fn size_of_vt(component: &Component, vt: &ValType) -> Result<u32, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    size_of_vt_guarded(component, vt, &mut visited)
}

fn size_of_vt_guarded(
    component: &Component,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(size_of(p)),
        ValType::Ref(idx) => {
            // Resource-typed refs (Defined or SubResource, possibly via
            // Alias/Import) are handle-shaped u32s. Match the own/borrow
            // 4-byte size without needing them to resolve as DefValType.
            if crate::resolve_resource_slot(component, *idx).is_some() {
                return Ok(4);
            }
            // FU-3: mirror `flatten_vt_local_guarded` — insert before
            // descending so a cross-scope projection that loops back
            // through the same alias surfaces `recursion_error` instead
            // of blowing the wasm stack. Layout walkers were previously
            // unguarded; the value walkers bound recursion via the
            // ComponentValue shape, but a bind-time size/align probe
            // over a canon-lift with a self-referential aggregate
            // (variant→record→variant chain projected through outer
            // aliases) would recurse to death here.
            if !visited.insert((RefScope::Outer, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let result = size_of_def_guarded(component, resolve_def(component, vt)?, visited);
            visited.remove(&(RefScope::Outer, idx.0));
            result
        }
    }
}

/// Compute the canonical-ABI alignment of a value type.
pub(crate) fn align_of_vt(component: &Component, vt: &ValType) -> Result<u32, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    align_of_vt_guarded(component, vt, &mut visited)
}

fn align_of_vt_guarded(
    component: &Component,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(alignment(p)),
        ValType::Ref(idx) => {
            if crate::resolve_resource_slot(component, *idx).is_some() {
                return Ok(4);
            }
            if !visited.insert((RefScope::Outer, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let result = align_of_def_guarded(component, resolve_def(component, vt)?, visited);
            visited.remove(&(RefScope::Outer, idx.0));
            result
        }
    }
}

/// Compute the canonical-ABI flat-type sequence for a value type.
pub(crate) fn flatten_vt(
    component: &Component,
    vt: &ValType,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    // Wall 8: delegate to the alias-aware `flatten_vt_local` with a
    // `None` local scope. The `_local` variant routes through
    // `resolve_local_or_outer`, which chases `Alias::Outer { count: 0 }`
    // chains (via `resolve_type_def_alias_ref`) AND
    // `Alias::InstanceExport { sort: Type, .. }` chains (via
    // `project_instance_body_type_export_inlined`). Both surface in the
    // WAC-composed multi-shim shape when a canon-lift's params or
    // results transitively `use pkg:iface.{some-type}` at the enclosing
    // scope — the outer's `types_by_idx` lands those at `Origin::Alias`
    // rather than `Origin::Definition`, and the bind-time
    // `resolve_canon_opts` check (which calls `func_signature_needs_memory`
    // and `func_params_need_realloc`, both of which walk types via
    // `flatten_vt`) would otherwise refuse a valid canon-lift with
    // "resolve_type_def cannot follow (Origin::Definition only)". The
    // `None` local scope preserves the original `flatten_vt` contract —
    // the resource-slot short-circuit inside `flatten_vt_local` behaves
    // identically when `local_types` is `None`.
    flatten_vt_local(component, None, vt)
}

/// Combined layout (align + size) descriptor for use with the canonical
/// aggregate helpers.
fn field_layout_vt(
    component: &Component,
    vt: &ValType,
) -> Result<FieldLayout, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    field_layout_vt_guarded(component, vt, &mut visited)
}

/// FU-3: cycle-guarded companion. Value-walker call sites keep calling
/// the un-guarded wrapper (bounded by the ComponentValue shape); the
/// layout-family internals thread `visited` through so a self-referential
/// aggregate reached via `size_of_def_guarded` / `align_of_def_guarded`
/// surfaces `recursion_error` on second entry instead of blowing the
/// wasm stack.
fn field_layout_vt_guarded(
    component: &Component,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<FieldLayout, RuntimeError> {
    Ok(FieldLayout {
        align: align_of_vt_guarded(component, vt, visited)?,
        size: size_of_vt_guarded(component, vt, visited)?,
    })
}

fn resolve_def<'a>(
    component: &'a Component,
    vt: &ValType,
) -> Result<&'a DefValType, RuntimeError> {
    let ValType::Ref(idx) = vt else {
        return Err(RuntimeError::Unsupported(
            "resolve_def called on a primitive value type".into(),
        ));
    };
    // Route through `types_by_idx` — the aggregate types the M4
    // fixtures reference are declared once (`component.types[k]`) and
    // then re-projected via `(export "name" (type $t))`, which grows
    // the typeidx space. Reading `component.types.get(idx.0)` directly
    // hits the producer vector, whose length no longer matches the
    // logical typeidx space, so re-projected records / flags / enums
    // silently resolve to the wrong entry (or `None`). The
    // `resolve_type_def` helper in `crate::lib` already does the
    // dispatch — reuse it.
    //
    // Wall 8: when `resolve_type_def` (Origin::Definition only) fails,
    // fall back to `resolve_type_def_alias_ref` which walks
    // `Alias::Outer { sort: Type, count: 0, index }` chains through
    // `types_by_idx` until it reaches a Definition slot. This is the
    // WAC-composed shim shape — each interface's outer-alias-only type
    // slots (introduced by wit-bindgen when a shim's func signature
    // uses aggregate types declared at the enclosing component scope)
    // land at `Origin::Alias(_)` in the outer's `types_by_idx`, so the
    // bind-time `func_signature_needs_memory` / `flatten_vt` walks
    // over a canon-lift's params/results transitively hit those alias
    // slots and previously refused with "resolve_type_def cannot
    // follow" — cleanly resolved here without changing semantics for
    // the Origin::Definition base case.
    let td_opt = crate::resolve_type_def(component, *idx)
        .or_else(|| crate::resolve_type_def_alias_ref(component, *idx));
    let td = td_opt.ok_or_else(|| {
        // Diagnose the alias chain — probably an Origin::Alias into
        // an imported interface's type export that resolve_type_def
        // (Origin::Definition only) doesn't follow.
        let origin_dbg = component
            .types_by_idx
            .get(idx.0 as usize)
            .map(|r| alloc::format!("{:?}", r.origin))
            .unwrap_or_else(|| "out-of-range".into());
        RuntimeError::Unsupported(alloc::format!(
            "value type references type index {} (origin={}) which \
             resolve_type_def cannot follow (Origin::Definition only)",
            idx.0,
            origin_dbg
        ))
    })?;
    match td {
        TypeDef::Defined(dvt) => Ok(dvt),
        _ => Err(RuntimeError::Unsupported(alloc::format!(
            "type index {} does not resolve to a defined value type (got {:?})",
            idx.0,
            core::mem::discriminant(td)
        ))),
    }
}

fn size_of_def_guarded(
    component: &Component,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(size_of(p)),
        DefValType::Record(fields) => {
            let layouts = record_field_layouts_guarded(component, fields, visited)?;
            Ok(size_of_record(&layouts))
        }
        DefValType::Tuple(elements) => {
            let layouts = tuple_element_layouts_guarded(component, elements, visited)?;
            Ok(size_of_tuple(&layouts))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(size_of_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(size_of_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(size_of_list(0, 0)),
        DefValType::Variant(cases) => {
            let payloads = variant_payload_layouts_guarded(component, cases, visited)?;
            Ok(size_of_variant(&payloads))
        }
        DefValType::Option(inner) => {
            let some = field_layout_vt_guarded(component, inner, visited)?;
            let payloads = [None, Some(some)];
            Ok(size_of_variant(&payloads))
        }
        DefValType::Result { ok, err } => {
            let payloads = result_case_layouts_guarded(
                component,
                ok.as_deref(),
                err.as_deref(),
                visited,
            )?;
            Ok(size_of_variant(&payloads))
        }
        // M6: `own<T>` and `borrow<T>` are a single-slot i32 handle on
        // the wire, per CanonicalABI.md §Element Size.
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(4),
        // M12d Path-B: `stream<T?>` and `future<T?>` are the same wire
        // shape as own/borrow — a single-slot i32 handle. The handle
        // indexes into the runtime's Stream/Future tables; the element
        // payload never appears in this frame.
        DefValType::Stream(_) | DefValType::Future(_) => Ok(4),
        other => Err(RuntimeError::Unsupported(format!(
            "size_of not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

fn align_of_def_guarded(
    component: &Component,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(alignment(p)),
        DefValType::Record(fields) => {
            let layouts = record_field_layouts_guarded(component, fields, visited)?;
            Ok(alignment_of_record(&layouts))
        }
        DefValType::Tuple(elements) => {
            let layouts = tuple_element_layouts_guarded(component, elements, visited)?;
            Ok(alignment_of_tuple(&layouts))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(alignment_of_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(alignment_of_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(alignment_list()),
        DefValType::Variant(cases) => {
            let payloads = variant_payload_layouts_guarded(component, cases, visited)?;
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Option(inner) => {
            let some = field_layout_vt_guarded(component, inner, visited)?;
            let payloads = [None, Some(some)];
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Result { ok, err } => {
            let payloads = result_case_layouts_guarded(
                component,
                ok.as_deref(),
                err.as_deref(),
                visited,
            )?;
            Ok(alignment_of_variant(&payloads))
        }
        // M6: same shape as `size_of_def`.
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(4),
        // M12d Path-B: single-slot i32 handle, aligned to 4. Same
        // rationale as size_of_def.
        DefValType::Stream(_) | DefValType::Future(_) => Ok(4),
        other => Err(RuntimeError::Unsupported(format!(
            "alignment not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

// Kept alongside `flatten_def_local` for documentation of the
// outer-only flatten contract, even though Wall 8 rerouted
// `flatten_vt` through `flatten_vt_local(None, ...)` (the alias-aware
// sibling). The symmetry helps a reader diffing the two paths — the
// only wire-shape delta between `flatten_def` and `flatten_def_local`
// is the type-ref resolver, so the flat-form arms stay identical.
#[allow(dead_code)]
fn flatten_def(
    component: &Component,
    dvt: &DefValType,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(flatten(p)),
        DefValType::Record(fields) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(fields.len());
            for f in fields {
                flats.push(flatten_vt(component, &f.ty)?);
            }
            Ok(flatten_record(flats.iter().map(Vec::as_slice)))
        }
        DefValType::Tuple(elements) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(elements.len());
            for e in elements {
                flats.push(flatten_vt(component, e)?);
            }
            Ok(flatten_tuple(flats.iter().map(Vec::as_slice)))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(flatten_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(flatten_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(flatten_list()),
        DefValType::Variant(cases) => {
            let case_flats = variant_case_flats(component, cases)?;
            let borrowed: Vec<Option<&[CoreFlatType]>> =
                case_flats.iter().map(|o| o.as_deref()).collect();
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt(component, inner)?;
            let borrowed: [Option<&[CoreFlatType]>; 2] = [None, Some(&some_flat)];
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt(component, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt(component, v)?),
            };
            let borrowed: [Option<&[CoreFlatType]>; 2] =
                [ok_flat.as_deref(), err_flat.as_deref()];
            Ok(flatten_variant(&borrowed))
        }
        // M6: `own<T>` / `borrow<T>` flatten to a single i32 slot per
        // CanonicalABI.md §Flattening. Under M6's runtime-side handle
        // <-> rep translation the wire value is the underlying rep,
        // not the handle — but the wire type is unchanged.
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(vec![CoreFlatType::I32]),
        // M12a/b/e: `stream<T?>` / `future<T?>` / `error-context`
        // flatten to a single i32 handle slot per CanonicalABI.md
        // §Flattening (waitable-shaped types). The M12 tables (Stream,
        // Future, ErrorContext) mint u32 handles that the guest sees
        // via i32 slots. Same wire shape as `own`/`borrow`.
        DefValType::Stream(_) | DefValType::Future(_) | DefValType::ErrorContext => {
            Ok(vec![CoreFlatType::I32])
        }
        other => Err(RuntimeError::Unsupported(format!(
            "flatten not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

/// Materialise the (ok, err) case layout pair a `result<T, E>` needs
/// for variant-substrate layout math. Handles the four presence-arm
/// combinations (both / ok-only / err-only / neither).
fn result_case_layouts(
    component: &Component,
    ok: Option<&ValType>,
    err: Option<&ValType>,
) -> Result<[Option<FieldLayout>; 2], RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    result_case_layouts_guarded(component, ok, err, &mut visited)
}

fn result_case_layouts_guarded(
    component: &Component,
    ok: Option<&ValType>,
    err: Option<&ValType>,
    visited: &mut RefVisited,
) -> Result<[Option<FieldLayout>; 2], RuntimeError> {
    let ok_l = match ok {
        None => None,
        Some(v) => Some(field_layout_vt_guarded(component, v, visited)?),
    };
    let err_l = match err {
        None => None,
        Some(v) => Some(field_layout_vt_guarded(component, v, visited)?),
    };
    Ok([ok_l, err_l])
}

fn record_field_layouts(
    component: &Component,
    fields: &[RecordField],
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    record_field_layouts_guarded(component, fields, &mut visited)
}

fn record_field_layouts_guarded(
    component: &Component,
    fields: &[RecordField],
    visited: &mut RefVisited,
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut out = Vec::with_capacity(fields.len());
    for f in fields {
        out.push(field_layout_vt_guarded(component, &f.ty, visited)?);
    }
    Ok(out)
}

fn tuple_element_layouts(
    component: &Component,
    elements: &[ValType],
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    tuple_element_layouts_guarded(component, elements, &mut visited)
}

fn tuple_element_layouts_guarded(
    component: &Component,
    elements: &[ValType],
    visited: &mut RefVisited,
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut out = Vec::with_capacity(elements.len());
    for e in elements {
        out.push(field_layout_vt_guarded(component, e, visited)?);
    }
    Ok(out)
}

/// Compute each variant case's payload layout — `None` for payload-less
/// cases. Used by `size_of_variant`, `alignment_of_variant`, and the
/// memory-mode `variant_payload_offset` computation from the canonical
/// crate.
fn variant_payload_layouts(
    component: &Component,
    cases: &[VariantCase],
) -> Result<Vec<Option<FieldLayout>>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    variant_payload_layouts_guarded(component, cases, &mut visited)
}

fn variant_payload_layouts_guarded(
    component: &Component,
    cases: &[VariantCase],
    visited: &mut RefVisited,
) -> Result<Vec<Option<FieldLayout>>, RuntimeError> {
    let mut out = Vec::with_capacity(cases.len());
    for c in cases {
        out.push(match &c.ty {
            None => None,
            Some(vt) => Some(field_layout_vt_guarded(component, vt, visited)?),
        });
    }
    Ok(out)
}

/// Compute each variant case's flat-type sequence — `None` for payload-
/// less cases. Owned Vecs (rather than `&[CoreFlatType]`) because the
/// callback-driven canonical helpers borrow the flats *by slice* for the
/// duration of the call; we materialise the borrows just before invoking
/// them via `case_flats_to_borrowed`.
fn variant_case_flats(
    component: &Component,
    cases: &[VariantCase],
) -> Result<Vec<Option<Vec<CoreFlatType>>>, RuntimeError> {
    let mut out = Vec::with_capacity(cases.len());
    for c in cases {
        out.push(match &c.ty {
            None => None,
            Some(vt) => Some(flatten_vt(component, vt)?),
        });
    }
    Ok(out)
}

// -----------------------------------------------------------------------------
// Wall 12: interface-local layout helpers.
//
// Mirror the outer-only layout helpers above but thread the interface-
// local `Option<&[Option<TypeDef>]>` override so aggregate leaves that
// reference the interface's local type space resolve to the correct
// [`DefValType`]. The `_dyn` walker chain (`store_value_at_dyn`,
// `load_value_at_dyn`, and their variant / list helpers) uses these
// variants exclusively; the wall-7 `synthesize_lift_to_lower_adapter`
// captures the interface's `local_types` at synth time and threads it
// through every recursive size / align / flatten call so a variant /
// enum / record / tuple payload Ref lands on the interface body
// rather than an unrelated outer slot at the same numeric index.
//
// The non-local helpers stay intact for outer-scoped call sites
// (`marshal_size` / `marshal_align` in `lib.rs` and the non-`_dyn`
// walker paths); passing `local_types = None` gives identical
// behaviour to the outer-only helpers.
// -----------------------------------------------------------------------------

/// Local-aware analog of [`size_of_vt`]. See the module-level Wall 12
/// note for why the `_dyn` chain must use this variant.
pub(crate) fn size_of_vt_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<u32, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    size_of_vt_local_guarded(component, local_types, vt, &mut visited)
}

/// FU-3: cycle-guarded companion mirroring `flatten_vt_local_guarded`.
/// Threads a `RefVisited` set through every Ref descent so a self-
/// referential aggregate reached via a cross-scope projection surfaces
/// [`recursion_error`] on second entry rather than blowing the wasm
/// stack. Un-guarded `size_of_vt_local` entry stays a thin wrapper
/// that mints a fresh visited set for value-walker call sites.
fn size_of_vt_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(size_of(p)),
        ValType::Ref(idx) => {
            let local_hit = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref);
            if local_hit.is_none()
                && crate::resolve_resource_slot(component, *idx).is_some()
            {
                return Ok(4);
            }
            let scope = if local_hit.is_some() {
                RefScope::Local
            } else {
                RefScope::Outer
            };
            if !visited.insert((scope, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let td = resolve_local_or_outer(component, local_types, *idx)?;
            let result = match td.as_ref() {
                TypeDef::Defined(dvt) => {
                    size_of_def_local_guarded(component, local_types, dvt, visited)
                }
                TypeDef::Resource(_) => Ok(4),
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "type index {} does not resolve to a defined value type (got {:?})",
                    idx.0,
                    core::mem::discriminant(other)
                ))),
            };
            visited.remove(&(scope, idx.0));
            result
        }
    }
}

/// Local-aware analog of [`align_of_vt`].
pub(crate) fn align_of_vt_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<u32, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    align_of_vt_local_guarded(component, local_types, vt, &mut visited)
}

fn align_of_vt_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(alignment(p)),
        ValType::Ref(idx) => {
            let local_hit = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref);
            if local_hit.is_none()
                && crate::resolve_resource_slot(component, *idx).is_some()
            {
                return Ok(4);
            }
            let scope = if local_hit.is_some() {
                RefScope::Local
            } else {
                RefScope::Outer
            };
            if !visited.insert((scope, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let td = resolve_local_or_outer(component, local_types, *idx)?;
            let result = match td.as_ref() {
                TypeDef::Defined(dvt) => {
                    align_of_def_local_guarded(component, local_types, dvt, visited)
                }
                TypeDef::Resource(_) => Ok(4),
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "type index {} does not resolve to a defined value type (got {:?})",
                    idx.0,
                    core::mem::discriminant(other)
                ))),
            };
            visited.remove(&(scope, idx.0));
            result
        }
    }
}

fn field_layout_vt_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<FieldLayout, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    field_layout_vt_local_guarded(component, local_types, vt, &mut visited)
}

fn field_layout_vt_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<FieldLayout, RuntimeError> {
    Ok(FieldLayout {
        align: align_of_vt_local_guarded(component, local_types, vt, visited)?,
        size: size_of_vt_local_guarded(component, local_types, vt, visited)?,
    })
}

fn size_of_def_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(size_of(p)),
        DefValType::Record(fields) => {
            let layouts =
                record_field_layouts_local_guarded(component, local_types, fields, visited)?;
            Ok(size_of_record(&layouts))
        }
        DefValType::Tuple(elements) => {
            let layouts =
                tuple_element_layouts_local_guarded(component, local_types, elements, visited)?;
            Ok(size_of_tuple(&layouts))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(size_of_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(size_of_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(size_of_list(0, 0)),
        DefValType::Variant(cases) => {
            let payloads =
                variant_payload_layouts_local_guarded(component, local_types, cases, visited)?;
            Ok(size_of_variant(&payloads))
        }
        DefValType::Option(inner) => {
            let some = field_layout_vt_local_guarded(component, local_types, inner, visited)?;
            let payloads = [None, Some(some)];
            Ok(size_of_variant(&payloads))
        }
        DefValType::Result { ok, err } => {
            let payloads = result_case_layouts_local_guarded(
                component,
                local_types,
                ok.as_deref(),
                err.as_deref(),
                visited,
            )?;
            Ok(size_of_variant(&payloads))
        }
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(4),
        other => Err(RuntimeError::Unsupported(format!(
            "size_of_def_local: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

fn align_of_def_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<u32, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(alignment(p)),
        DefValType::Record(fields) => {
            let layouts =
                record_field_layouts_local_guarded(component, local_types, fields, visited)?;
            Ok(alignment_of_record(&layouts))
        }
        DefValType::Tuple(elements) => {
            let layouts =
                tuple_element_layouts_local_guarded(component, local_types, elements, visited)?;
            Ok(alignment_of_tuple(&layouts))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(alignment_of_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(alignment_of_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(alignment_list()),
        DefValType::Variant(cases) => {
            let payloads =
                variant_payload_layouts_local_guarded(component, local_types, cases, visited)?;
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Option(inner) => {
            let some = field_layout_vt_local_guarded(component, local_types, inner, visited)?;
            let payloads = [None, Some(some)];
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Result { ok, err } => {
            let payloads = result_case_layouts_local_guarded(
                component,
                local_types,
                ok.as_deref(),
                err.as_deref(),
                visited,
            )?;
            Ok(alignment_of_variant(&payloads))
        }
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(4),
        other => Err(RuntimeError::Unsupported(format!(
            "align_of_def_local: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

fn result_case_layouts_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    ok: Option<&ValType>,
    err: Option<&ValType>,
) -> Result<[Option<FieldLayout>; 2], RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    result_case_layouts_local_guarded(component, local_types, ok, err, &mut visited)
}

fn result_case_layouts_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    ok: Option<&ValType>,
    err: Option<&ValType>,
    visited: &mut RefVisited,
) -> Result<[Option<FieldLayout>; 2], RuntimeError> {
    let ok_l = match ok {
        None => None,
        Some(v) => Some(field_layout_vt_local_guarded(component, local_types, v, visited)?),
    };
    let err_l = match err {
        None => None,
        Some(v) => Some(field_layout_vt_local_guarded(component, local_types, v, visited)?),
    };
    Ok([ok_l, err_l])
}

// Kept as a symmetric mint-fresh-visited entry point in case a future
// value-walker call site needs one (matches the outer-scope
// `record_field_layouts` wrapper). Currently only the `_guarded`
// variant is on the hot path.
#[allow(dead_code)]
fn record_field_layouts_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    fields: &[RecordField],
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    record_field_layouts_local_guarded(component, local_types, fields, &mut visited)
}

fn record_field_layouts_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    fields: &[RecordField],
    visited: &mut RefVisited,
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut out = Vec::with_capacity(fields.len());
    for f in fields {
        out.push(field_layout_vt_local_guarded(component, local_types, &f.ty, visited)?);
    }
    Ok(out)
}

#[allow(dead_code)]
fn tuple_element_layouts_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    elements: &[ValType],
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    tuple_element_layouts_local_guarded(component, local_types, elements, &mut visited)
}

fn tuple_element_layouts_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    elements: &[ValType],
    visited: &mut RefVisited,
) -> Result<Vec<FieldLayout>, RuntimeError> {
    let mut out = Vec::with_capacity(elements.len());
    for e in elements {
        out.push(field_layout_vt_local_guarded(component, local_types, e, visited)?);
    }
    Ok(out)
}

fn variant_payload_layouts_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
) -> Result<Vec<Option<FieldLayout>>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    variant_payload_layouts_local_guarded(component, local_types, cases, &mut visited)
}

fn variant_payload_layouts_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    visited: &mut RefVisited,
) -> Result<Vec<Option<FieldLayout>>, RuntimeError> {
    let mut out = Vec::with_capacity(cases.len());
    for c in cases {
        out.push(match &c.ty {
            None => None,
            Some(vt) => Some(field_layout_vt_local_guarded(component, local_types, vt, visited)?),
        });
    }
    Ok(out)
}

fn variant_case_flats_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
) -> Result<Vec<Option<Vec<CoreFlatType>>>, RuntimeError> {
    let mut out = Vec::with_capacity(cases.len());
    for c in cases {
        out.push(match &c.ty {
            None => None,
            Some(vt) => Some(flatten_vt_local(component, local_types, vt)?),
        });
    }
    Ok(out)
}

/// Wall 12: resolve a `DefValType::Own(target)` / `DefValType::Borrow(target)`
/// target — which is a [`TypeIdx`] in the type space where the enclosing
/// `DefValType` was declared — to the [`ResourceId`] the runtime's
/// resource tables are keyed by.
///
/// The outer path (`local_types == None`) delegates to
/// [`ResourceCtx::resource_id`], which reads the outer's
/// `type_idx_to_id` map that [`crate::build_resource_id_index`] builds
/// at instantiate time by walking `types_by_idx`.
///
/// The interface-local path (`local_types == Some(_)`) hits the same
/// mapping first when the local override happens to be a Ref that
/// numerically coincides with an outer resource slot, then falls
/// through to a local-space chase: the local slot may materialise as
/// a `TypeDef::Resource(ResourceType::Defined(DefinedResource { id, ... }))`
/// whose `id` we can use verbatim (the outer's `build_resource_id_index`
/// already keyed the shared table by that same id when it walked the
/// outer's `types_by_idx` — the interface's local Ref and the outer's
/// numeric Ref reach the SAME `ResourceId`). Imported / abstract
/// resource bodies (`ResourceType::Imported(_)`) don't carry a
/// concrete id in the local slot — we surface the same
/// `UnknownResourceType` diagnostic those had pre-wall-12, but named
/// with the local target to point the next-rung agent at the
/// enclosing interface rather than at the outer type space.
pub(crate) fn resolve_resource_id_local(
    _component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    target: TypeIdx,
    resources: &ResourceCtx<'_>,
) -> Result<ResourceId, RuntimeError> {
    // Direct local hit: the interface's local slot carries a concrete
    // `TypeDef::Resource(Defined(_))` body — use its id verbatim.
    if let Some(lts) = local_types {
        if let Some(Some(td)) = lts.get(target.0 as usize) {
            match td {
                TypeDef::Resource(ResourceType::Defined(dr)) => return Ok(dr.id),
                TypeDef::Resource(ResourceType::Imported(_)) => {
                    // Imported / abstract resource: no concrete id in
                    // the local slot itself. The outer preimage
                    // mapping (below) resolves it.
                }
                _ => {
                    // Non-resource local body reached via a `Ref` in
                    // Own/Borrow position — the wire wants a handle
                    // but the type refers to something else. Fall
                    // through to the outer lookup for the same
                    // diagnostic as before.
                }
            }
        }
    }
    // Wall 12: consult the outer-preimage table. When the local slot
    // is `None` (abstract `type (sub resource)` export) or an
    // `Imported(_)` bound, its outer counterpart lives at some
    // `Alias::InstanceExport { sort: Type, instance: <iface>, name }`
    // slot in the outer's `types_by_idx`; [`crate::resolve_interface_func_slot`]
    // maps that at synth time and threads it here via
    // [`ResourceCtx::local_to_outer_res`].
    //
    // M15.7g: `local_to_outer` values in the reserved sentinel range
    // `[SUBRES_SYNTH_BASE, u32::MAX]` are not real outer TypeIdxes —
    // they encode a "synthetic imported-scope preimage" the eager
    // scan in `resolve_interface_func_slot` layers on for
    // `Export(Type(SubResource))` slots the outer never aliased.
    // Decode to a pass-through imported-scope [`ResourceId`] directly;
    // do NOT probe `type_idx_to_id` at that key (which is guaranteed
    // absent — `types_by_idx.len()` never approaches u32::MAX).
    if let Some(preimages) = resources.local_to_outer_res {
        if let Some(Some(outer_idx)) = preimages.get(target.0 as usize) {
            if outer_idx.0 >= crate::SUBRES_SYNTH_BASE {
                let slot = outer_idx.0 - crate::SUBRES_SYNTH_BASE;
                return Ok(ResourceId::new(u32::MAX, slot));
            }
            if let Ok(id) = resources.resource_id(*outer_idx) {
                return Ok(id);
            }
        }
    }
    // Try the outer's `type_idx_to_id` as-is — the historical fallback
    // for callers that walk outer TypeIdxes directly (no interface-local
    // context).
    if let Ok(id) = resources.resource_id(target) {
        return Ok(id);
    }
    // M15.7f: last-resort synthetic imported-scope pass-through.
    //
    // **M15.7g update.** This branch used to be the primary path for
    // the wac-plug shim shape (unaliased abstract SubResource in an
    // interface body). M15.7g moved the id-minting one level earlier
    // — [`crate::resolve_interface_func_slot`] now layers a
    // sentinel outer preimage on every SubResource slot the outer
    // never aliased, and the preimage-consulting branch above decodes
    // that sentinel to the same `ResourceId::new(u32::MAX, slot)`
    // this branch would produce. The M15.7f shape reaches this
    // fallback ONLY when the caller did not go through
    // [`crate::resolve_interface_func_slot`] (i.e. no local_types /
    // preimage capture), which in practice is only the M15.7f unit
    // test itself. A trampoline-driven shape landing here after
    // M15.7g signals a scan gap: some new decl shape leaves a slot
    // `None` in `local_to_outer` when it should carry either a real
    // outer TypeIdx or a sentinel. Preserved as-is (Approach A: keep
    // the fallback) so the pipeline never silently traps on a shape
    // the walker hasn't been taught yet.
    //
    // A canon-lower / lift walker for a HostCallback trampoline can
    // reach an Own/Borrow arm whose `target` names an interface-local
    // slot for an abstract resource that:
    //   1. has no materialised local body (SubResource export → slot
    //      populated as `None` by `resolve_interface_func_slot`), AND
    //   2. has no outer preimage in `local_to_outer_res` (the
    //      named-export scan in `resolve_interface_func_slot` layers
    //      preimages only for resources the enclosing component's
    //      `types_by_idx` transitively aliases via
    //      `Alias::InstanceExport { sort: Type, instance: <import>,
    //      name }`, and M15.7g's sentinel scan layers them on for
    //      SubResource slots — so this branch fires only when the
    //      caller synthesized ResourceCtx without going through
    //      `resolve_interface_func_slot`), AND
    //   3. does not resolve via the outer's `type_idx_to_id` either.
    //
    // Concrete surface (M15.7f): the wac-composed
    // `tvm-runtime-component-vits-webgpu` shim imports
    // `browser:webgpu/gpu@0.8.0`. Its interface-type body declares
    // ~24 exported resources; the shim's Rust body directly touches
    // only a subset. wit-bindgen / cargo-component only emit outer
    // aliases for the resources the Rust body actually references —
    // e.g. `buffer`, `command-encoder`, but NOT `command-buffer` (the
    // shim never calls `[method]command-encoder.finish` from Rust,
    // yet the interface's type body still declares that method,
    // whose signature returns `own<command-buffer>`).
    //
    // When the runtime synthesises the trampoline for the shim's
    // imported `command-encoder.finish`, the callback closure captures
    // the interface's local type space (`local_types.len == 139`,
    // with slot 12 == `command-buffer` SubResource → None) and its
    // preimage table (slot 12 → None because no outer alias).
    // Lowering the callback's `own<command-buffer>` result reaches
    // this fallback.
    //
    // Correct behaviour for this shape is byte-identical wire
    // pass-through: the shim is a conduit, not the resource's
    // authoritative registry. Synthesize a stable, deterministic
    // imported-scope ResourceId (`component_scope == u32::MAX`) so
    // `ResourceCtx::adopt_wire_handle` / `wire_of_by_id` take their
    // `is_imported_resource` early-out branches and pass the raw
    // handle bits through unmodified. The synthetic slot is derived
    // from the local TypeIdx so subsequent calls into the same
    // callback re-use the same id (registry deduplication holds
    // whenever a shared table happens to also be present).
    //
    // This is safe under the invariant that a HostCallback trampoline
    // is always a conduit for its own<T>/borrow<T> results — the JS
    // side (or another shim on the far side of the conduit) owns the
    // authoritative table. If a future consumer wires an interface
    // whose local body genuinely NEEDS an outer-space resource id
    // here (defined-resource conduit), the walker will still hit
    // whichever authoritative id its wire counterpart uses via
    // step 1 or 2 above; only slots with no local body AND no
    // preimage AND no outer entry fall to the pass-through.
    Ok(ResourceId::new(u32::MAX, target.0))
}

/// Look up a variant case's position by label and return the index +
/// the owned case reference. Used by the flat / memory lower and store
/// paths.
fn variant_case_index(
    component: &Component,
    cases: &[VariantCase],
    label: &str,
) -> Result<usize, RuntimeError> {
    for (i, c) in cases.iter().enumerate() {
        let name = label_of(component, c.name)?;
        if name == label {
            return Ok(i);
        }
    }
    Err(RuntimeError::Canonical(CanonError::UnknownVariantCase(label.into())))
}

fn def_kind_str(dvt: &DefValType) -> &'static str {
    match dvt {
        DefValType::Prim(_) => "prim",
        DefValType::Record(_) => "record",
        DefValType::Variant(_) => "variant",
        DefValType::List(_) => "list",
        DefValType::Tuple(_) => "tuple",
        DefValType::Flags(_) => "flags",
        DefValType::Enum(_) => "enum",
        DefValType::Option(_) => "option",
        DefValType::Result { .. } => "result",
        DefValType::Own(_) => "own",
        DefValType::Borrow(_) => "borrow",
        DefValType::Stream(_) => "stream (deferred)",
        DefValType::Future(_) => "future (deferred)",
        DefValType::Map { .. } => "map (deferred)",
        DefValType::FixedLengthList { .. } => "fixed-length list (deferred)",
        DefValType::ErrorContext => "error-context (deferred)",
    }
}

fn label_of(component: &Component, id: wasmcm_ir::StringId) -> Result<&str, RuntimeError> {
    component.strings.get(id).ok_or_else(|| {
        RuntimeError::Unsupported("string table missing an interned label".into())
    })
}

// -----------------------------------------------------------------------------
// realloc convenience.
//
// The Canonical ABI's realloc convention is a 4-arg core func returning
// a single `i32`. Wrap `engine.call` in the `(orig_ptr, orig_size, align,
// new_size) -> new_ptr` shape the aggregate helpers expect.
// -----------------------------------------------------------------------------

/// Call the guest's `realloc` for a fresh allocation. `orig_ptr` and
/// `orig_size` are passed as zero to signal "new allocation" per the
/// CM Explainer / `CanonicalABI.md` `store_string_dynamic` convention.
pub(crate) fn call_realloc(
    engine: &mut impl HostEngine,
    realloc: FuncHandle,
    align: u32,
    size: u32,
) -> Result<u32, RuntimeError> {
    #[allow(clippy::cast_possible_wrap)]
    let args = [
        Value::I32(0),
        Value::I32(0),
        Value::I32(align as i32),
        Value::I32(size as i32),
    ];
    let results = engine.call(realloc, &args)?;
    match results.as_slice() {
        [Value::I32(ptr)] => {
            #[allow(clippy::cast_sign_loss)]
            Ok(*ptr as u32)
        }
        other => Err(RuntimeError::Unsupported(format!(
            "realloc returned {} core values; expected exactly one i32",
            other.len()
        ))),
    }
}

// -----------------------------------------------------------------------------
// String encode / decode.
//
// The canonical crate's `encode_string` / `decode_bytes` are private to
// its `mem` module. Reimplement here so the runtime can drive the
// realloc / memory ops without going through the canonical crate's
// `mem: &mut [u8]` interface (which does not fit wasmtime's bulk
// `memory_read` / `memory_write` API).
// -----------------------------------------------------------------------------

pub(crate) fn encode_string(
    s: &str,
    encoding: StringEncoding,
) -> Result<(Vec<u8>, u32, u32), RuntimeError> {
    match encoding {
        StringEncoding::Utf8 => {
            let bytes = s.as_bytes();
            if bytes.len() as u64 > CANON_ABI_MAX_STRING_BYTES {
                return Err(RuntimeError::Unsupported(
                    "utf-8 string exceeds MAX_STRING_BYTES".into(),
                ));
            }
            #[allow(clippy::cast_possible_truncation)]
            let tagged = bytes.len() as u32;
            Ok((bytes.to_vec(), tagged, 1))
        }
        StringEncoding::Utf16 => {
            let units: Vec<u16> = s.encode_utf16().collect();
            let byte_len = units.len().saturating_mul(2);
            if byte_len as u64 > CANON_ABI_MAX_STRING_BYTES {
                return Err(RuntimeError::Unsupported(
                    "utf-16 string exceeds MAX_STRING_BYTES".into(),
                ));
            }
            let mut out = Vec::with_capacity(byte_len);
            for u in &units {
                out.extend_from_slice(&u.to_le_bytes());
            }
            #[allow(clippy::cast_possible_truncation)]
            let tagged = units.len() as u32;
            Ok((out, tagged, 2))
        }
        StringEncoding::Latin1Utf16 => {
            // Try latin-1 first: every code point must fit in a u8.
            if s.chars().all(|c| (c as u32) <= 0xFF) {
                let mut out = Vec::with_capacity(s.chars().count());
                for c in s.chars() {
                    #[allow(clippy::cast_possible_truncation)]
                    let b = c as u32 as u8;
                    out.push(b);
                }
                if out.len() as u64 > CANON_ABI_MAX_STRING_BYTES {
                    return Err(RuntimeError::Unsupported(
                        "latin-1 string exceeds MAX_STRING_BYTES".into(),
                    ));
                }
                #[allow(clippy::cast_possible_truncation)]
                let tagged = out.len() as u32;
                Ok((out, tagged, 1))
            } else {
                let units: Vec<u16> = s.encode_utf16().collect();
                let byte_len = units.len().saturating_mul(2);
                if byte_len as u64 > CANON_ABI_MAX_STRING_BYTES {
                    return Err(RuntimeError::Unsupported(
                        "utf-16 (latin1+utf16) string exceeds MAX_STRING_BYTES".into(),
                    ));
                }
                let mut out = Vec::with_capacity(byte_len);
                for u in &units {
                    out.extend_from_slice(&u.to_le_bytes());
                }
                #[allow(clippy::cast_possible_truncation)]
                let tagged = (units.len() as u32) | UTF16_TAG;
                Ok((out, tagged, 2))
            }
        }
    }
}

pub(crate) fn decode_string(
    bytes: &[u8],
    declared: StringEncoding,
    tagged: u32,
) -> Result<String, RuntimeError> {
    let effective = match declared {
        StringEncoding::Utf8 => StringEncoding::Utf8,
        StringEncoding::Utf16 => StringEncoding::Utf16,
        StringEncoding::Latin1Utf16 => {
            if tagged & UTF16_TAG == 0 {
                StringEncoding::Latin1Utf16
            } else {
                StringEncoding::Utf16
            }
        }
    };
    match effective {
        StringEncoding::Utf8 => core::str::from_utf8(bytes)
            .map(ToString::to_string)
            .map_err(|_| {
                RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "valid utf-8",
                    found: "invalid utf-8",
                })
            }),
        StringEncoding::Utf16 => {
            if !bytes.len().is_multiple_of(2) {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "even byte count for utf-16",
                    found: "odd byte count",
                }));
            }
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let mut out = String::with_capacity(units.len());
            for r in core::char::decode_utf16(units) {
                let c = r.map_err(|e| {
                    RuntimeError::Canonical(CanonError::InvalidChar(u32::from(
                        e.unpaired_surrogate(),
                    )))
                })?;
                out.push(c);
            }
            Ok(out)
        }
        StringEncoding::Latin1Utf16 => {
            // At this point `tagged` had the utf-16 bit clear, so bytes
            // are 1 code point per byte in ISO/Latin-1. Every byte
            // 0x00..=0xFF is a valid USV — surrogates start at 0xD800.
            let mut out = String::with_capacity(bytes.len());
            for &b in bytes {
                out.push(char::from(b));
            }
            Ok(out)
        }
    }
}

// -----------------------------------------------------------------------------
// Flat lowering — component value → core arg sequence.
// -----------------------------------------------------------------------------

/// Convert a canonical [`CoreValue`] into a host-facing [`Value`]. The
/// canonical ABI's flat vocabulary is a four-arm subset of the seven-
/// arm core-Wasm value set, so this mapping is total.
fn cv_to_host(cv: CoreValue) -> Value {
    match cv {
        CoreValue::I32(x) => Value::I32(x),
        CoreValue::I64(x) => Value::I64(x),
        CoreValue::F32(x) => Value::F32(x),
        CoreValue::F64(x) => Value::F64(x),
    }
}

fn host_to_cv(v: Value) -> Result<CoreValue, RuntimeError> {
    match v {
        Value::I32(x) => Ok(CoreValue::I32(x)),
        Value::I64(x) => Ok(CoreValue::I64(x)),
        Value::F32(x) => Ok(CoreValue::F32(x)),
        Value::F64(x) => Ok(CoreValue::F64(x)),
        Value::V128(_) | Value::FuncRef(_) | Value::ExternRef(_) => Err(RuntimeError::Canonical(
            CanonError::TypeMismatch {
                expected: "canonical flat scalar",
                found: "non-flat core value (v128/funcref/externref)",
            },
        )),
    }
}

/// Lower a component value into its flat core-value sequence,
/// side-effecting the guest via `realloc` and `memory_write` for any
/// string / list payloads encountered along the way.
///
/// This is the M4 replacement for the M3 `flat_lower(&value)` path,
/// extended with memory-aware aggregate handling.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(crate) fn lower_flat_value(
    component: &Component,
    vt: &ValType,
    value: &ComponentValue,
    engine: &mut impl HostEngine,
    memory: Option<MemoryHandle>,
    realloc: Option<FuncHandle>,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<CoreValue>, RuntimeError> {
    // Scalars have a trivial, memory-independent flat form. Route them
    // through the canonical `flat_lower` directly.
    if let ValType::Prim(p) = vt {
        return match p {
            PrimValType::String => lower_flat_string(engine, memory, realloc, encoding, value),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "error-context is deferred (M4)".into(),
            )),
            _ => Ok(scalar_lower(vt, value)?),
        };
    }
    let dvt = resolve_def(component, vt)?;
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => lower_flat_string(engine, memory, realloc, encoding, value),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "error-context is deferred (M4)".into(),
            )),
            _ => Ok(scalar_lower(&ValType::Prim(*p), value)?),
        },
        DefValType::Record(fields) => {
            let ComponentValue::Record(field_values) = value else {
                return Err(type_mismatch("record", value));
            };
            if field_values.len() != fields.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "record with declared field count",
                    found: "record with mismatched field count",
                }));
            }
            let mut out = Vec::new();
            for (declared, (val_name, val)) in fields.iter().zip(field_values.iter()) {
                let decl_name = label_of(component, declared.name)?;
                if decl_name != val_name.as_str() {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record field name matches type declaration",
                        found: "record field name mismatch",
                    }));
                }
                let mut sub = lower_flat_value(
                    component,
                    &declared.ty,
                    val,
                    engine,
                    memory,
                    realloc,
                    encoding,
                    resources,
                )?;
                out.append(&mut sub);
            }
            Ok(out)
        }
        DefValType::Tuple(elements) => {
            let ComponentValue::Tuple(element_values) = value else {
                return Err(type_mismatch("tuple", value));
            };
            if element_values.len() != elements.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "tuple with declared element count",
                    found: "tuple with mismatched element count",
                }));
            }
            let mut out = Vec::new();
            for (elem_ty, val) in elements.iter().zip(element_values.iter()) {
                let mut sub = lower_flat_value(
                    component, elem_ty, val, engine, memory, realloc, encoding, resources,
                )?;
                out.append(&mut sub);
            }
            Ok(out)
        }
        DefValType::Flags(labels) => {
            let ComponentValue::Flags(set) = value else {
                return Err(type_mismatch("flags", value));
            };
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            // `set` is validated inside the canonical helper; the `_ = set;`
            // discard keeps the destructure explicit for the reader.
            let _ = set;
            Ok(wasmcm_canonical::flat_lower_flags(&borrowed, value)?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            Ok(wasmcm_canonical::flat_lower_enum(&borrowed, value)?)
        }
        DefValType::List(elem_ty) => {
            // ADR-018 Option B: `Bytes` fast path — the payload arrives
            // as a flat `Vec<u8>`, so we can skip the per-element
            // walker/witness loop and hand the byte slice straight to
            // `memory_write`. Only valid when the declared element
            // type is `u8`; a type mismatch is a validator bug.
            if let ComponentValue::Bytes(bytes) = value {
                if !matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    return Err(type_mismatch("list", value));
                }
                let memory = memory
                    .ok_or_else(|| unsupported_missing("list", "memory"))?;
                let realloc = realloc
                    .ok_or_else(|| unsupported_missing("list", "realloc"))?;
                let elem_align = align_of_vt(component, elem_ty)?;
                #[allow(clippy::cast_possible_truncation)]
                let count = bytes.len() as u32;
                let ptr = if count == 0 {
                    0
                } else {
                    let ptr = call_realloc(engine, realloc, elem_align, count)?;
                    engine.memory_write(memory, u64::from(ptr), bytes)?;
                    ptr
                };
                #[allow(clippy::cast_possible_wrap)]
                return Ok(vec![
                    CoreValue::I32(ptr as i32),
                    CoreValue::I32(count as i32),
                ]);
            }
            let ComponentValue::List(items) = value else {
                return Err(type_mismatch("list", value));
            };
            let memory =
                memory.ok_or_else(|| unsupported_missing("list", "memory"))?;
            let realloc = realloc
                .ok_or_else(|| unsupported_missing("list", "realloc"))?;
            let elem_size = size_of_vt(component, elem_ty)?;
            let elem_align = align_of_vt(component, elem_ty)?;
            #[allow(clippy::cast_possible_truncation)]
            let count = items.len() as u32;
            let ptr = if count == 0 {
                0
            } else {
                let total = elem_size
                    .checked_mul(count)
                    .ok_or_else(|| unsupported_overflow("list payload size"))?;
                let ptr = call_realloc(engine, realloc, elem_align, total)?;
                // ADR-018 MARSHAL-LIST-U8-BULK: `list<u8>` fast path
                // for the flat-lower path (Option A). Retained for
                // producers still building `List(Vec<U8>)`; the Option B
                // `Bytes` arm above skips even this witness loop.
                if matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    let mut bytes = Vec::with_capacity(items.len());
                    for item in items {
                        let ComponentValue::U8(b) = item else {
                            return Err(type_mismatch("u8", item));
                        };
                        bytes.push(*b);
                    }
                    engine.memory_write(memory, u64::from(ptr), &bytes)?;
                } else {
                    for (i, item) in items.iter().enumerate() {
                        #[allow(clippy::cast_possible_truncation)]
                        let step = (i as u32)
                            .checked_mul(elem_size)
                            .ok_or_else(|| unsupported_overflow("list element step"))?;
                        let addr = ptr
                            .checked_add(step)
                            .ok_or_else(|| unsupported_overflow("list element address"))?;
                        store_value_at(
                            component, elem_ty, item, engine, memory, addr, realloc, encoding,
                            resources,
                        )?;
                    }
                }
                ptr
            };
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![CoreValue::I32(ptr as i32), CoreValue::I32(count as i32)])
        }
        DefValType::Variant(cases) => lower_flat_variant(
            component, cases, value, engine, memory, realloc, encoding, resources,
        ),
        DefValType::Option(inner) => {
            let ComponentValue::Option(opt) = value else {
                return Err(type_mismatch("option", value));
            };
            let some_flat = flatten_vt(component, inner)?;
            let payload_slots: Vec<CoreValue> = match opt.as_deref() {
                None => Vec::new(),
                Some(pv) => lower_flat_value(
                    component, inner, pv, engine, memory, realloc, encoding, resources,
                )?,
            };
            // Delegate to the canonical helper. Reduces to
            // `flat_lower_variant` with cases `[("none", None), ("some",
            // Some(some_flat))]`; the closure is invoked at most once,
            // for the "some" case, with the payload slots we
            // pre-computed above (this avoids threading engine access
            // into the closure).
            Ok(wasmcm_canonical::flat_lower_option(
                &some_flat,
                value,
                |_v| Ok(payload_slots.clone()),
            )?)
        }
        DefValType::Result { ok, err } => {
            let ComponentValue::Result(r) = value else {
                return Err(type_mismatch("result", value));
            };
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt(component, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt(component, v)?),
            };
            let payload_slots: Vec<CoreValue> = match r {
                Ok(None) | Err(None) => Vec::new(),
                Ok(Some(pv)) => {
                    let ok_ty = ok.as_deref().ok_or(RuntimeError::Canonical(
                        CanonError::TypeMismatch {
                            expected: "result type declares an ok payload",
                            found: "value has ok payload but result type does not",
                        },
                    ))?;
                    lower_flat_value(
                        component, ok_ty, pv, engine, memory, realloc, encoding, resources,
                    )?
                }
                Err(Some(pv)) => {
                    let err_ty = err.as_deref().ok_or(RuntimeError::Canonical(
                        CanonError::TypeMismatch {
                            expected: "result type declares an err payload",
                            found: "value has err payload but result type does not",
                        },
                    ))?;
                    lower_flat_value(
                        component, err_ty, pv, engine, memory, realloc, encoding, resources,
                    )?
                }
            };
            // Route through `flat_lower_variant` with a single dispatch
            // closure so we only borrow the pre-computed payload slots
            // once (using `flat_lower_result`'s two-closure API would
            // require two mutable borrows of the same `payload_slots`).
            let cases_for_lower: [(&str, Option<&[CoreFlatType]>); 2] = [
                ("ok", ok_flat.as_deref()),
                ("err", err_flat.as_deref()),
            ];
            let variant = wasmcm_canonical::result_to_variant(value)?;
            let lowered = wasmcm_canonical::flat_lower_variant(
                &cases_for_lower,
                &variant,
                move |_idx, _v| Ok(payload_slots.clone()),
            )?;
            Ok(lowered)
        }
        // M6: lower `own<T>` / `borrow<T>` by translating the
        // host-side handle to the underlying rep value, then
        // reinterpreting the u32 rep bit-pattern as an i32 on the
        // flat wire. See `ResourceCtx` for the rationale behind
        // sending the rep (not the handle) across the boundary at
        // M6.
        // Wall 15: scalar-mode flat lower — see
        // [`ResourceCtx::wire_of`] for why the wire carries the raw
        // handle rather than the rep.
        DefValType::Own(target) => {
            let ComponentValue::Own(handle) = value else {
                return Err(type_mismatch("own", value));
            };
            let raw = resources.wire_of(*target, *handle, WireKind::Own)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![CoreValue::I32(raw as i32)])
        }
        DefValType::Borrow(target) => {
            let ComponentValue::Borrow(handle) = value else {
                return Err(type_mismatch("borrow", value));
            };
            let raw = resources.wire_of(*target, *handle, WireKind::Borrow)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![CoreValue::I32(raw as i32)])
        }
        other => Err(RuntimeError::Unsupported(format!(
            "flat-lower not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

/// Flat-lower a `variant` value by pre-computing the payload's flat
/// slots (via a recursive [`lower_flat_value`] call) and delegating
/// coercion + discriminant + join-slot padding to
/// [`wasmcm_canonical::flat_lower_variant`].
///
/// The two-phase split keeps the canonical helper's callback closure
/// engine-free — it just returns the pre-computed slots — which
/// sidesteps having to smuggle engine access + `RuntimeError` through
/// `Result<_, CanonError>`.
#[allow(clippy::too_many_arguments)]
fn lower_flat_variant(
    component: &Component,
    cases: &[VariantCase],
    value: &ComponentValue,
    engine: &mut impl HostEngine,
    memory: Option<MemoryHandle>,
    realloc: Option<FuncHandle>,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<CoreValue>, RuntimeError> {
    let ComponentValue::Variant { case, payload, .. } = value else {
        return Err(type_mismatch("variant", value));
    };
    let case_flats = variant_case_flats(component, cases)?;
    let labels: Vec<String> = cases
        .iter()
        .map(|c| label_of(component, c.name).map(ToString::to_string))
        .collect::<Result<_, _>>()?;
    let idx = variant_case_index(component, cases, case.as_str())?;
    let payload_slots: Vec<CoreValue> = match (payload.as_deref(), cases[idx].ty.as_ref()) {
        (Some(pv), Some(payload_ty)) => {
            lower_flat_value(component, payload_ty, pv, engine, memory, realloc, encoding, resources)?
        }
        (None, None) => Vec::new(),
        (Some(_), None) => {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "payload-less variant case",
                found: "variant case with payload",
            }));
        }
        (None, Some(_)) => {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "variant case with payload",
                found: "payload-less variant value",
            }));
        }
    };
    let borrowed: Vec<Option<&[CoreFlatType]>> = case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lower: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();
    Ok(wasmcm_canonical::flat_lower_variant(
        &cases_for_lower,
        value,
        move |_i, _v| Ok(payload_slots.clone()),
    )?)
}

fn scalar_lower(vt: &ValType, value: &ComponentValue) -> Result<Vec<CoreValue>, RuntimeError> {
    let flat = wasmcm_canonical::flat_lower(value);
    if flat.is_empty() {
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "scalar-lower produces a flat slot",
            found: "aggregate value on scalar path",
        }));
    }
    let _ = vt;
    Ok(flat)
}

fn lower_flat_string(
    engine: &mut impl HostEngine,
    memory: Option<MemoryHandle>,
    realloc: Option<FuncHandle>,
    encoding: StringEncoding,
    value: &ComponentValue,
) -> Result<Vec<CoreValue>, RuntimeError> {
    let ComponentValue::Str(s) = value else {
        return Err(type_mismatch("string", value));
    };
    let memory = memory.ok_or_else(|| unsupported_missing("string", "memory"))?;
    let realloc = realloc.ok_or_else(|| unsupported_missing("string", "realloc"))?;
    let (payload, tagged, align) = encode_string(s, encoding)?;
    #[allow(clippy::cast_possible_truncation)]
    let payload_len = payload.len() as u32;
    let ptr = if payload_len == 0 {
        0
    } else {
        let p = call_realloc(engine, realloc, align, payload_len)?;
        engine.memory_write(memory, u64::from(p), &payload)?;
        p
    };
    #[allow(clippy::cast_possible_wrap)]
    Ok(vec![
        CoreValue::I32(ptr as i32),
        CoreValue::I32(tagged as i32),
    ])
}

fn resolve_labels(
    component: &Component,
    ids: &[wasmcm_ir::StringId],
) -> Result<Vec<String>, RuntimeError> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(label_of(component, *id)?.to_string());
    }
    Ok(out)
}

fn type_mismatch(expected: &'static str, found: &ComponentValue) -> RuntimeError {
    RuntimeError::Canonical(CanonError::TypeMismatch {
        expected,
        found: found.kind_str(),
    })
}

fn unsupported_missing(kind: &str, opt: &str) -> RuntimeError {
    RuntimeError::Unsupported(format!(
        "canon lift for a {kind} value requires {opt}, but the export's canon opts did not \
         supply one"
    ))
}

fn unsupported_overflow(what: &str) -> RuntimeError {
    RuntimeError::Unsupported(format!("{what} overflowed u32"))
}

// -----------------------------------------------------------------------------
// Flat lifting — core result sequence → component value.
// -----------------------------------------------------------------------------

/// Lift a component value out of a flat core-value slice, reading
/// string / list payloads out of guest memory when the type demands it.
///
/// `cursor` is advanced by the number of flat slots consumed.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(crate) fn lift_flat_value(
    component: &Component,
    vt: &ValType,
    core_vals: &[CoreValue],
    cursor: &mut usize,
    engine: &mut impl HostEngine,
    memory: Option<MemoryHandle>,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let flat = flatten_vt(component, vt)?;
    let start = *cursor;
    let end = start
        .checked_add(flat.len())
        .ok_or_else(|| unsupported_overflow("flat cursor"))?;
    if end > core_vals.len() {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: flat.len(),
            found: core_vals.len().saturating_sub(start),
        }));
    }
    let slice = &core_vals[start..end];
    *cursor = end;

    if let ValType::Prim(p) = vt {
        return match p {
            PrimValType::String => lift_flat_string(engine, memory, encoding, slice),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "error-context is deferred (M4)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        };
    }
    let dvt = resolve_def(component, vt)?;
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => lift_flat_string(engine, memory, encoding, slice),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "error-context is deferred (M4)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        },
        DefValType::Record(fields) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                let name = label_of(component, f.name)?.to_string();
                let val = lift_flat_value(
                    component,
                    &f.ty,
                    slice,
                    &mut sub_cursor,
                    engine,
                    memory,
                    encoding,
                    resources,
                )?;
                out.push((name, val));
            }
            Ok(ComponentValue::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(elements.len());
            for elem in elements {
                let val = lift_flat_value(
                    component,
                    elem,
                    slice,
                    &mut sub_cursor,
                    engine,
                    memory,
                    encoding,
                    resources,
                )?;
                out.push(val);
            }
            Ok(ComponentValue::Tuple(out))
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            let mut sub_cursor = 0usize;
            Ok(wasmcm_canonical::flat_lift_flags(
                &borrowed,
                slice,
                &mut sub_cursor,
            )?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            let mut sub_cursor = 0usize;
            Ok(wasmcm_canonical::flat_lift_enum(
                &borrowed,
                slice,
                &mut sub_cursor,
            )?)
        }
        DefValType::List(elem_ty) => {
            let memory =
                memory.ok_or_else(|| unsupported_missing("list", "memory"))?;
            let (ptr, count) = pair_i32(slice)?;
            load_list(
                component, elem_ty, engine, memory, ptr, count, encoding, resources,
            )
        }
        DefValType::Variant(cases) => {
            lift_flat_variant(component, cases, slice, engine, memory, encoding, resources)
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt(component, inner)?;
            // Delegate through the canonical helper. The callback fires
            // at most once (for the "some" case); we smuggle
            // [`RuntimeError`] out via a [`RefCell`] because
            // `flat_lift_option`'s callback signature returns
            // [`CanonError`].
            let smuggled: core::cell::RefCell<Option<RuntimeError>> =
                core::cell::RefCell::new(None);
            let mut sub_cursor = 0usize;
            let out = wasmcm_canonical::flat_lift_option(
                &some_flat,
                slice,
                &mut sub_cursor,
                |coerced_slots| {
                    let mut c = 0usize;
                    match lift_flat_value(
                        component,
                        inner,
                        coerced_slots,
                        &mut c,
                        engine,
                        memory,
                        encoding,
                        resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            *smuggled.borrow_mut() = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(re) = smuggled.into_inner() {
                return Err(re);
            }
            Ok(out?)
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt(component, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt(component, v)?),
            };
            // Route through `flat_lift_variant` with a single dispatch
            // closure so we only borrow `engine` once (using
            // `flat_lift_result`'s two-closure API would require two
            // mutable borrows of the same engine reference).
            let cases_for_lift: [(&str, Option<&[CoreFlatType]>); 2] = [
                ("ok", ok_flat.as_deref()),
                ("err", err_flat.as_deref()),
            ];
            let smuggled: core::cell::RefCell<Option<RuntimeError>> =
                core::cell::RefCell::new(None);
            let mut sub_cursor = 0usize;
            let variant = wasmcm_canonical::flat_lift_variant(
                &cases_for_lift,
                slice,
                &mut sub_cursor,
                |case_idx, coerced_slots| {
                    let payload_ty = if case_idx == 0 {
                        ok.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result ok payload declared",
                            found: "no ok type but callback fired for ok",
                        })?
                    } else {
                        err.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result err payload declared",
                            found: "no err type but callback fired for err",
                        })?
                    };
                    let mut c = 0usize;
                    match lift_flat_value(
                        component,
                        payload_ty,
                        coerced_slots,
                        &mut c,
                        engine,
                        memory,
                        encoding,
                        resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            *smuggled.borrow_mut() = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(re) = smuggled.into_inner() {
                return Err(re);
            }
            Ok(wasmcm_canonical::variant_to_result(variant?)?)
        }
        // Wall 15: scalar-mode flat lift — adopt the wire's i32 as
        // either a STD-canon-ABI handle-index or a fresh M6-mode
        // rep. See [`ResourceCtx::adopt_wire_handle_by_ty`].
        DefValType::Own(target) => {
            let raw = handle_slot_i32(slice)?;
            let handle = resources.adopt_wire_handle_by_ty(*target, raw)?;
            Ok(ComponentValue::Own(handle))
        }
        // Wall 15: symmetric with the `Own` arm above. The bare
        // scalar borrow-return direction is unusual (a callee
        // returning a borrow implies the caller lent it a handle and
        // the callee is handing that reference back), but the wall-15
        // adopt-mode wire is defined uniformly.
        DefValType::Borrow(target) => {
            let raw = handle_slot_i32(slice)?;
            let handle = resources.adopt_wire_handle_by_ty(*target, raw)?;
            Ok(ComponentValue::Borrow(handle))
        }
        // Path B (M12d follow-up): stream/future handles ride the
        // same single-slot i32 wire. No resource-table adoption —
        // the handle points into StreamTable/FutureTable, which the
        // JS-side consumer drives out-of-band via a dedicated
        // runtime-guest export.
        DefValType::Stream(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Stream(raw))
        }
        DefValType::Future(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Future(raw))
        }
        other => Err(RuntimeError::Unsupported(format!(
            "flat-lift not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

/// Extract the u32 rep the guest returned in a single-i32 flat slot,
/// used by the `own<T>` / `borrow<T>` lift path.
#[allow(clippy::cast_sign_loss)]
fn handle_slot_i32(slice: &[CoreValue]) -> Result<u32, RuntimeError> {
    match slice {
        [CoreValue::I32(v)] => Ok(*v as u32),
        _ => Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "single-i32 resource handle/rep slot",
            found: "different flat shape",
        })),
    }
}

/// Flat-lift a `variant` value. Same "pre-compute what we can" pattern
/// as [`lower_flat_variant`], but for lift we cannot know the case
/// until we read the discriminant off the wire — the payload has to
/// be lifted from *inside* the canonical helper's callback. We smuggle
/// any [`RuntimeError`] the recursive lift produces through a
/// [`core::cell::RefCell`] because the callback signature is fixed at
/// `Result<_, CanonError>`.
fn lift_flat_variant(
    component: &Component,
    cases: &[VariantCase],
    slice: &[CoreValue],
    engine: &mut impl HostEngine,
    memory: Option<MemoryHandle>,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let case_flats = variant_case_flats(component, cases)?;
    let labels: Vec<String> = cases
        .iter()
        .map(|c| label_of(component, c.name).map(ToString::to_string))
        .collect::<Result<_, _>>()?;
    let borrowed: Vec<Option<&[CoreFlatType]>> = case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lift: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let smuggled: core::cell::RefCell<Option<RuntimeError>> =
        core::cell::RefCell::new(None);
    let mut sub_cursor = 0usize;
    let out = wasmcm_canonical::flat_lift_variant(
        &cases_for_lift,
        slice,
        &mut sub_cursor,
        |case_idx, coerced_slots| {
            let payload_ty = cases[case_idx]
                .ty
                .as_ref()
                .expect("callback only fires when case has payload");
            let mut c = 0usize;
            match lift_flat_value(
                component,
                payload_ty,
                coerced_slots,
                &mut c,
                engine,
                memory,
                encoding,
                resources,
            ) {
                Ok(v) => Ok(v),
                Err(e) => {
                    *smuggled.borrow_mut() = Some(e);
                    Err(CanonError::TypeMismatch {
                        expected: "runtime error smuggled",
                        found: "runtime error smuggled",
                    })
                }
            }
        },
    );
    if let Some(re) = smuggled.into_inner() {
        return Err(re);
    }
    Ok(out?)
}

fn lift_flat_string(
    engine: &mut impl HostEngine,
    memory: Option<MemoryHandle>,
    encoding: StringEncoding,
    slice: &[CoreValue],
) -> Result<ComponentValue, RuntimeError> {
    let memory = memory.ok_or_else(|| unsupported_missing("string", "memory"))?;
    let (ptr, tagged) = pair_i32(slice)?;
    let s = load_string(engine, memory, ptr, tagged, encoding)?;
    Ok(ComponentValue::Str(s))
}

fn pair_i32(slice: &[CoreValue]) -> Result<(u32, u32), RuntimeError> {
    match slice {
        [CoreValue::I32(a), CoreValue::I32(b)] => {
            #[allow(clippy::cast_sign_loss)]
            Ok((*a as u32, *b as u32))
        }
        _ => Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "(i32, i32) pair",
            found: "different flat shape",
        })),
    }
}

// -----------------------------------------------------------------------------
// Memory-mode load / store (recursive; engine-mediated).
// -----------------------------------------------------------------------------

/// Store a value at `offset` in guest linear memory. Aggregate values
/// recurse; string / list payloads go through `realloc` + a targeted
/// `memory_write`.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(crate) fn store_value_at(
    component: &Component,
    vt: &ValType,
    value: &ComponentValue,
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    if let ValType::Prim(p) = vt {
        return store_prim_at(component, *p, value, engine, memory, offset, realloc, encoding);
    }
    let dvt = resolve_def(component, vt)?;
    match dvt {
        DefValType::Prim(p) => {
            store_prim_at(component, *p, value, engine, memory, offset, realloc, encoding)
        }
        DefValType::Record(fields) => {
            let ComponentValue::Record(field_values) = value else {
                return Err(type_mismatch("record", value));
            };
            if field_values.len() != fields.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "record with declared field count",
                    found: "record with mismatched field count",
                }));
            }
            let mut cursor = offset;
            for (declared, (val_name, val)) in fields.iter().zip(field_values.iter()) {
                let decl_name = label_of(component, declared.name)?;
                if decl_name != val_name.as_str() {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record field name matches type declaration",
                        found: "record field name mismatch",
                    }));
                }
                let field_align = align_of_vt(component, &declared.ty)?;
                let field_size = size_of_vt(component, &declared.ty)?;
                cursor = align_up(cursor, field_align);
                store_value_at(
                    component,
                    &declared.ty,
                    val,
                    engine,
                    memory,
                    cursor,
                    realloc,
                    encoding,
                    resources,
                )?;
                cursor = cursor.saturating_add(field_size);
            }
            Ok(())
        }
        DefValType::Tuple(elements) => {
            let ComponentValue::Tuple(element_values) = value else {
                return Err(type_mismatch("tuple", value));
            };
            if element_values.len() != elements.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "tuple with declared element count",
                    found: "tuple with mismatched element count",
                }));
            }
            let mut cursor = offset;
            for (elem_ty, val) in elements.iter().zip(element_values.iter()) {
                let elem_align = align_of_vt(component, elem_ty)?;
                let elem_size = size_of_vt(component, elem_ty)?;
                cursor = align_up(cursor, elem_align);
                store_value_at(
                    component, elem_ty, val, engine, memory, cursor, realloc, encoding,
                    resources,
                )?;
                cursor = cursor.saturating_add(elem_size);
            }
            Ok(())
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            let ComponentValue::Flags(set) = value else {
                return Err(type_mismatch("flags", value));
            };
            #[allow(clippy::cast_possible_truncation)]
            let n = labels.len() as u32;
            let need = size_of_flags(n);
            if need == 0 {
                if let Some(first) = set.first() {
                    return Err(RuntimeError::Canonical(CanonError::UnknownFlagLabel(
                        first.clone(),
                    )));
                }
                return Ok(());
            }
            let mut scratch = vec![0u8; need as usize];
            wasmcm_canonical::store_flags(&borrowed, set, &mut scratch, 0)?;
            engine.memory_write(memory, u64::from(offset), &scratch)?;
            Ok(())
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            #[allow(clippy::cast_possible_truncation)]
            let n = cases.len() as u32;
            let width = discriminant_size(n);
            let mut scratch = vec![0u8; width as usize];
            wasmcm_canonical::store_enum(&borrowed, value, &mut scratch, 0)?;
            engine.memory_write(memory, u64::from(offset), &scratch)?;
            Ok(())
        }
        DefValType::List(elem_ty) => {
            // ADR-018 Option B: `Bytes` fast path — memcpy without a
            // per-element walker. Ships alongside the Option A
            // `List(Vec<U8>)` path below for backward compat.
            if let ComponentValue::Bytes(bytes) = value {
                if !matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    return Err(type_mismatch("list", value));
                }
                let elem_align = align_of_vt(component, elem_ty)?;
                #[allow(clippy::cast_possible_truncation)]
                let count = bytes.len() as u32;
                let ptr = if count == 0 {
                    0
                } else {
                    let ptr = call_realloc(engine, realloc, elem_align, count)?;
                    engine.memory_write(memory, u64::from(ptr), bytes)?;
                    ptr
                };
                let mut header = [0u8; 8];
                header[..4].copy_from_slice(&ptr.to_le_bytes());
                header[4..].copy_from_slice(&count.to_le_bytes());
                engine.memory_write(memory, u64::from(offset), &header)?;
                return Ok(());
            }
            let ComponentValue::List(items) = value else {
                return Err(type_mismatch("list", value));
            };
            let elem_size = size_of_vt(component, elem_ty)?;
            let elem_align = align_of_vt(component, elem_ty)?;
            #[allow(clippy::cast_possible_truncation)]
            let count = items.len() as u32;
            let ptr = if count == 0 {
                0
            } else {
                let total = elem_size
                    .checked_mul(count)
                    .ok_or_else(|| unsupported_overflow("list payload size"))?;
                let ptr = call_realloc(engine, realloc, elem_align, total)?;
                // ADR-018 MARSHAL-LIST-U8-BULK (Option A): retained
                // for producers that still hand us `List(Vec<U8>)`.
                if matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    let mut bytes = Vec::with_capacity(items.len());
                    for item in items {
                        let ComponentValue::U8(b) = item else {
                            return Err(type_mismatch("u8", item));
                        };
                        bytes.push(*b);
                    }
                    engine.memory_write(memory, u64::from(ptr), &bytes)?;
                } else {
                    for (i, item) in items.iter().enumerate() {
                        #[allow(clippy::cast_possible_truncation)]
                        let step = (i as u32)
                            .checked_mul(elem_size)
                            .ok_or_else(|| unsupported_overflow("list element step"))?;
                        let addr = ptr
                            .checked_add(step)
                            .ok_or_else(|| unsupported_overflow("list element address"))?;
                        store_value_at(
                            component, elem_ty, item, engine, memory, addr, realloc, encoding,
                            resources,
                        )?;
                    }
                }
                ptr
            };
            let mut header = [0u8; 8];
            header[..4].copy_from_slice(&ptr.to_le_bytes());
            header[4..].copy_from_slice(&count.to_le_bytes());
            engine.memory_write(memory, u64::from(offset), &header)?;
            Ok(())
        }
        DefValType::Variant(cases) => store_variant_at(
            component, cases, value, engine, memory, offset, realloc, encoding, resources,
        ),
        DefValType::Option(inner) => {
            let ComponentValue::Option(_) = value else {
                return Err(type_mismatch("option", value));
            };
            // Despecialize `option<T>` to `variant { none, some(T) }`
            // and reuse the variant memory-store path. Case labels are
            // fixed strings; we synthesise a pseudo-VariantCase list
            // via a helper that carries the payload valtype but no
            // interned label (labels are read only for lookup, and the
            // dispatch happens through the value's own Option arm).
            let variant = wasmcm_canonical::option_to_variant(value)?;
            store_option_or_result_variant(
                component,
                &[("none", None), ("some", Some(inner))],
                &variant,
                engine,
                memory,
                offset,
                realloc,
                encoding,
                resources,
            )
        }
        DefValType::Result { ok, err } => {
            let ComponentValue::Result(_) = value else {
                return Err(type_mismatch("result", value));
            };
            let variant = wasmcm_canonical::result_to_variant(value)?;
            store_option_or_result_variant(
                component,
                &[("ok", ok.as_deref()), ("err", err.as_deref())],
                &variant,
                engine,
                memory,
                offset,
                realloc,
                encoding,
                resources,
            )
        }
        // Wall 15: memory-mode store for a bare `own<T>` / `borrow<T>`
        // writes the handle's raw i32 at `offset` — the standard
        // Canonical-ABI wire the wit-bindgen-compiled counterpart's
        // `canon.resource.rep/drop` looks up. See
        // [`ResourceCtx::wire_of_by_id`] for the M6-vs-STD
        // reconciliation (for fresh gen=0 slots — the common case —
        // handle raw and rep numerically coincide, so the M6 counter
        // fixture's guest-side "wire is rep" interpretation still
        // resolves the same value).
        DefValType::Own(target) => {
            let ComponentValue::Own(handle) = value else {
                return Err(type_mismatch("own", value));
            };
            let raw = resources.wire_of(*target, *handle, WireKind::Own)?;
            let bytes = raw.to_le_bytes();
            engine.memory_write(memory, u64::from(offset), &bytes)?;
            Ok(())
        }
        DefValType::Borrow(target) => {
            let ComponentValue::Borrow(handle) = value else {
                return Err(type_mismatch("borrow", value));
            };
            let raw = resources.wire_of(*target, *handle, WireKind::Borrow)?;
            let bytes = raw.to_le_bytes();
            engine.memory_write(memory, u64::from(offset), &bytes)?;
            Ok(())
        }
        other => Err(RuntimeError::Unsupported(format!(
            "memory-store not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

/// Memory-mode store for a `variant`. Writes the discriminant (width per
/// [`discriminant_size`]) then the selected case's payload at
/// `variant_payload_offset` past `offset`. The union-style layout means
/// the payload region is sized for the widest case, and the trailing
/// bytes of shorter payloads are left as-is — matching the canonical
/// crate's `store_variant`.
#[allow(clippy::too_many_arguments)]
fn store_variant_at(
    component: &Component,
    cases: &[VariantCase],
    value: &ComponentValue,
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    let ComponentValue::Variant { case, payload, .. } = value else {
        return Err(type_mismatch("variant", value));
    };
    let idx = variant_case_index(component, cases, case.as_str())?;
    let selected = &cases[idx];
    match (payload.is_some(), selected.ty.is_some()) {
        (true, true) | (false, false) => {}
        (true, false) => {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "payload-less variant case",
                found: "variant case with payload",
            }));
        }
        (false, true) => {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "variant case with payload",
                found: "payload-less variant value",
            }));
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    let width = discriminant_size(n_cases);
    #[allow(clippy::cast_possible_truncation)]
    let raw = idx as u32;
    write_discriminant(engine, memory, offset, width, raw)?;
    let payloads = variant_payload_layouts(component, cases)?;
    let payload_off = offset.saturating_add(variant_payload_offset(&payloads));
    if let (Some(payload_val), Some(payload_ty)) = (payload.as_deref(), selected.ty.as_ref()) {
        store_value_at(
            component,
            payload_ty,
            payload_val,
            engine,
            memory,
            payload_off,
            realloc,
            encoding,
            resources,
        )?;
    }
    Ok(())
}

/// Memory-mode store for the `option<T>` / `result<T, E>`
/// despecialization: caller supplies a synthetic case list
/// `[(label, Option<&ValType>)]` and the pre-despecialized
/// `ComponentValue::Variant`. Shares layout with [`store_variant_at`]
/// via a per-call synthesis of the payload layouts.
#[allow(clippy::too_many_arguments)]
fn store_option_or_result_variant(
    component: &Component,
    cases: &[(&str, Option<&ValType>)],
    value: &ComponentValue,
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    let ComponentValue::Variant { case, payload, .. } = value else {
        return Err(type_mismatch("variant (despecialized)", value));
    };
    let idx = cases
        .iter()
        .position(|(l, _)| *l == case.as_str())
        .ok_or_else(|| {
            RuntimeError::Canonical(CanonError::UnknownVariantCase(case.clone()))
        })?;
    let (_, case_ty) = cases[idx];
    match (payload.is_some(), case_ty.is_some()) {
        (true, true) | (false, false) => {}
        (true, false) => {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "payload-less variant case",
                found: "variant case with payload",
            }));
        }
        (false, true) => {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "variant case with payload",
                found: "payload-less variant value",
            }));
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    let width = discriminant_size(n_cases);
    #[allow(clippy::cast_possible_truncation)]
    let raw = idx as u32;
    write_discriminant(engine, memory, offset, width, raw)?;
    let mut payloads: Vec<Option<FieldLayout>> = Vec::with_capacity(cases.len());
    for (_, ty) in cases {
        payloads.push(match ty {
            None => None,
            Some(v) => Some(field_layout_vt(component, v)?),
        });
    }
    let payload_off = offset.saturating_add(variant_payload_offset(&payloads));
    if let (Some(payload_val), Some(payload_ty)) = (payload.as_deref(), case_ty) {
        store_value_at(
            component,
            payload_ty,
            payload_val,
            engine,
            memory,
            payload_off,
            realloc,
            encoding,
            resources,
        )?;
    }
    Ok(())
}

/// Write a variant's / enum's discriminant to guest memory at `offset`
/// using the width dictated by [`discriminant_size`].
fn write_discriminant(
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    width: u32,
    raw: u32,
) -> Result<(), RuntimeError> {
    match width {
        1 => {
            #[allow(clippy::cast_possible_truncation)]
            let byte = [raw as u8];
            engine.memory_write(memory, u64::from(offset), &byte)?;
        }
        2 => {
            #[allow(clippy::cast_possible_truncation)]
            let half = (raw as u16).to_le_bytes();
            engine.memory_write(memory, u64::from(offset), &half)?;
        }
        _ => {
            let word = raw.to_le_bytes();
            engine.memory_write(memory, u64::from(offset), &word)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn store_prim_at(
    _component: &Component,
    p: PrimValType,
    value: &ComponentValue,
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
) -> Result<(), RuntimeError> {
    match p {
        PrimValType::String => {
            let ComponentValue::Str(s) = value else {
                return Err(type_mismatch("string", value));
            };
            let (payload, tagged, align) = encode_string(s, encoding)?;
            #[allow(clippy::cast_possible_truncation)]
            let payload_len = payload.len() as u32;
            let ptr = if payload_len == 0 {
                0
            } else {
                let p = call_realloc(engine, realloc, align, payload_len)?;
                engine.memory_write(memory, u64::from(p), &payload)?;
                p
            };
            let mut header = [0u8; 8];
            header[..4].copy_from_slice(&ptr.to_le_bytes());
            header[4..].copy_from_slice(&tagged.to_le_bytes());
            engine.memory_write(memory, u64::from(offset), &header)?;
            Ok(())
        }
        PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
            "error-context is deferred (M4)".into(),
        )),
        _ => {
            let size = size_of(&p);
            let mut scratch = vec![0u8; size as usize];
            wasmcm_canonical::store_scalar(value, &mut scratch, 0)?;
            engine.memory_write(memory, u64::from(offset), &scratch)?;
            Ok(())
        }
    }
}

/// Load a value at `offset` in guest linear memory. Symmetric to
/// [`store_value_at`]; strings and lists dereference their embedded
/// header pointers and read the payload out of the same memory handle.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn load_value_at(
    component: &Component,
    vt: &ValType,
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    if let ValType::Prim(p) = vt {
        return load_prim_at(component, *p, engine, memory, offset, encoding);
    }
    let dvt = resolve_def(component, vt)?;
    match dvt {
        DefValType::Prim(p) => load_prim_at(component, *p, engine, memory, offset, encoding),
        DefValType::Record(fields) => {
            let mut cursor = offset;
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                let name = label_of(component, f.name)?.to_string();
                let field_align = align_of_vt(component, &f.ty)?;
                let field_size = size_of_vt(component, &f.ty)?;
                cursor = align_up(cursor, field_align);
                let val = load_value_at(
                    component, &f.ty, engine, memory, cursor, encoding, resources,
                )?;
                cursor = cursor.saturating_add(field_size);
                out.push((name, val));
            }
            Ok(ComponentValue::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut cursor = offset;
            let mut out = Vec::with_capacity(elements.len());
            for elem in elements {
                let elem_align = align_of_vt(component, elem)?;
                let elem_size = size_of_vt(component, elem)?;
                cursor = align_up(cursor, elem_align);
                let val = load_value_at(
                    component, elem, engine, memory, cursor, encoding, resources,
                )?;
                cursor = cursor.saturating_add(elem_size);
                out.push(val);
            }
            Ok(ComponentValue::Tuple(out))
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            #[allow(clippy::cast_possible_truncation)]
            let n = labels.len() as u32;
            let need = size_of_flags(n);
            if need == 0 {
                return Ok(ComponentValue::Flags(Vec::new()));
            }
            let bytes = engine.memory_read(memory, u64::from(offset), u64::from(need))?;
            Ok(wasmcm_canonical::load_flags(&borrowed, &bytes, 0)?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            #[allow(clippy::cast_possible_truncation)]
            let n = cases.len() as u32;
            let width = discriminant_size(n);
            let bytes = engine.memory_read(memory, u64::from(offset), u64::from(width))?;
            Ok(wasmcm_canonical::load_enum(&borrowed, &bytes, 0)?)
        }
        DefValType::List(elem_ty) => {
            let header = engine.memory_read(memory, u64::from(offset), 8)?;
            let mut ptr_b = [0u8; 4];
            let mut cnt_b = [0u8; 4];
            ptr_b.copy_from_slice(&header[0..4]);
            cnt_b.copy_from_slice(&header[4..8]);
            let ptr = u32::from_le_bytes(ptr_b);
            let count = u32::from_le_bytes(cnt_b);
            load_list(
                component, elem_ty, engine, memory, ptr, count, encoding, resources,
            )
        }
        DefValType::Variant(cases) => {
            load_variant_at(component, cases, engine, memory, offset, encoding, resources)
        }
        DefValType::Option(inner) => {
            // Despecialize option<T> to variant { none, some(T) }, load
            // as a variant, then reshape the resulting
            // `ComponentValue::Variant` back into a
            // `ComponentValue::Option` for ergonomic parity with the
            // oracle.
            let v = load_option_or_result_variant_at(
                component,
                &[("none", None), ("some", Some(inner))],
                engine,
                memory,
                offset,
                encoding,
                resources,
            )?;
            Ok(wasmcm_canonical::variant_to_option(v)?)
        }
        DefValType::Result { ok, err } => {
            let v = load_option_or_result_variant_at(
                component,
                &[("ok", ok.as_deref()), ("err", err.as_deref())],
                engine,
                memory,
                offset,
                encoding,
                resources,
            )?;
            Ok(wasmcm_canonical::variant_to_result(v)?)
        }
        // Wall 15: read 4 bytes at `offset` and adopt them as either
        // an existing STD-canon-ABI handle-index (the wit-bindgen-
        // compiled counterpart's `canon.resource.new` already minted
        // the entry) or a fresh M6-mode rep (the hand-authored
        // counter fixture treats the wire directly as the rep). See
        // [`ResourceCtx::adopt_wire_handle`] for the disambiguation
        // rule.
        DefValType::Own(target) => {
            let bytes = engine.memory_read(memory, u64::from(offset), 4)?;
            let raw =
                u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let handle = resources.adopt_wire_handle_by_ty(*target, raw)?;
            Ok(ComponentValue::Own(handle))
        }
        DefValType::Borrow(target) => {
            let bytes = engine.memory_read(memory, u64::from(offset), 4)?;
            let raw =
                u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let handle = resources.adopt_wire_handle_by_ty(*target, raw)?;
            Ok(ComponentValue::Borrow(handle))
        }
        other => Err(RuntimeError::Unsupported(format!(
            "memory-load not implemented at M4 for {}",
            def_kind_str(other)
        ))),
    }
}

/// Memory-mode load for a `variant`. Symmetric to [`store_variant_at`]:
/// reads the discriminant, validates it against `cases.len()`, then
/// dispatches to `load_value_at` for the selected case's payload at
/// `offset + variant_payload_offset(payload_layouts)`.
#[allow(clippy::too_many_arguments)]
fn load_variant_at(
    component: &Component,
    cases: &[VariantCase],
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    let width = discriminant_size(n_cases);
    let raw = read_discriminant(engine, memory, offset, width)?;
    if raw >= n_cases {
        return Err(RuntimeError::Canonical(CanonError::InvalidVariantCase {
            discriminant: raw,
            cases: n_cases,
        }));
    }
    let case = &cases[raw as usize];
    let case_label = label_of(component, case.name)?.to_string();
    let payloads = variant_payload_layouts(component, cases)?;
    let payload_off = offset.saturating_add(variant_payload_offset(&payloads));
    let payload_val = match &case.ty {
        None => None,
        Some(payload_ty) => Some(alloc::boxed::Box::new(load_value_at(
            component,
            payload_ty,
            engine,
            memory,
            payload_off,
            encoding,
            resources,
        )?)),
    };
    Ok(ComponentValue::Variant {
        case: case_label,
        case_index: raw,
        payload: payload_val,
    })
}

/// Memory-mode load for the option / result despecialization —
/// synthesises a variant from a `[(label, Option<&ValType>)]` slice and
/// returns the corresponding [`ComponentValue::Variant`]. Callers wrap
/// with [`wasmcm_canonical::variant_to_option`] or
/// [`wasmcm_canonical::variant_to_result`] as needed.
#[allow(clippy::too_many_arguments)]
fn load_option_or_result_variant_at(
    component: &Component,
    cases: &[(&str, Option<&ValType>)],
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    let width = discriminant_size(n_cases);
    let raw = read_discriminant(engine, memory, offset, width)?;
    if raw >= n_cases {
        return Err(RuntimeError::Canonical(CanonError::InvalidVariantCase {
            discriminant: raw,
            cases: n_cases,
        }));
    }
    let (case_label, case_ty) = cases[raw as usize];
    let mut payloads: Vec<Option<FieldLayout>> = Vec::with_capacity(cases.len());
    for (_, ty) in cases {
        payloads.push(match ty {
            None => None,
            Some(v) => Some(field_layout_vt(component, v)?),
        });
    }
    let payload_off = offset.saturating_add(variant_payload_offset(&payloads));
    let payload_val = match case_ty {
        None => None,
        Some(payload_ty) => Some(alloc::boxed::Box::new(load_value_at(
            component,
            payload_ty,
            engine,
            memory,
            payload_off,
            encoding,
            resources,
        )?)),
    };
    Ok(ComponentValue::Variant {
        case: case_label.into(),
        case_index: raw,
        payload: payload_val,
    })
}

/// Read a variant's / enum's discriminant from guest memory at `offset`
/// using the width dictated by [`discriminant_size`], and zero-extend
/// to `u32`.
fn read_discriminant(
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    width: u32,
) -> Result<u32, RuntimeError> {
    let bytes = engine.memory_read(memory, u64::from(offset), u64::from(width))?;
    let raw = match width {
        1 => u32::from(bytes[0]),
        2 => u32::from(u16::from_le_bytes([bytes[0], bytes[1]])),
        _ => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    };
    Ok(raw)
}

fn load_prim_at(
    _component: &Component,
    p: PrimValType,
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
) -> Result<ComponentValue, RuntimeError> {
    match p {
        PrimValType::String => {
            let header = engine.memory_read(memory, u64::from(offset), 8)?;
            let mut ptr_b = [0u8; 4];
            let mut tag_b = [0u8; 4];
            ptr_b.copy_from_slice(&header[0..4]);
            tag_b.copy_from_slice(&header[4..8]);
            let ptr = u32::from_le_bytes(ptr_b);
            let tagged = u32::from_le_bytes(tag_b);
            let s = load_string(engine, memory, ptr, tagged, encoding)?;
            Ok(ComponentValue::Str(s))
        }
        PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
            "error-context is deferred (M4)".into(),
        )),
        _ => {
            let size = size_of(&p);
            let bytes = engine.memory_read(memory, u64::from(offset), u64::from(size))?;
            Ok(wasmcm_canonical::load_scalar(&p, &bytes, 0)?)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn load_list(
    component: &Component,
    elem_ty: &ValType,
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    ptr: u32,
    count: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    if count == 0 {
        return Ok(ComponentValue::List(Vec::new()));
    }
    // ADR-018 MARSHAL-LIST-U8-BULK: `list<u8>` fast path. One bulk
    // `memory_read` collapses N single-byte `memory_read_u8` crossings
    // to a single dyn-dispatched call. Wire-transparent — still
    // returns `ComponentValue::List(Vec<U8>)`. Small-list cost is a
    // wash vs the loop (one bulk read vs `count` single-byte reads).
    // Applies to guest→guest crossings carrying large `list<u8>`
    // payloads (e.g. 14 MB `wasi:nn/graph.load` model bytes measured
    // at 6836 ms in `cognition/docs/ort-104s-bench-investigation.md`).
    if matches!(elem_ty, ValType::Prim(PrimValType::U8)) {
        // ADR-018 Option B: emit `Bytes` instead of wrapping every
        // byte in `ComponentValue::U8`. Skips ~14M enum-tagged heap
        // allocations for a 14 MB payload and lets downstream fast
        // paths (store_value_at, encode_value) memcpy directly.
        let bytes = engine.memory_read(memory, u64::from(ptr), u64::from(count))?;
        return Ok(ComponentValue::Bytes(bytes));
    }
    let elem_size = size_of_vt(component, elem_ty)?;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let step = i
            .checked_mul(elem_size)
            .ok_or_else(|| unsupported_overflow("list element step"))?;
        let addr = ptr
            .checked_add(step)
            .ok_or_else(|| unsupported_overflow("list element address"))?;
        out.push(load_value_at(
            component, elem_ty, engine, memory, addr, encoding, resources,
        )?);
    }
    Ok(ComponentValue::List(out))
}

fn load_string(
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    ptr: u32,
    tagged: u32,
    encoding: StringEncoding,
) -> Result<String, RuntimeError> {
    let byte_len = match encoding {
        StringEncoding::Utf8 => tagged,
        StringEncoding::Utf16 => tagged
            .checked_mul(2)
            .ok_or_else(|| unsupported_overflow("utf-16 byte length"))?,
        StringEncoding::Latin1Utf16 => {
            if tagged & UTF16_TAG == 0 {
                tagged
            } else {
                (tagged ^ UTF16_TAG)
                    .checked_mul(2)
                    .ok_or_else(|| unsupported_overflow("latin1+utf16 byte length"))?
            }
        }
    };
    if byte_len == 0 {
        return Ok(String::new());
    }
    let bytes = engine.memory_read(memory, u64::from(ptr), u64::from(byte_len))?;
    decode_string(&bytes, encoding, tagged)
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

// -----------------------------------------------------------------------------
// Memory-free flat lift / lower for the canon-lower trampoline.
//
// Holdout 3: the canon-lower `HostFuncCallback` synthesized in
// `synthesize_canon_lower_func` runs inside the guest's core call and
// has no engine handle.  `string` / `list` and any aggregate whose
// flat form leaks memory pointers require engine access to read guest
// memory or drive realloc, which the callback surface cannot provide
// today (see the trampoline notes in `mint_host_callback_handle`).
//
// These walkers cover the remaining shape space: prims + own / borrow
// + aggregates whose entire transitive flat form uses only i32 / i64
// / f32 / f64 slots.  That widens canon-lower's scalar-only ceiling
// to admit interface funcs whose signatures use enums, flags,
// records, tuples, options, results, and variants over flat leaves —
// without touching the engine-access architecture.
// -----------------------------------------------------------------------------

/// Whether a value type's transitive flat form is memory-free — i.e.
/// no `string` / `list` / `error-context` leaves and no aggregate
/// arm whose canonical flattening would inject a memory pointer.
///
/// Used at synthesis time to gate the canon-lower trampoline path:
/// `true` means the memory-free walkers below can round-trip the
/// value; `false` means the trampoline must refuse with a diagnostic
/// naming the offending leaf.
///
/// `local_types` (optional) provides an override map that resolves
/// interface-local Refs against the interface's own type space rather
/// than the outer component's.  Populated by
/// [`crate::resolve_interface_func_slot`] when the canon-lower target
/// projects out of an instance-typed import; empty (`None` / `&[]`)
/// for bare func-typed imports whose Refs live in the outer space.
pub(crate) fn is_flat_only_type(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<bool, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    is_flat_only_type_guarded(component, local_types, vt, &mut visited)
}

fn is_flat_only_type_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<bool, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(is_flat_only_prim(*p)),
        ValType::Ref(idx) => {
            let local_hit = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref);
            let scope = if local_hit.is_some() {
                RefScope::Local
            } else {
                RefScope::Outer
            };
            if !visited.insert((scope, idx.0)) {
                return Err(recursion_error(*idx));
            }
            let td = resolve_local_or_outer(component, local_types, *idx)?;
            let out = match td.as_ref() {
                TypeDef::Defined(dvt) => {
                    is_flat_only_def_guarded(component, local_types, dvt, visited)
                }
                _ => Ok(false),
            };
            visited.remove(&(scope, idx.0));
            out
        }
    }
}

/// Crate-visible re-export of [`resolve_local_or_outer`] so
/// `lib.rs`'s memory-mode shape walker can chase Refs against the
/// same interface-local override the memfree lift / lower use.
pub(crate) fn resolve_local_or_outer_public<'a>(
    component: &'a Component,
    local_types: Option<&'a [Option<TypeDef>]>,
    idx: TypeIdx,
) -> Result<Cow<'a, TypeDef>, RuntimeError> {
    resolve_local_or_outer(component, local_types, idx)
}

/// Two-tier ref resolver: check `local_types` first when present
/// (holdout-3 interface-local space), fall back to the outer
/// component's `types_by_idx`.
///
/// **Cow return.** Almost every resolution path is a borrow into
/// `component.types` / the caller's `local_types`. The exception is
/// [`crate::project_instance_body_type_export_inlined`], invoked when
/// the requested slot's origin is
/// `Alias::InstanceExport { sort: Type, .. }` — that helper
/// materialises a fresh, self-contained `TypeDef` where every inner
/// source-instance-local `Ref` has been rewritten to an outer TypeIdx
/// (or inlined to a Prim leaf). We return that as `Cow::Owned` so
/// callers can consume `&TypeDef` uniformly regardless of provenance.
/// See the design note on
/// [`crate::project_instance_body_type_export_inlined`] for why the
/// projection cannot hand back a borrow.
fn resolve_local_or_outer<'a>(
    component: &'a Component,
    local_types: Option<&'a [Option<TypeDef>]>,
    idx: TypeIdx,
) -> Result<Cow<'a, TypeDef>, RuntimeError> {
    // wasmos ADR-0026 F.6 (2026-08-10): synthetic-marker check comes
    // FIRST, before the local_types lookup — synthetic TypeIdx values
    // never overlap the wire-parsed idx space (their high bit is set,
    // real wire idx values are well under 2^31), so they can't
    // legitimately match a local_types slot either. Dispatch to the
    // Component's synthetic sidecar; return the cloned entry as
    // `Cow::Owned`.
    if idx.is_synthetic() {
        if let Some(td) = component.resolve_synthetic(idx) {
            return Ok(Cow::Owned(td));
        }
        return Err(RuntimeError::Unsupported(alloc::format!(
            "synthetic TypeIdx({:#x}) has no matching entry in the \
             Component's synthetic_type_store — a projection produced \
             a synthetic idx that the store has since forgotten (or a \
             stale idx crossed Component boundaries)",
            idx.0
        )));
    }
    if let Some(lts) = local_types {
        if let Some(slot) = lts.get(idx.0 as usize) {
            if let Some(td) = slot.as_ref() {
                return Ok(Cow::Borrowed(td));
            }
        }
    }
    // Wall 10c: the outer-fallback path used to route only through
    // [`crate::resolve_type_def`], which returns `Some` only for
    // `Origin::Definition` slots. Any `Ref(TypeIdx(k))` whose outer
    // `types_by_idx[k]` origin is `Origin::Alias(_)` — introduced by
    // wit-bindgen when the enclosing func's params or results
    // transitively `use pkg:iface.{some-type}` (or its `type X = Y`
    // sugar) at component-level — landed on that None arm and
    // surfaced as "value type references type index N which is
    // outside the outer component's type space" even when the alias
    // chain resolves cleanly through
    // [`crate::resolve_type_def_alias_ref`] to a `Definition(k)`
    // slot in the same outer type space.
    //
    // The M12c task.return trampoline synthesis (Endive smoke-ladder
    // rung, 2026-07-27) is the concrete surface: its `result: Some(
    // Ref(TypeIdx(42)))` chases into a body containing
    // `Ref(TypeIdx(20))`, and `types_by_idx[20].origin = Alias(_)`
    // pointing at another Definition slot one hop away. Fall back
    // to the alias-chasing borrow variant before erroring out.
    if let Some(td) = crate::resolve_type_def(component, idx) {
        return Ok(Cow::Borrowed(td));
    }
    if let Some(td) = crate::resolve_type_def_alias_ref(component, idx) {
        return Ok(Cow::Borrowed(td));
    }
    // Cross-scope InstanceExport projection (2026-07-27, Endive rung
    // after Alias(InstanceExport{sort:Type}) fell out of the earlier
    // borrow-returning walkers). Approach (A) from the design note on
    // `resolve_type_def_alias_ref` — recursive Ref inliner returning
    // an owned `TypeDef` whose inner refs are rewritten to outer-scope
    // TypeIdx / Prim leaves. Cycle-guarded via a fresh `visited`
    // BTreeSet — the previous attempt's stack blow-out was caused by
    // an inner Ref numerically colliding with an unrelated outer slot;
    // the projection helper rewrites Refs BEFORE they can be handed
    // back to the outer walker so that pathological chain is impossible
    // by construction, and the BTreeSet is a belt-and-braces guard
    // against a component whose type export body cycles back through
    // the same (instance, name) pair.
    if let Some(resolved) = component.types_by_idx.get(idx.0 as usize) {
        if let wasmcm_ir::Origin::Alias(k) = resolved.origin {
            if let Some(wasmcm_ir::Alias::InstanceExport {
                sort: wasmcm_ir::SortTag::Type,
                instance,
                name,
            }) = component.aliases.get(k as usize)
            {
                let mut visited: BTreeSet<(u32, wasmcm_ir::StringId)> = BTreeSet::new();
                if let Some(td) = crate::project_instance_body_type_export_inlined(
                    component,
                    *instance,
                    *name,
                    &mut visited,
                ) {
                    return Ok(Cow::Owned(td));
                }
            }
        }
    }
    // Distinguish the two remaining failure modes so downstream
    // agents get a next-rung diagnostic they can act on rather than
    // a generic "type-idx out of range":
    //   1. slot is genuinely OOB (mis-decoded / wire-format gap).
    //   2. slot's origin is `Alias::InstanceExport { sort: Type }`
    //      pointing at an imported instance's type-export whose
    //      body reference-arms could NOT be rewritten by the
    //      cross-scope inliner — either an aggregate inner Ref had
    //      no matching outer projection (and was not a Prim leaf),
    //      or the projection walked into a cycle. The diagnostic
    //      below names the alias flavour + the failed-projection
    //      hint so the next rung agent has actionable telemetry.
    let hint = component
        .types_by_idx
        .get(idx.0 as usize)
        .map(|r| match r.origin {
            wasmcm_ir::Origin::Alias(k) => match component.aliases.get(k as usize) {
                Some(wasmcm_ir::Alias::InstanceExport {
                    sort: wasmcm_ir::SortTag::Type,
                    ..
                }) => "origin=Alias(InstanceExport{sort:Type}) — cross-scope \
                       projection produced no self-contained body (inner Ref \
                       without an outer projection, non-Prim source-local leaf, \
                       or projection cycle)",
                Some(wasmcm_ir::Alias::Outer {
                    sort: wasmcm_ir::OuterSortTag::Type,
                    count,
                    ..
                }) if *count >= 1 => {
                    "origin=Alias(Outer{count>=1}) — nested-component type-\
                     scope walk not wired"
                }
                _ => "origin=Alias(_) — alias flavour not handled by the \
                      borrow-returning outer resolver",
            },
            wasmcm_ir::Origin::Definition(_) => {
                "origin=Definition — should not fail here; investigate \
                 resolve_type_def"
            }
            wasmcm_ir::Origin::Import(k) => {
                match component.imports.get(k as usize).map(|i| &i.ty) {
                    Some(wasmcm_ir::ExternType::Type(wasmcm_ir::TypeBound::SubResource)) => {
                        "origin=Import(Type(SubResource)) — abstract \
                         resource-type import; route through \
                         resolve_resource_slot rather than the value-\
                         position walker"
                    }
                    Some(wasmcm_ir::ExternType::Type(wasmcm_ir::TypeBound::Eq(_))) => {
                        "origin=Import(Type(Eq(_))) — should not fail \
                         here; investigate resolve_type_def_alias_ref \
                         Import arm"
                    }
                    _ => "origin=Import(non-Type) — not a value-position type",
                }
            }
            _ => "origin=other (Canon / Instance / CoreInstance) not a value-position type",
        })
        .unwrap_or("slot out-of-range");
    Err(RuntimeError::Unsupported(format!(
        "value type references type index {} which is outside the outer \
         component's type space (and not present in the interface-local \
         override, if any) [{}]",
        idx.0, hint
    )))
}

const fn is_flat_only_prim(p: PrimValType) -> bool {
    matches!(
        p,
        PrimValType::Bool
            | PrimValType::S8
            | PrimValType::U8
            | PrimValType::S16
            | PrimValType::U16
            | PrimValType::S32
            | PrimValType::U32
            | PrimValType::S64
            | PrimValType::U64
            | PrimValType::F32
            | PrimValType::F64
            | PrimValType::Char
    )
}

fn is_flat_only_def_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<bool, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match dvt {
        DefValType::Prim(p) => Ok(is_flat_only_prim(*p)),
        DefValType::Record(fields) => {
            for f in fields {
                if !is_flat_only_type_guarded(component, local_types, &f.ty, visited)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        DefValType::Tuple(elements) => {
            for e in elements {
                if !is_flat_only_type_guarded(component, local_types, e, visited)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        DefValType::Variant(cases) => {
            for c in cases {
                if let Some(payload) = &c.ty {
                    if !is_flat_only_type_guarded(component, local_types, payload, visited)? {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        }
        DefValType::Option(inner) => {
            is_flat_only_type_guarded(component, local_types, inner, visited)
        }
        DefValType::Result { ok, err } => {
            if let Some(v) = ok {
                if !is_flat_only_type_guarded(component, local_types, v, visited)? {
                    return Ok(false);
                }
            }
            if let Some(v) = err {
                if !is_flat_only_type_guarded(component, local_types, v, visited)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        DefValType::Enum(_) | DefValType::Flags(_) => Ok(true),
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(true),
        // `list` and `string` inject a `(ptr, len)` pair that the
        // trampoline would have to dereference against guest memory.
        DefValType::List(_) => Ok(false),
        _ => Ok(false),
    }
}

/// Hard cap on cross-scope Ref-resolution depth. Real corpora don't
/// stack more than a handful of aggregate levels; hitting this cap is
/// a proxy for "the type graph looped around in a way the visited-set
/// couldn't catch" (e.g. the projection substituted an outer TypeIdx
/// that landed on a different-but-structurally-identical slot).
/// Surfaces as `RuntimeError::Unsupported` so callers get an
/// actionable diagnostic rather than a wasm stack-overflow trap
/// (`RangeError` on the JS side / SIGSEGV via wasmtime).
const FLATTEN_RECURSION_DEPTH_CAP: usize = 512;
/// Scope discriminator paired with a `TypeIdx` value inside the
/// [`RefVisited`] set. Interface-local Refs live in a different index
/// space from the outer component's `types_by_idx`, so a naïve
/// `BTreeSet<u32>` would false-positive when an interface's local
/// slot 3 and the outer's slot 3 both appear on the walk stack — a
/// completely legal shape. Threading a scope tag alongside the index
/// keeps the guard precise while still catching every real cycle.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum RefScope {
    /// Resolved via the outer component's `types_by_idx`.
    Outer,
    /// Resolved via the caller's `local_types` interface-local override.
    Local,
}

/// Cycle-guarded visited-set threaded through the flatten walker.
///
/// Populated at each `ValType::Ref` descent with the `(scope, idx.0)`
/// pair that resolved. A duplicate insertion surfaces
/// `RuntimeError::Unsupported("recursive value type at TypeIdx N")`
/// which is finite and diagnosable, unlike the `RangeError` /
/// `wasm-function[…] stack overflow` the un-guarded walker used to
/// produce when a cross-scope InstanceExport projection re-entered
/// itself across a fresh `resolve_local_or_outer` call boundary.
type RefVisited = BTreeSet<(RefScope, u32)>;

fn recursion_error(idx: TypeIdx) -> RuntimeError {
    RuntimeError::Unsupported(format!(
        "recursive value type at TypeIdx({}) — the marshal walker \
         re-entered the same type on a single resolution chain; \
         cross-scope projection may have substituted an outer Ref \
         that loops back to itself",
        idx.0
    ))
}

/// Diagnostic variant — includes the full visited-set path, the resolved
/// TypeDef shape summary, and the (scope, idx) that collided. Used only
/// on the second-invocation cycle detection so we can distinguish a
/// genuine self-referential type from a cross-scope false-positive.
///
/// Enabled by the `runtime-guest-diag-recursion` crate feature so the
/// hot path stays clean on the release runtime-guest ship.
#[cfg(feature = "runtime-guest-diag-recursion")]
fn recursion_error_diag(
    idx: TypeIdx,
    scope: RefScope,
    visited: &RefVisited,
    resolved_kind: &'static str,
) -> RuntimeError {
    let mut path: alloc::vec::Vec<alloc::string::String> = visited
        .iter()
        .map(|(s, n)| alloc::format!("({:?},{})", s, n))
        .collect();
    path.sort();
    RuntimeError::Unsupported(alloc::format!(
        "recursive value type at TypeIdx({}) scope={:?} kind={} \
         visited=[{}] — the walker re-entered the same (scope, idx). If \
         `kind` is `Defined` and the source WIT has no self-reference, \
         this is the cross-scope InstanceExport false-positive documented \
         at marshal.rs RefVisited (2026-08-08 DuckLink); the projection \
         helper substituted an outer Ref that numerically collides with a \
         Ref already on the walker's path.",
        idx.0,
        scope,
        resolved_kind,
        path.join(",")
    ))
}

fn depth_error() -> RuntimeError {
    RuntimeError::Unsupported(format!(
        "value type recursion depth exceeded {} — refusing to blow \
         the wasm stack; the type graph is too deep or the scope \
         threading missed a projection cycle",
        FLATTEN_RECURSION_DEPTH_CAP
    ))
}

/// Local-space-aware [`flatten_vt`] used by the memory-free walkers.
///
/// `local_types` (optional) is consulted before falling back to the
/// outer component's `types_by_idx` for `ValType::Ref` resolution.
///
/// **Cycle-guarded.** The public entry point mints an empty
/// [`RefVisited`] set and delegates to
/// [`flatten_vt_local_guarded`]. Every `ValType::Ref` descent inserts
/// `(scope, idx.0)` before recursing and removes it after; a duplicate
/// hit surfaces [`recursion_error`] rather than blowing the guest
/// wasm stack. This is the safety-net the pre-fix walker lacked when
/// cross-scope `Alias::InstanceExport` projection substituted an
/// outer TypeIdx that landed on a slot whose body re-projected back
/// through the same alias — each projection call had its own visited
/// set, so the loop only surfaced as
/// `RangeError: Maximum call stack size exceeded` on V8 (DuckLink
/// smoke-boot, 2026-08-08).
pub(crate) fn flatten_vt_local(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    let mut visited: RefVisited = BTreeSet::new();
    flatten_vt_local_guarded(component, local_types, vt, &mut visited)
}

fn flatten_vt_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut RefVisited,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match vt {
        ValType::Prim(p) => Ok(wasmcm_canonical::flatten(p)),
        ValType::Ref(idx) => {
            // Resource-typed refs in value position flatten to a single
            // i32 handle, same as own/borrow. Route through
            // `resolve_resource_slot` first so aliased/imported
            // projections resolve too (see flatten_vt for the analog).
            //
            // Interface-local override wins over the outer resource
            // check. Instance-type-body Refs point at the interface's
            // *local* type space; the outer's `types_by_idx` at the
            // same numeric index is an unrelated slot, and a multi-
            // shim WAC composition routinely mints outer resources at
            // low indices that overlap the shim interface's inline
            // list / result / func-type slots. When `local_types[idx]`
            // has a materialised body we treat that as authoritative
            // and defer the resource-slot fallback to the resolver
            // branch below; the `TypeDef::Resource` arm still catches
            // a genuinely resource-typed local override with the same
            // `[i32]` handle flat.
            let local_hit = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref);
            if local_hit.is_none()
                && crate::resolve_resource_slot(component, *idx).is_some()
            {
                return Ok(vec![CoreFlatType::I32]);
            }
            let scope = if local_hit.is_some() {
                RefScope::Local
            } else {
                RefScope::Outer
            };
            if !visited.insert((scope, idx.0)) {
                #[cfg(feature = "runtime-guest-diag-recursion")]
                {
                    let resolved_kind = match resolve_local_or_outer(component, local_types, *idx) {
                        Ok(cow) => match cow.as_ref() {
                            TypeDef::Defined(_) => "Defined",
                            TypeDef::Resource(_) => "Resource",
                            TypeDef::Func(_) => "Func",
                            TypeDef::Component(_) => "Component",
                            TypeDef::Instance(_) => "Instance",
                        },
                        Err(_) => "resolve-failed",
                    };
                    return Err(recursion_error_diag(*idx, scope, visited, resolved_kind));
                }
                #[cfg(not(feature = "runtime-guest-diag-recursion"))]
                return Err(recursion_error(*idx));
            }
            let resolved = resolve_local_or_outer(component, local_types, *idx)?;
            let flat = match resolved.as_ref() {
                TypeDef::Defined(dvt) => {
                    flatten_def_local_guarded(component, local_types, dvt, visited)
                }
                TypeDef::Resource(_) => Ok(vec![CoreFlatType::I32]),
                TypeDef::Func(_) => Err(RuntimeError::Unsupported(format!(
                    "type index {} resolves to a functype in value position (local)",
                    idx.0
                ))),
                TypeDef::Component(_) => Err(RuntimeError::Unsupported(format!(
                    "type index {} resolves to a componenttype in value position (local)",
                    idx.0
                ))),
                TypeDef::Instance(_) => Err(RuntimeError::Unsupported(format!(
                    "type index {} resolves to an instancetype in value position (local)",
                    idx.0
                ))),
            };
            visited.remove(&(scope, idx.0));
            flat
        }
    }
}

fn flatten_def_local_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut RefVisited,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    use wasmcm_canonical::{
        flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple,
        flatten_variant,
    };
    if visited.len() > FLATTEN_RECURSION_DEPTH_CAP {
        return Err(depth_error());
    }
    match dvt {
        DefValType::Prim(p) => Ok(wasmcm_canonical::flatten(p)),
        DefValType::Record(fields) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(fields.len());
            for f in fields {
                flats.push(flatten_vt_local_guarded(component, local_types, &f.ty, visited)?);
            }
            Ok(flatten_record(flats.iter().map(Vec::as_slice)))
        }
        DefValType::Tuple(elements) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(elements.len());
            for e in elements {
                flats.push(flatten_vt_local_guarded(component, local_types, e, visited)?);
            }
            Ok(flatten_tuple(flats.iter().map(Vec::as_slice)))
        }
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Flags(labels) => Ok(flatten_flags(labels.len() as u32)),
        #[allow(clippy::cast_possible_truncation)]
        DefValType::Enum(cases) => Ok(flatten_enum(cases.len() as u32)),
        DefValType::List(_) => Ok(flatten_list()),
        DefValType::Variant(cases) => {
            let mut case_flats: Vec<Option<Vec<CoreFlatType>>> =
                Vec::with_capacity(cases.len());
            for c in cases {
                match &c.ty {
                    None => case_flats.push(None),
                    Some(vt) => {
                        case_flats.push(Some(flatten_vt_local_guarded(
                            component,
                            local_types,
                            vt,
                            visited,
                        )?));
                    }
                }
            }
            let borrowed: Vec<Option<&[CoreFlatType]>> =
                case_flats.iter().map(|o| o.as_deref()).collect();
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local_guarded(component, local_types, inner, visited)?;
            let borrowed: [Option<&[CoreFlatType]>; 2] = [None, Some(&some_flat)];
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local_guarded(component, local_types, v, visited)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local_guarded(component, local_types, v, visited)?),
            };
            let borrowed: [Option<&[CoreFlatType]>; 2] =
                [ok_flat.as_deref(), err_flat.as_deref()];
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(vec![CoreFlatType::I32]),
        // See flatten_def's Stream/Future/ErrorContext arm — same wire
        // shape (i32 handle).
        DefValType::Stream(_) | DefValType::Future(_) | DefValType::ErrorContext => {
            Ok(vec![CoreFlatType::I32])
        }
        other => Err(RuntimeError::Unsupported(format!(
            "flatten not implemented for {}",
            def_kind_str(other)
        ))),
    }
}

/// Lift a `ComponentValue` out of a flat core-value slice without
/// consulting guest memory. Refuses on `string` / `list` and on any
/// aggregate arm the trampoline's memory-free ceiling excludes.
///
/// Advances `cursor` by the number of flat slots consumed.
///
/// `local_types` overrides `ValType::Ref` resolution against the
/// interface's own type space (holdout-3).  Pass `None` (or `&[]`)
/// when Refs live in the outer component.
#[allow(clippy::too_many_lines)]
pub(crate) fn lift_flat_component_value_memfree(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    core_vals: &[CoreValue],
    cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let flat = flatten_vt_local(component, local_types, vt)?;
    let start = *cursor;
    let end = start
        .checked_add(flat.len())
        .ok_or_else(|| unsupported_overflow("flat cursor"))?;
    if end > core_vals.len() {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: flat.len(),
            found: core_vals.len().saturating_sub(start),
        }));
    }
    let slice = &core_vals[start..end];
    *cursor = end;

    if let ValType::Prim(p) = vt {
        return match p {
            PrimValType::String => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lift: `string` needs guest memory access".into(),
            )),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lift: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        };
    }
    let ValType::Ref(idx) = vt else {
        unreachable!("ValType::Prim handled above");
    };
    let td = resolve_local_or_outer(component, local_types, *idx)?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "canon-lower memory-free lift: type index {} does not resolve to a \
                 defined value type (chased to {:?})",
                idx.0, other
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lift: `string` needs guest memory access".into(),
            )),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lift: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        },
        DefValType::Record(fields) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                let name = label_of(component, f.name)?.to_string();
                let v = lift_flat_component_value_memfree(
                    component,
                    local_types,
                    &f.ty,
                    slice,
                    &mut sub_cursor,
                    resources,
                )?;
                out.push((name, v));
            }
            Ok(ComponentValue::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(elements.len());
            for elem in elements {
                let v = lift_flat_component_value_memfree(
                    component,
                    local_types,
                    elem,
                    slice,
                    &mut sub_cursor,
                    resources,
                )?;
                out.push(v);
            }
            Ok(ComponentValue::Tuple(out))
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            let mut sub_cursor = 0usize;
            Ok(wasmcm_canonical::flat_lift_flags(
                &borrowed,
                slice,
                &mut sub_cursor,
            )?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            let mut sub_cursor = 0usize;
            Ok(wasmcm_canonical::flat_lift_enum(
                &borrowed,
                slice,
                &mut sub_cursor,
            )?)
        }
        DefValType::List(_) => Err(RuntimeError::Unsupported(
            "canon-lower memory-free lift: `list<T>` needs guest memory access".into(),
        )),
        DefValType::Variant(cases) => {
            lift_flat_variant_memfree(component, local_types, cases, slice, resources)
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local(component, local_types, inner)?;
            let smuggled: core::cell::RefCell<Option<RuntimeError>> =
                core::cell::RefCell::new(None);
            let mut sub_cursor = 0usize;
            let out = wasmcm_canonical::flat_lift_option(
                &some_flat,
                slice,
                &mut sub_cursor,
                |coerced_slots| {
                    let mut c = 0usize;
                    match lift_flat_component_value_memfree(
                        component,
                        local_types,
                        inner,
                        coerced_slots,
                        &mut c,
                        resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            *smuggled.borrow_mut() = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(re) = smuggled.into_inner() {
                return Err(re);
            }
            Ok(out?)
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let cases_for_lift: [(&str, Option<&[CoreFlatType]>); 2] = [
                ("ok", ok_flat.as_deref()),
                ("err", err_flat.as_deref()),
            ];
            let smuggled: core::cell::RefCell<Option<RuntimeError>> =
                core::cell::RefCell::new(None);
            let mut sub_cursor = 0usize;
            let variant = wasmcm_canonical::flat_lift_variant(
                &cases_for_lift,
                slice,
                &mut sub_cursor,
                |case_idx, coerced_slots| {
                    let payload_ty = if case_idx == 0 {
                        ok.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result ok payload declared",
                            found: "no ok type but callback fired for ok",
                        })?
                    } else {
                        err.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result err payload declared",
                            found: "no err type but callback fired for err",
                        })?
                    };
                    let mut c = 0usize;
                    match lift_flat_component_value_memfree(
                        component,
                        local_types,
                        payload_ty,
                        coerced_slots,
                        &mut c,
                        resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            *smuggled.borrow_mut() = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(re) = smuggled.into_inner() {
                return Err(re);
            }
            Ok(wasmcm_canonical::variant_to_result(variant?)?)
        }
        // Wall 15: handle-typed leaves — read the single-slot i32 and
        // adopt it as either a STD-canon-ABI handle-index or a fresh
        // M6-mode rep. See [`ResourceCtx::adopt_wire_handle`].
        DefValType::Own(target) => {
            let raw = handle_slot_i32(slice)?;
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Own(handle))
        }
        DefValType::Borrow(target) => {
            let raw = handle_slot_i32(slice)?;
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Borrow(handle))
        }
        // Path B (M12d follow-up): a `stream<T?>`/`future<T?>` return
        // is a single-slot i32 handle into the runtime's Stream/Future
        // table. We lift it verbatim — the JS-side consumer drives
        // `canon stream.read` against the handle via a runtime-guest
        // export. Element-typed in-band lifting (Path A) is deferred.
        DefValType::Stream(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Stream(raw))
        }
        DefValType::Future(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Future(raw))
        }
        other => Err(RuntimeError::Unsupported(format!(
            "canon-lower memory-free lift: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

fn lift_flat_variant_memfree(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    slice: &[CoreValue],
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let case_flats = variant_case_flats_local(component, local_types, cases)?;
    let labels: Vec<String> = cases
        .iter()
        .map(|c| label_of(component, c.name).map(ToString::to_string))
        .collect::<Result<_, _>>()?;
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lift: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let smuggled: core::cell::RefCell<Option<RuntimeError>> =
        core::cell::RefCell::new(None);
    let mut sub_cursor = 0usize;
    let out = wasmcm_canonical::flat_lift_variant(
        &cases_for_lift,
        slice,
        &mut sub_cursor,
        |case_idx, coerced_slots| {
            let payload_ty = cases[case_idx]
                .ty
                .as_ref()
                .expect("callback only fires when case has payload");
            let mut c = 0usize;
            match lift_flat_component_value_memfree(
                component,
                local_types,
                payload_ty,
                coerced_slots,
                &mut c,
                resources,
            ) {
                Ok(v) => Ok(v),
                Err(e) => {
                    *smuggled.borrow_mut() = Some(e);
                    Err(CanonError::TypeMismatch {
                        expected: "runtime error smuggled",
                        found: "runtime error smuggled",
                    })
                }
            }
        },
    );
    if let Some(re) = smuggled.into_inner() {
        return Err(re);
    }
    Ok(out?)
}

/// Lower a `ComponentValue` into a flat core-value sequence without
/// touching guest memory.  Mirror of
/// [`lift_flat_component_value_memfree`].
#[allow(clippy::too_many_lines)]
pub(crate) fn lower_flat_component_value_memfree(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    value: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<CoreValue>, RuntimeError> {
    if let ValType::Prim(p) = vt {
        return match p {
            PrimValType::String => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lower: `string` needs guest memory access".into(),
            )),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lower: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(scalar_lower(vt, value)?),
        };
    }
    let ValType::Ref(idx) = vt else {
        unreachable!("ValType::Prim handled above");
    };
    let td = resolve_local_or_outer(component, local_types, *idx)?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "canon-lower memory-free lower: type index {} does not resolve to a \
                 defined value type (chased to {:?})",
                idx.0, other
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lower: `string` needs guest memory access".into(),
            )),
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "canon-lower memory-free lower: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(scalar_lower(&ValType::Prim(*p), value)?),
        },
        DefValType::Record(fields) => {
            let ComponentValue::Record(field_values) = value else {
                return Err(type_mismatch("record", value));
            };
            if field_values.len() != fields.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "record with declared field count",
                    found: "record with mismatched field count",
                }));
            }
            let mut out = Vec::new();
            for (declared, (val_name, val)) in fields.iter().zip(field_values.iter()) {
                let decl_name = label_of(component, declared.name)?;
                if decl_name != val_name.as_str() {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record field name matches type declaration",
                        found: "record field name mismatch",
                    }));
                }
                let mut sub = lower_flat_component_value_memfree(
                    component,
                    local_types,
                    &declared.ty,
                    val,
                    resources,
                )?;
                out.append(&mut sub);
            }
            Ok(out)
        }
        DefValType::Tuple(elements) => {
            let ComponentValue::Tuple(element_values) = value else {
                return Err(type_mismatch("tuple", value));
            };
            if element_values.len() != elements.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "tuple with declared element count",
                    found: "tuple with mismatched element count",
                }));
            }
            let mut out = Vec::new();
            for (elem_ty, val) in elements.iter().zip(element_values.iter()) {
                let mut sub = lower_flat_component_value_memfree(
                    component,
                    local_types,
                    elem_ty,
                    val,
                    resources,
                )?;
                out.append(&mut sub);
            }
            Ok(out)
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            Ok(wasmcm_canonical::flat_lower_flags(&borrowed, value)?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            Ok(wasmcm_canonical::flat_lower_enum(&borrowed, value)?)
        }
        DefValType::List(_) => Err(RuntimeError::Unsupported(
            "canon-lower memory-free lower: `list<T>` needs guest memory access".into(),
        )),
        DefValType::Variant(cases) => {
            lower_flat_variant_memfree(component, local_types, cases, value, resources)
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local(component, local_types, inner)?;
            let mut sub_err: Option<RuntimeError> = None;
            let out = wasmcm_canonical::flat_lower_option(
                &some_flat,
                value,
                |pv| match lower_flat_component_value_memfree(
                    component,
                    local_types,
                    inner,
                    pv,
                    resources,
                ) {
                    Ok(v) => Ok(v),
                    Err(e) => {
                        sub_err = Some(e);
                        Err(CanonError::TypeMismatch {
                            expected: "runtime error smuggled",
                            found: "runtime error smuggled",
                        })
                    }
                },
            );
            if let Some(e) = sub_err {
                return Err(e);
            }
            Ok(out?)
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let variant = wasmcm_canonical::result_to_variant(value)?;
            let cases_for_lower: [(&str, Option<&[CoreFlatType]>); 2] =
                [("ok", ok_flat.as_deref()), ("err", err_flat.as_deref())];
            let mut sub_err: Option<RuntimeError> = None;
            let out = wasmcm_canonical::flat_lower_variant(
                &cases_for_lower,
                &variant,
                |case_idx, pv| {
                    let payload_ty = if case_idx == 0 {
                        ok.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result ok payload declared",
                            found: "no ok type but ok arm carries a payload",
                        })?
                    } else {
                        err.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result err payload declared",
                            found: "no err type but err arm carries a payload",
                        })?
                    };
                    match lower_flat_component_value_memfree(
                        component,
                        local_types,
                        payload_ty,
                        pv,
                        resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            sub_err = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(e) = sub_err {
                return Err(e);
            }
            Ok(out?)
        }
        // Wall 15: emit the handle's raw i32 (standard Canonical-ABI
        // wire) so wit-bindgen-compiled counterparts' subsequent
        // `canon.resource.rep/drop` lookups resolve to the same
        // entry. See [`ResourceCtx::wire_of_by_id`].
        DefValType::Own(target) => {
            let ComponentValue::Own(handle) = value else {
                return Err(type_mismatch("own", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Own)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![CoreValue::I32(raw as i32)])
        }
        DefValType::Borrow(target) => {
            let ComponentValue::Borrow(handle) = value else {
                return Err(type_mismatch("borrow", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Borrow)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![CoreValue::I32(raw as i32)])
        }
        other => Err(RuntimeError::Unsupported(format!(
            "canon-lower memory-free lower: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

fn lower_flat_variant_memfree(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    value: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<CoreValue>, RuntimeError> {
    let case_flats = variant_case_flats_local(component, local_types, cases)?;
    let labels: Vec<String> = cases
        .iter()
        .map(|c| label_of(component, c.name).map(ToString::to_string))
        .collect::<Result<_, _>>()?;
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lower: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let mut sub_err: Option<RuntimeError> = None;
    let out = wasmcm_canonical::flat_lower_variant(
        &cases_for_lower,
        value,
        |case_idx, pv| {
            let payload_ty = cases[case_idx]
                .ty
                .as_ref()
                .expect("callback only fires when case has payload");
            match lower_flat_component_value_memfree(
                component,
                local_types,
                payload_ty,
                pv,
                resources,
            ) {
                Ok(v) => Ok(v),
                Err(e) => {
                    sub_err = Some(e);
                    Err(CanonError::TypeMismatch {
                        expected: "runtime error smuggled",
                        found: "runtime error smuggled",
                    })
                }
            }
        },
    );
    if let Some(e) = sub_err {
        return Err(e);
    }
    Ok(out?)
}

// -----------------------------------------------------------------------------
// Memory-mode flat lift / lower for the canon-lower trampoline
// (holdout-3 memory-mode follow-up).
//
// Where the `_memfree` walkers refuse `string` / `list<T>` because the
// [`wasmcm_host_api::HostFuncCallback`] surface has no engine handle,
// the `_memfull` walkers below take a `&dyn HostEngine` + late-bound
// memory + realloc and lift / lower those leaves against guest linear
// memory.  Used by [`crate::Runtime::mint_host_callback_handle_with_local`]
// when the trampoline's [`ImportedInstance::HostCallback`] slot
// supplied a [`crate::HostCallbackMemory`].
//
// The engine argument is `&dyn HostEngine` because it originates in a
// callback closure captured from an `Arc<dyn HostEngine>` — the wider
// `&mut impl HostEngine` used by [`lift_flat_value`] et al. would
// require exclusive access we do not have from inside the trampoline
// (the engine's `call` path already holds it).  All the engine methods
// we invoke (`memory_read` / `memory_write` / `call`) take `&self`,
// so `&dyn HostEngine` is sufficient — the widened surface is just
// about who owns the borrow, not what shape the API takes.
// -----------------------------------------------------------------------------

/// `&dyn HostEngine`-flavoured mirror of [`call_realloc`].
///
/// The canonical bump allocator wire (`cabi_realloc(old_ptr=0,
/// old_size=0, align, size) -> ptr`) is unchanged; the only
/// difference is that we route the call through `engine.call` on the
/// dyn borrow.
pub(crate) fn call_realloc_dyn(
    engine: &dyn HostEngine,
    realloc: FuncHandle,
    align: u32,
    size: u32,
) -> Result<u32, RuntimeError> {
    #[allow(clippy::cast_possible_wrap)]
    let args = [
        Value::I32(0),
        Value::I32(0),
        Value::I32(align as i32),
        Value::I32(size as i32),
    ];
    let out = engine
        .call(realloc, &args)
        .map_err(RuntimeError::Engine)?;
    match out.as_slice() {
        [Value::I32(p)] => {
            #[allow(clippy::cast_sign_loss)]
            Ok(*p as u32)
        }
        other => Err(RuntimeError::Unsupported(format!(
            "cabi_realloc returned {other:?}, expected one i32",
        ))),
    }
}

/// `&dyn HostEngine` mirror of [`load_string`].
pub(crate) fn load_string_dyn(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    ptr: u32,
    tagged: u32,
    encoding: StringEncoding,
) -> Result<String, RuntimeError> {
    let byte_len = match encoding {
        StringEncoding::Utf8 => tagged,
        StringEncoding::Utf16 => tagged
            .checked_mul(2)
            .ok_or_else(|| unsupported_overflow("utf-16 byte length"))?,
        StringEncoding::Latin1Utf16 => {
            if tagged & UTF16_TAG == 0 {
                tagged
            } else {
                (tagged ^ UTF16_TAG)
                    .checked_mul(2)
                    .ok_or_else(|| unsupported_overflow("latin1+utf16 byte length"))?
            }
        }
    };
    if byte_len == 0 {
        return Ok(String::new());
    }
    let bytes = engine
        .memory_read(memory, u64::from(ptr), u64::from(byte_len))
        .map_err(RuntimeError::Engine)?;
    decode_string(&bytes, encoding, tagged)
}

/// `&dyn HostEngine` mirror of the memory-mode load walker.  Only
/// implements the shapes the canon-lower trampoline actually needs
/// (records / tuples / variants / options / results / enums / flags
/// / own / borrow / lists / strings / scalars).
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_value_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    if let ValType::Prim(p) = vt {
        return load_prim_at_dyn(engine, component, *p, memory, offset, encoding);
    }
    let td = resolve_local_or_outer(component, local_types, match vt {
        ValType::Ref(idx) => *idx,
        ValType::Prim(_) => unreachable!("Prim handled above"),
    })?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "memory-mode load_value_at_dyn: Ref does not resolve to a defined \
                 value type (chased to {other:?})"
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => load_prim_at_dyn(engine, component, *p, memory, offset, encoding),
        DefValType::Record(fields) => {
            let mut cursor = offset;
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                let name = label_of(component, f.name)?.to_string();
                let field_align = align_of_vt_local(component, local_types, &f.ty)?;
                let field_size = size_of_vt_local(component, local_types, &f.ty)?;
                cursor = align_up(cursor, field_align);
                let val = load_value_at_dyn(
                    engine, component, local_types, &f.ty, memory, cursor, encoding,
                    resources,
                )?;
                cursor = cursor.saturating_add(field_size);
                out.push((name, val));
            }
            Ok(ComponentValue::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut cursor = offset;
            let mut out = Vec::with_capacity(elements.len());
            for elem in elements {
                let elem_align = align_of_vt_local(component, local_types, elem)?;
                let elem_size = size_of_vt_local(component, local_types, elem)?;
                cursor = align_up(cursor, elem_align);
                let val = load_value_at_dyn(
                    engine, component, local_types, elem, memory, cursor, encoding, resources,
                )?;
                cursor = cursor.saturating_add(elem_size);
                out.push(val);
            }
            Ok(ComponentValue::Tuple(out))
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            #[allow(clippy::cast_possible_truncation)]
            let n = labels.len() as u32;
            let need = size_of_flags(n);
            if need == 0 {
                return Ok(ComponentValue::Flags(Vec::new()));
            }
            let bytes = engine
                .memory_read(memory, u64::from(offset), u64::from(need))
                .map_err(RuntimeError::Engine)?;
            Ok(wasmcm_canonical::load_flags(&borrowed, &bytes, 0)?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            #[allow(clippy::cast_possible_truncation)]
            let n = cases.len() as u32;
            let width = discriminant_size(n);
            let bytes = engine
                .memory_read(memory, u64::from(offset), u64::from(width))
                .map_err(RuntimeError::Engine)?;
            Ok(wasmcm_canonical::load_enum(&borrowed, &bytes, 0)?)
        }
        DefValType::List(elem_ty) => {
            let header = engine
                .memory_read(memory, u64::from(offset), 8)
                .map_err(RuntimeError::Engine)?;
            let mut ptr_b = [0u8; 4];
            let mut cnt_b = [0u8; 4];
            ptr_b.copy_from_slice(&header[0..4]);
            cnt_b.copy_from_slice(&header[4..8]);
            let ptr = u32::from_le_bytes(ptr_b);
            let count = u32::from_le_bytes(cnt_b);
            load_list_dyn(
                engine, component, local_types, elem_ty, memory, ptr, count, encoding,
                resources,
            )
        }
        DefValType::Variant(cases) => load_variant_at_dyn(
            engine, component, local_types, cases, memory, offset, encoding, resources,
        ),
        DefValType::Option(inner) => {
            let v = load_option_or_result_variant_at_dyn(
                engine,
                component,
                local_types,
                &[("none", None), ("some", Some(inner))],
                memory,
                offset,
                encoding,
                resources,
            )?;
            Ok(wasmcm_canonical::variant_to_option(v)?)
        }
        DefValType::Result { ok, err } => {
            let v = load_option_or_result_variant_at_dyn(
                engine,
                component,
                local_types,
                &[("ok", ok.as_deref()), ("err", err.as_deref())],
                memory,
                offset,
                encoding,
                resources,
            )?;
            Ok(wasmcm_canonical::variant_to_result(v)?)
        }
        // Wall 15: dyn walker's memory-mode load. Adopt as either a
        // STD-canon-ABI handle-index or a fresh M6-mode rep. See
        // [`ResourceCtx::adopt_wire_handle`].
        DefValType::Own(target) => {
            let bytes = engine
                .memory_read(memory, u64::from(offset), 4)
                .map_err(RuntimeError::Engine)?;
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Own(handle))
        }
        DefValType::Borrow(target) => {
            let bytes = engine
                .memory_read(memory, u64::from(offset), 4)
                .map_err(RuntimeError::Engine)?;
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Borrow(handle))
        }
        // Path B (M12d follow-up): stream/future handle stored as a
        // single-slot i32 in memory. No resource-table adoption;
        // the handle indexes StreamTable/FutureTable directly.
        // Used by the async-lift return path when a WIT method
        // returns `stream<T>` / `future<T>`.
        DefValType::Stream(_) => {
            let bytes = engine
                .memory_read(memory, u64::from(offset), 4)
                .map_err(RuntimeError::Engine)?;
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Ok(ComponentValue::Stream(raw))
        }
        DefValType::Future(_) => {
            let bytes = engine
                .memory_read(memory, u64::from(offset), 4)
                .map_err(RuntimeError::Engine)?;
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Ok(ComponentValue::Future(raw))
        }
        other => Err(RuntimeError::Unsupported(format!(
            "memory-mode load_value_at_dyn: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

/// Read + interpret the leaf primitive at `offset`.
fn load_prim_at_dyn(
    engine: &dyn HostEngine,
    _component: &Component,
    p: PrimValType,
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
) -> Result<ComponentValue, RuntimeError> {
    use PrimValType::*;
    match p {
        Bool => {
            let b = engine
                .memory_read_u8(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::Bool(b != 0))
        }
        S8 => {
            let b = engine
                .memory_read_u8(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S8(b as i8))
        }
        U8 => {
            let b = engine
                .memory_read_u8(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::U8(b))
        }
        S16 => {
            let v = engine
                .memory_read_u16(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S16(v as i16))
        }
        U16 => {
            let v = engine
                .memory_read_u16(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::U16(v))
        }
        S32 => {
            let v = engine
                .memory_read_u32(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S32(v as i32))
        }
        U32 => {
            let v = engine
                .memory_read_u32(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::U32(v))
        }
        S64 => {
            let v = engine
                .memory_read_u64(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S64(v as i64))
        }
        U64 => {
            let v = engine
                .memory_read_u64(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::U64(v))
        }
        F32 => {
            let v = engine
                .memory_read_f32(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::F32(v))
        }
        F64 => {
            let v = engine
                .memory_read_f64(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::F64(v))
        }
        Char => {
            let v = engine
                .memory_read_u32(memory, u64::from(offset))
                .map_err(RuntimeError::Engine)?;
            let ch = char::from_u32(v).ok_or_else(|| {
                RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "valid Unicode scalar",
                    found: "out-of-range u32",
                })
            })?;
            Ok(ComponentValue::Char(ch))
        }
        String => {
            let ptr_b = engine
                .memory_read(memory, u64::from(offset), 8)
                .map_err(RuntimeError::Engine)?;
            let mut ptr_a = [0u8; 4];
            let mut len_a = [0u8; 4];
            ptr_a.copy_from_slice(&ptr_b[0..4]);
            len_a.copy_from_slice(&ptr_b[4..8]);
            let ptr = u32::from_le_bytes(ptr_a);
            let tagged = u32::from_le_bytes(len_a);
            let s = load_string_dyn(engine, memory, ptr, tagged, encoding)?;
            Ok(ComponentValue::Str(s))
        }
        ErrorContext => Err(RuntimeError::Unsupported(
            "memory-mode load_prim_at_dyn: error-context is deferred (M12a)".into(),
        )),
    }
}

/// `&dyn HostEngine` mirror of [`load_list`].
#[allow(clippy::too_many_arguments)]
fn load_list_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    elem_ty: &ValType,
    memory: MemoryHandle,
    ptr: u32,
    count: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    if count == 0 {
        return Ok(ComponentValue::List(Vec::new()));
    }
    // ADR-018 MARSHAL-LIST-U8-BULK: `list<u8>` fast path — dyn walker
    // mirror of `load_list`'s fast path. See that fn's comment for
    // rationale + the ORT bench attribution.
    if matches!(elem_ty, ValType::Prim(PrimValType::U8)) {
        // ADR-018 Option B: emit `Bytes` (see `load_list`'s sibling
        // comment). Dominant hot path — 13.8% of the symbolicated
        // ORT-adopt session.run profile.
        let bytes = engine
            .memory_read(memory, u64::from(ptr), u64::from(count))
            .map_err(RuntimeError::Engine)?;
        return Ok(ComponentValue::Bytes(bytes));
    }
    let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let step = i
            .checked_mul(elem_size)
            .ok_or_else(|| unsupported_overflow("list element step"))?;
        let addr = ptr
            .checked_add(step)
            .ok_or_else(|| unsupported_overflow("list element address"))?;
        out.push(load_value_at_dyn(
            engine, component, local_types, elem_ty, memory, addr, encoding, resources,
        )?);
    }
    Ok(ComponentValue::List(out))
}

/// `&dyn HostEngine` mirror of [`load_variant_at`].  Structurally
/// identical: read discriminant, dispatch to case payload's
/// `load_value_at_dyn` at the union-style offset.
#[allow(clippy::too_many_arguments)]
fn load_variant_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    #[allow(clippy::cast_possible_truncation)]
    let n = cases.len() as u32;
    let disc_width = discriminant_size(n);
    let disc = read_discriminant_dyn(engine, memory, offset, disc_width)?;
    if disc >= cases.len() as u32 {
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "variant discriminant in range",
            found: "out-of-range variant discriminant",
        }));
    }
    let case = &cases[disc as usize];
    let label = label_of(component, case.name)?.to_string();
    let payload_layouts = variant_payload_layouts_local(component, local_types, cases)?;
    let payload_off = offset
        .saturating_add(variant_payload_offset(&payload_layouts));
    let payload = match &case.ty {
        None => None,
        Some(payload_ty) => Some(alloc::boxed::Box::new(load_value_at_dyn(
            engine, component, local_types, payload_ty, memory, payload_off, encoding,
            resources,
        )?)),
    };
    Ok(ComponentValue::Variant {
        case: label,
        case_index: disc,
        payload,
    })
}

#[allow(clippy::too_many_arguments)]
fn load_option_or_result_variant_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[(&str, Option<&ValType>)],
    memory: MemoryHandle,
    offset: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    #[allow(clippy::cast_possible_truncation)]
    let n = cases.len() as u32;
    let disc_width = discriminant_size(n);
    let disc = read_discriminant_dyn(engine, memory, offset, disc_width)?;
    if disc >= cases.len() as u32 {
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "option/result discriminant in range",
            found: "out-of-range discriminant",
        }));
    }
    let (label, payload_ty) = cases[disc as usize];
    // Compute payload offset via the shared canonical helper.
    let payload_layouts_owned: Vec<Option<FieldLayout>> = cases
        .iter()
        .map(|(_, ty)| {
            ty.map(|pt| -> Result<FieldLayout, RuntimeError> {
                Ok(FieldLayout {
                    size: size_of_vt_local(component, local_types, pt)?,
                    align: align_of_vt_local(component, local_types, pt)?,
                })
            })
            .transpose()
        })
        .collect::<Result<_, _>>()?;
    let payload_off = offset
        .saturating_add(variant_payload_offset(&payload_layouts_owned));
    let payload = match payload_ty {
        None => None,
        Some(pt) => Some(alloc::boxed::Box::new(load_value_at_dyn(
            engine, component, local_types, pt, memory, payload_off, encoding, resources,
        )?)),
    };
    Ok(ComponentValue::Variant {
        case: label.to_string(),
        case_index: disc,
        payload,
    })
}

fn read_discriminant_dyn(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    offset: u32,
    width: u32,
) -> Result<u32, RuntimeError> {
    // Wall 13: route discriminant reads through the bulk
    // [`HostEngine::memory_read`] primitive rather than the per-scalar
    // `memory_read_u{8,16,32}` FFI shims. The scalar shims return
    // `result<u32, error>` on the wire; the retptr layout wit-bindgen
    // emits reads the OK value at offset 4 (`align_up(disc=1, align=4)`),
    // but certain in-tree host bindings (notably the JS runtime-guest.js
    // used by the adopt-mode Endive lane at `~/git/cognition/web/src/adopt/`)
    // write the OK value at offset 8 — the `result<u64, error>` layout —
    // for every scalar width. That mismatch surfaces here as
    // out-of-range discriminants whenever a callee-allocated retptr is
    // being walked; the bulk `host-memory-read` primitive uses a
    // distinct retptr shape (list<u8>) that the same JS bindings write
    // correctly, so decoding the discriminant from a bulk-read slice
    // sidesteps the JS-side gap entirely. See M7 wall #13 landing
    // notes; the JS host bug should be fixed independently.
    let need = width;
    let bytes = engine
        .memory_read(memory, u64::from(offset), u64::from(need))
        .map_err(RuntimeError::Engine)?;
    match width {
        1 => Ok(u32::from(bytes[0])),
        2 => Ok(u32::from(u16::from_le_bytes([bytes[0], bytes[1]]))),
        4 => Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        other => Err(RuntimeError::Unsupported(format!(
            "unexpected discriminant width {other}"
        ))),
    }
}

/// Symmetric store — used by the memory-mode lower walker below.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn store_value_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    value: &ComponentValue,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    if let ValType::Prim(p) = vt {
        return store_prim_at_dyn(engine, *p, value, memory, offset, realloc, encoding);
    }
    let td = resolve_local_or_outer(component, local_types, match vt {
        ValType::Ref(idx) => *idx,
        ValType::Prim(_) => unreachable!("Prim handled above"),
    })?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "memory-mode store_value_at_dyn: Ref does not resolve to a defined \
                 value type (chased to {other:?})"
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => {
            store_prim_at_dyn(engine, *p, value, memory, offset, realloc, encoding)
        }
        DefValType::Record(fields) => {
            let ComponentValue::Record(field_values) = value else {
                return Err(type_mismatch("record", value));
            };
            if field_values.len() != fields.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "record with declared field count",
                    found: "record with mismatched field count",
                }));
            }
            let mut cursor = offset;
            for (declared, (val_name, val)) in fields.iter().zip(field_values.iter()) {
                let decl_name = label_of(component, declared.name)?;
                if decl_name != val_name.as_str() {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record field name matches type declaration",
                        found: "record field name mismatch",
                    }));
                }
                let field_align = align_of_vt_local(component, local_types, &declared.ty)?;
                let field_size = size_of_vt_local(component, local_types, &declared.ty)?;
                cursor = align_up(cursor, field_align);
                store_value_at_dyn(
                    engine, component, local_types, &declared.ty, val, memory, cursor,
                    realloc, encoding, resources,
                )?;
                cursor = cursor.saturating_add(field_size);
            }
            Ok(())
        }
        DefValType::Tuple(elements) => {
            let ComponentValue::Tuple(element_values) = value else {
                return Err(type_mismatch("tuple", value));
            };
            if element_values.len() != elements.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "tuple with declared element count",
                    found: "tuple with mismatched element count",
                }));
            }
            let mut cursor = offset;
            for (elem_ty, val) in elements.iter().zip(element_values.iter()) {
                let elem_align = align_of_vt_local(component, local_types, elem_ty)?;
                let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
                cursor = align_up(cursor, elem_align);
                store_value_at_dyn(
                    engine, component, local_types, elem_ty, val, memory, cursor,
                    realloc, encoding, resources,
                )?;
                cursor = cursor.saturating_add(elem_size);
            }
            Ok(())
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            let ComponentValue::Flags(set) = value else {
                return Err(type_mismatch("flags", value));
            };
            #[allow(clippy::cast_possible_truncation)]
            let n = labels.len() as u32;
            let need = size_of_flags(n);
            if need == 0 {
                if let Some(first) = set.first() {
                    return Err(RuntimeError::Canonical(CanonError::UnknownFlagLabel(
                        first.clone(),
                    )));
                }
                return Ok(());
            }
            let mut scratch = vec![0u8; need as usize];
            wasmcm_canonical::store_flags(&borrowed, set, &mut scratch, 0)?;
            engine
                .memory_write(memory, u64::from(offset), &scratch)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            #[allow(clippy::cast_possible_truncation)]
            let n = cases.len() as u32;
            let width = discriminant_size(n);
            let mut scratch = vec![0u8; width as usize];
            wasmcm_canonical::store_enum(&borrowed, value, &mut scratch, 0)?;
            engine
                .memory_write(memory, u64::from(offset), &scratch)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        DefValType::List(elem_ty) => {
            // ADR-018 Option B: `Bytes` fast path — dyn walker
            // mirror. Attacks 11.3% of the symbolicated ORT-adopt
            // session.run profile (`store_value_at_dyn`) plus its
            // Vec<ComponentValue> drop-glue tail (~17.3% share of
            // total profile, prorated to the U8-heavy payloads).
            if let ComponentValue::Bytes(bytes) = value {
                if !matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    return Err(type_mismatch("list", value));
                }
                let elem_align =
                    align_of_vt_local(component, local_types, elem_ty)?;
                #[allow(clippy::cast_possible_truncation)]
                let count = bytes.len() as u32;
                // Same Wall-18 realloc-even-empty rule as the slow path
                // below — see that comment block for the adapter contract.
                let ptr = call_realloc_dyn(engine, realloc, elem_align, count)?;
                if count > 0 {
                    engine
                        .memory_write(memory, u64::from(ptr), bytes)
                        .map_err(RuntimeError::Engine)?;
                }
                let mut header = [0u8; 8];
                header[..4].copy_from_slice(&ptr.to_le_bytes());
                header[4..].copy_from_slice(&count.to_le_bytes());
                engine
                    .memory_write(memory, u64::from(offset), &header)
                    .map_err(RuntimeError::Engine)?;
                return Ok(());
            }
            let ComponentValue::List(items) = value else {
                return Err(type_mismatch("list", value));
            };
            let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
            let elem_align = align_of_vt_local(component, local_types, elem_ty)?;
            #[allow(clippy::cast_possible_truncation)]
            let count = items.len() as u32;
            // Wall 18: always call `cabi_realloc` even for empty
            // lists, so the wasi-preview1 adapter's
            // `with_one_import_alloc(ptr, len, callback)` override
            // (see the vendored `wasi-preview1-component-adapter`
            // `cabi_import_realloc` → `ImportAlloc::OneAlloc`) sees
            // its one expected allocation happen and returns the
            // caller-fixed `ptr`. Without this, an empty read (EOF
            // from `input-stream.blocking-read`) writes a `(0, 0)`
            // list header, wit-bindgen materialises a Vec<u8> whose
            // `data.as_ptr()` is `null`, and the adapter's
            // `assert_eq!(data.as_ptr(), ptr)` at ~line 1257 of
            // `wasi-preview1-component-adapter/src/lib.rs` traps
            // with `unreachable` — surfacing as the "assertion
            // failed at adapter line 1257" text the adapter writes
            // to stderr right before its wasm32 `unreachable()`.
            let total = elem_size
                .checked_mul(count)
                .ok_or_else(|| unsupported_overflow("list payload size"))?;
            let ptr = call_realloc_dyn(engine, realloc, elem_align, total)?;
            if count > 0 {
                // ADR-018 MARSHAL-LIST-U8-BULK (Option A): retained
                // for producers that still hand us `List(Vec<U8>)`.
                if matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    let mut bytes = Vec::with_capacity(items.len());
                    for item in items {
                        let ComponentValue::U8(b) = item else {
                            return Err(type_mismatch("u8", item));
                        };
                        bytes.push(*b);
                    }
                    engine
                        .memory_write(memory, u64::from(ptr), &bytes)
                        .map_err(RuntimeError::Engine)?;
                } else {
                    for (i, item) in items.iter().enumerate() {
                        #[allow(clippy::cast_possible_truncation)]
                        let step = (i as u32)
                            .checked_mul(elem_size)
                            .ok_or_else(|| unsupported_overflow("list element step"))?;
                        let addr = ptr
                            .checked_add(step)
                            .ok_or_else(|| unsupported_overflow("list element address"))?;
                        store_value_at_dyn(
                            engine, component, local_types, elem_ty, item, memory, addr,
                            realloc, encoding, resources,
                        )?;
                    }
                }
            }
            let mut header = [0u8; 8];
            header[..4].copy_from_slice(&ptr.to_le_bytes());
            header[4..].copy_from_slice(&count.to_le_bytes());
            engine
                .memory_write(memory, u64::from(offset), &header)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        DefValType::Variant(cases) => store_variant_at_dyn(
            engine, component, local_types, cases, value, memory, offset, realloc,
            encoding, resources,
        ),
        DefValType::Option(inner) => {
            let variant = wasmcm_canonical::option_to_variant(value)?;
            store_option_or_result_variant_dyn(
                engine,
                component,
                local_types,
                &[("none", None), ("some", Some(inner))],
                &variant,
                memory,
                offset,
                realloc,
                encoding,
                resources,
            )
        }
        DefValType::Result { ok, err } => {
            let variant = wasmcm_canonical::result_to_variant(value)?;
            store_option_or_result_variant_dyn(
                engine,
                component,
                local_types,
                &[("ok", ok.as_deref()), ("err", err.as_deref())],
                &variant,
                memory,
                offset,
                realloc,
                encoding,
                resources,
            )
        }
        // Wall 15: dyn walker's memory-mode store — see
        // [`ResourceCtx::wire_of_by_id`] for why the wire carries the
        // raw handle rather than the rep.
        DefValType::Own(target) => {
            let ComponentValue::Own(handle) = value else {
                return Err(type_mismatch("own", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Own)?;
            let bytes = raw.to_le_bytes();
            engine
                .memory_write(memory, u64::from(offset), &bytes)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        DefValType::Borrow(target) => {
            let ComponentValue::Borrow(handle) = value else {
                return Err(type_mismatch("borrow", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Borrow)?;
            let bytes = raw.to_le_bytes();
            engine
                .memory_write(memory, u64::from(offset), &bytes)
                .map_err(RuntimeError::Engine)?;
            Ok(())
        }
        other => Err(RuntimeError::Unsupported(format!(
            "memory-mode store_value_at_dyn: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn store_variant_at_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    value: &ComponentValue,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    let ComponentValue::Variant { case, payload, .. } = value else {
        return Err(type_mismatch("variant", value));
    };
    let case_idx = variant_case_index(component, cases, case)?;
    #[allow(clippy::cast_possible_truncation)]
    let n = cases.len() as u32;
    let disc_width = discriminant_size(n);
    #[allow(clippy::cast_possible_truncation)]
    write_discriminant_dyn(engine, memory, offset, disc_width, case_idx as u32)?;
    let payload_layouts = variant_payload_layouts_local(component, local_types, cases)?;
    let payload_off = offset.saturating_add(variant_payload_offset(&payload_layouts));
    if let Some(payload_ty) = &cases[case_idx].ty {
        let payload_val = payload.as_deref().ok_or_else(|| {
            RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "variant case has payload; value carries one",
                found: "variant case payload missing",
            })
        })?;
        store_value_at_dyn(
            engine, component, local_types, payload_ty, payload_val, memory, payload_off,
            realloc, encoding, resources,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn store_option_or_result_variant_dyn(
    engine: &dyn HostEngine,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[(&str, Option<&ValType>)],
    variant: &ComponentValue,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<(), RuntimeError> {
    let ComponentValue::Variant { case, payload, .. } = variant else {
        return Err(type_mismatch("variant (from option/result)", variant));
    };
    #[allow(clippy::cast_possible_truncation)]
    let case_idx: u32 = cases
        .iter()
        .position(|(l, _)| *l == case.as_str())
        .ok_or_else(|| {
            RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "one of the declared option/result cases",
                found: "unknown case label",
            })
        })? as u32;
    #[allow(clippy::cast_possible_truncation)]
    let n = cases.len() as u32;
    let disc_width = discriminant_size(n);
    write_discriminant_dyn(engine, memory, offset, disc_width, case_idx)?;
    let payload_layouts: Vec<Option<FieldLayout>> = cases
        .iter()
        .map(|(_, ty)| {
            ty.map(|pt| -> Result<FieldLayout, RuntimeError> {
                Ok(FieldLayout {
                    size: size_of_vt_local(component, local_types, pt)?,
                    align: align_of_vt_local(component, local_types, pt)?,
                })
            })
            .transpose()
        })
        .collect::<Result<_, _>>()?;
    let payload_off = offset.saturating_add(variant_payload_offset(&payload_layouts));
    if let Some(pt) = cases[case_idx as usize].1 {
        let payload_val = payload.as_deref().ok_or_else(|| {
            RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "option/result case has payload; value carries one",
                found: "option/result payload missing",
            })
        })?;
        store_value_at_dyn(
            engine, component, local_types, pt, payload_val, memory, payload_off,
            realloc, encoding, resources,
        )?;
    }
    Ok(())
}

fn write_discriminant_dyn(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    offset: u32,
    width: u32,
    disc: u32,
) -> Result<(), RuntimeError> {
    match width {
        1 => engine
            .memory_write_u8(memory, u64::from(offset), disc as u8)
            .map_err(RuntimeError::Engine),
        2 => engine
            .memory_write_u16(memory, u64::from(offset), disc as u16)
            .map_err(RuntimeError::Engine),
        4 => engine
            .memory_write_u32(memory, u64::from(offset), disc)
            .map_err(RuntimeError::Engine),
        other => Err(RuntimeError::Unsupported(format!(
            "unexpected discriminant width {other}"
        ))),
    }
}

/// Symmetric prim store for memory-mode lower.
fn store_prim_at_dyn(
    engine: &dyn HostEngine,
    p: PrimValType,
    value: &ComponentValue,
    memory: MemoryHandle,
    offset: u32,
    realloc: FuncHandle,
    encoding: StringEncoding,
) -> Result<(), RuntimeError> {
    use PrimValType::*;
    match (p, value) {
        (Bool, ComponentValue::Bool(b)) => engine
            .memory_write_u8(memory, u64::from(offset), if *b { 1 } else { 0 })
            .map_err(RuntimeError::Engine),
        (S8, ComponentValue::S8(v)) => engine
            .memory_write_u8(memory, u64::from(offset), *v as u8)
            .map_err(RuntimeError::Engine),
        (U8, ComponentValue::U8(v)) => engine
            .memory_write_u8(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (S16, ComponentValue::S16(v)) => engine
            .memory_write_u16(memory, u64::from(offset), *v as u16)
            .map_err(RuntimeError::Engine),
        (U16, ComponentValue::U16(v)) => engine
            .memory_write_u16(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (S32, ComponentValue::S32(v)) => engine
            .memory_write_u32(memory, u64::from(offset), *v as u32)
            .map_err(RuntimeError::Engine),
        (U32, ComponentValue::U32(v)) => engine
            .memory_write_u32(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (S64, ComponentValue::S64(v)) => engine
            .memory_write_u64(memory, u64::from(offset), *v as u64)
            .map_err(RuntimeError::Engine),
        (U64, ComponentValue::U64(v)) => engine
            .memory_write_u64(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (F32, ComponentValue::F32(v)) => engine
            .memory_write_f32(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (F64, ComponentValue::F64(v)) => engine
            .memory_write_f64(memory, u64::from(offset), *v)
            .map_err(RuntimeError::Engine),
        (Char, ComponentValue::Char(c)) => engine
            .memory_write_u32(memory, u64::from(offset), *c as u32)
            .map_err(RuntimeError::Engine),
        (String, ComponentValue::Str(s)) => {
            let (payload, tagged, align) = encode_string(s, encoding)?;
            #[allow(clippy::cast_possible_truncation)]
            let payload_len = payload.len() as u32;
            let ptr = if payload_len == 0 {
                0
            } else {
                let p_ = call_realloc_dyn(engine, realloc, align, payload_len)?;
                engine
                    .memory_write(memory, u64::from(p_), &payload)
                    .map_err(RuntimeError::Engine)?;
                p_
            };
            let mut header = [0u8; 8];
            header[..4].copy_from_slice(&ptr.to_le_bytes());
            header[4..].copy_from_slice(&tagged.to_le_bytes());
            engine
                .memory_write(memory, u64::from(offset), &header)
                .map_err(RuntimeError::Engine)
        }
        (ErrorContext, _) => Err(RuntimeError::Unsupported(
            "memory-mode store_prim_at_dyn: error-context is deferred (M12a)".into(),
        )),
        (_, v) => Err(type_mismatch("prim", v)),
    }
}

/// Widened flat-lift walker for the canon-lower trampoline — handles
/// every shape [`lift_flat_component_value_memfree`] does, PLUS
/// `string` / `list<T>` / aggregates containing them.
///
/// Recursion mirrors the memfree walker; the only new work is at the
/// leaves: `string` reads `[i32 ptr, i32 tagged_len]` off the flat
/// wire and dereferences into `memory`; `list<T>` reads
/// `[i32 ptr, i32 count]` and calls [`load_list_dyn`] to walk each
/// element via [`load_value_at_dyn`].
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(crate) fn lift_flat_component_value_memfull(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    encoding: StringEncoding,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    core_vals: &[CoreValue],
    cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let flat = flatten_vt_local(component, local_types, vt)?;
    let start = *cursor;
    let end = start
        .checked_add(flat.len())
        .ok_or_else(|| unsupported_overflow("flat cursor"))?;
    if end > core_vals.len() {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: flat.len(),
            found: core_vals.len().saturating_sub(start),
        }));
    }
    let slice = &core_vals[start..end];
    *cursor = end;

    if let ValType::Prim(p) = vt {
        return match p {
            PrimValType::String => {
                let (ptr, tagged) = pair_i32(slice)?;
                Ok(ComponentValue::Str(load_string_dyn(
                    engine, memory, ptr, tagged, encoding,
                )?))
            }
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "memory-mode lift: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        };
    }
    let td = resolve_local_or_outer(component, local_types, match vt {
        ValType::Ref(idx) => *idx,
        ValType::Prim(_) => unreachable!("Prim handled above"),
    })?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "memory-mode lift: Ref does not resolve to a defined value type \
                 (chased to {other:?})"
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => {
                let (ptr, tagged) = pair_i32(slice)?;
                Ok(ComponentValue::Str(load_string_dyn(
                    engine, memory, ptr, tagged, encoding,
                )?))
            }
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "memory-mode lift: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(wasmcm_canonical::flat_lift(p, slice)?),
        },
        DefValType::Record(fields) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(fields.len());
            for f in fields {
                let name = label_of(component, f.name)?.to_string();
                let v = lift_flat_component_value_memfull(
                    engine, memory, encoding, component, local_types, &f.ty, slice,
                    &mut sub_cursor, resources,
                )?;
                out.push((name, v));
            }
            Ok(ComponentValue::Record(out))
        }
        DefValType::Tuple(elements) => {
            let mut sub_cursor = 0usize;
            let mut out = Vec::with_capacity(elements.len());
            for elem in elements {
                let v = lift_flat_component_value_memfull(
                    engine, memory, encoding, component, local_types, elem, slice,
                    &mut sub_cursor, resources,
                )?;
                out.push(v);
            }
            Ok(ComponentValue::Tuple(out))
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            let mut sub_cursor = 0usize;
            Ok(wasmcm_canonical::flat_lift_flags(
                &borrowed,
                slice,
                &mut sub_cursor,
            )?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            let mut sub_cursor = 0usize;
            Ok(wasmcm_canonical::flat_lift_enum(
                &borrowed,
                slice,
                &mut sub_cursor,
            )?)
        }
        DefValType::List(elem_ty) => {
            let (ptr, count) = pair_i32(slice)?;
            load_list_dyn(
                engine, component, local_types, elem_ty, memory, ptr, count, encoding,
                resources,
            )
        }
        DefValType::Variant(cases) => {
            lift_flat_variant_memfull(
                engine, memory, encoding, component, local_types, cases, slice, resources,
            )
        }
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local(component, local_types, inner)?;
            let smuggled: core::cell::RefCell<Option<RuntimeError>> =
                core::cell::RefCell::new(None);
            let mut sub_cursor = 0usize;
            let out = wasmcm_canonical::flat_lift_option(
                &some_flat,
                slice,
                &mut sub_cursor,
                |coerced_slots| {
                    let mut c = 0usize;
                    match lift_flat_component_value_memfull(
                        engine, memory, encoding, component, local_types, inner,
                        coerced_slots, &mut c, resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            *smuggled.borrow_mut() = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(re) = smuggled.into_inner() {
                return Err(re);
            }
            Ok(out?)
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let cases_for_lift: [(&str, Option<&[CoreFlatType]>); 2] = [
                ("ok", ok_flat.as_deref()),
                ("err", err_flat.as_deref()),
            ];
            let smuggled: core::cell::RefCell<Option<RuntimeError>> =
                core::cell::RefCell::new(None);
            let mut sub_cursor = 0usize;
            let variant = wasmcm_canonical::flat_lift_variant(
                &cases_for_lift,
                slice,
                &mut sub_cursor,
                |case_idx, coerced_slots| {
                    let payload_ty = if case_idx == 0 {
                        ok.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result ok payload declared",
                            found: "no ok type but callback fired for ok",
                        })?
                    } else {
                        err.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result err payload declared",
                            found: "no err type but callback fired for err",
                        })?
                    };
                    let mut c = 0usize;
                    match lift_flat_component_value_memfull(
                        engine, memory, encoding, component, local_types, payload_ty,
                        coerced_slots, &mut c, resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            *smuggled.borrow_mut() = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(re) = smuggled.into_inner() {
                return Err(re);
            }
            Ok(wasmcm_canonical::variant_to_result(variant?)?)
        }
        // Wall 15: memfull lift path — the wall-7 lift-to-lower
        // adapter's LIFT side. Adopt the wire's i32 as either a live
        // STD-canon-ABI handle-index or a fresh M6-mode rep. See
        // [`ResourceCtx::adopt_wire_handle`] for the disambiguation
        // rule and the M6-vs-STD reconciliation that lets the counter
        // fixture and the adopt-mode inflect+shim pipeline share the
        // same lift wire.
        DefValType::Own(target) => {
            let raw = handle_slot_i32(slice)?;
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Own(handle))
        }
        DefValType::Borrow(target) => {
            let raw = handle_slot_i32(slice)?;
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let handle = resources.adopt_wire_handle(id, raw)?;
            Ok(ComponentValue::Borrow(handle))
        }
        // Path B: stream/future handles ride the same single-slot i32
        // wire in memfull lift too. Handle indexes StreamTable/
        // FutureTable directly, no resource-table adoption.
        DefValType::Stream(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Stream(raw))
        }
        DefValType::Future(_) => {
            let raw = handle_slot_i32(slice)?;
            Ok(ComponentValue::Future(raw))
        }
        other => Err(RuntimeError::Unsupported(format!(
            "memory-mode lift: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn lift_flat_variant_memfull(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    encoding: StringEncoding,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    slice: &[CoreValue],
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    let case_flats = variant_case_flats_local(component, local_types, cases)?;
    let labels: Vec<String> = cases
        .iter()
        .map(|c| label_of(component, c.name).map(ToString::to_string))
        .collect::<Result<_, _>>()?;
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lift: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let smuggled: core::cell::RefCell<Option<RuntimeError>> =
        core::cell::RefCell::new(None);
    let mut sub_cursor = 0usize;
    let out = wasmcm_canonical::flat_lift_variant(
        &cases_for_lift,
        slice,
        &mut sub_cursor,
        |case_idx, coerced_slots| {
            let payload_ty = cases[case_idx]
                .ty
                .as_ref()
                .expect("callback only fires when case has payload");
            let mut c = 0usize;
            match lift_flat_component_value_memfull(
                engine, memory, encoding, component, local_types, payload_ty,
                coerced_slots, &mut c, resources,
            ) {
                Ok(v) => Ok(v),
                Err(e) => {
                    *smuggled.borrow_mut() = Some(e);
                    Err(CanonError::TypeMismatch {
                        expected: "runtime error smuggled",
                        found: "runtime error smuggled",
                    })
                }
            }
        },
    );
    if let Some(re) = smuggled.into_inner() {
        return Err(re);
    }
    Ok(out?)
}

/// Widened flat-lower walker.  Mirror of
/// [`lift_flat_component_value_memfull`]: aggregates recurse,
/// scalars go through [`scalar_lower`], `string` / `list<T>` write
/// their payloads into `memory` via `realloc` and emit
/// `[i32 ptr, i32 tagged]` / `[i32 ptr, i32 count]` on the wire.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub(crate) fn lower_flat_component_value_memfull(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    realloc: FuncHandle,
    encoding: StringEncoding,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    value: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<CoreValue>, RuntimeError> {
    if let ValType::Prim(p) = vt {
        return match p {
            PrimValType::String => {
                let ComponentValue::Str(s) = value else {
                    return Err(type_mismatch("string", value));
                };
                let (payload, tagged, align) = encode_string(s, encoding)?;
                #[allow(clippy::cast_possible_truncation)]
                let payload_len = payload.len() as u32;
                let ptr = if payload_len == 0 {
                    0
                } else {
                    let p_ = call_realloc_dyn(engine, realloc, align, payload_len)?;
                    engine
                        .memory_write(memory, u64::from(p_), &payload)
                        .map_err(RuntimeError::Engine)?;
                    p_
                };
                #[allow(clippy::cast_possible_wrap)]
                Ok(vec![
                    CoreValue::I32(ptr as i32),
                    CoreValue::I32(tagged as i32),
                ])
            }
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "memory-mode lower: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(scalar_lower(vt, value)?),
        };
    }
    let td = resolve_local_or_outer(component, local_types, match vt {
        ValType::Ref(idx) => *idx,
        ValType::Prim(_) => unreachable!("Prim handled above"),
    })?;
    let dvt = match td.as_ref() {
        TypeDef::Defined(dvt) => dvt,
        other => {
            return Err(RuntimeError::Unsupported(format!(
                "memory-mode lower: Ref does not resolve to a defined value type \
                 (chased to {other:?})"
            )));
        }
    };
    match dvt {
        DefValType::Prim(p) => match p {
            PrimValType::String => {
                lower_flat_component_value_memfull(
                    engine, memory, realloc, encoding, component, local_types,
                    &ValType::Prim(PrimValType::String), value, resources,
                )
            }
            PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
                "memory-mode lower: `error-context` is deferred (M12a)".into(),
            )),
            _ => Ok(scalar_lower(&ValType::Prim(*p), value)?),
        },
        DefValType::Record(fields) => {
            let ComponentValue::Record(field_values) = value else {
                return Err(type_mismatch("record", value));
            };
            if field_values.len() != fields.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "record with declared field count",
                    found: "record with mismatched field count",
                }));
            }
            let mut out = Vec::new();
            for (declared, (val_name, val)) in fields.iter().zip(field_values.iter()) {
                let decl_name = label_of(component, declared.name)?;
                if decl_name != val_name.as_str() {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record field name matches type declaration",
                        found: "record field name mismatch",
                    }));
                }
                let mut sub = lower_flat_component_value_memfull(
                    engine, memory, realloc, encoding, component, local_types, &declared.ty,
                    val, resources,
                )?;
                out.append(&mut sub);
            }
            Ok(out)
        }
        DefValType::Tuple(elements) => {
            let ComponentValue::Tuple(element_values) = value else {
                return Err(type_mismatch("tuple", value));
            };
            if element_values.len() != elements.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "tuple with declared element count",
                    found: "tuple with mismatched element count",
                }));
            }
            let mut out = Vec::new();
            for (elem_ty, val) in elements.iter().zip(element_values.iter()) {
                let mut sub = lower_flat_component_value_memfull(
                    engine, memory, realloc, encoding, component, local_types, elem_ty, val,
                    resources,
                )?;
                out.append(&mut sub);
            }
            Ok(out)
        }
        DefValType::Flags(labels) => {
            let label_strs = resolve_labels(component, labels)?;
            let borrowed: Vec<&str> = label_strs.iter().map(String::as_str).collect();
            Ok(wasmcm_canonical::flat_lower_flags(&borrowed, value)?)
        }
        DefValType::Enum(cases) => {
            let case_strs = resolve_labels(component, cases)?;
            let borrowed: Vec<&str> = case_strs.iter().map(String::as_str).collect();
            Ok(wasmcm_canonical::flat_lower_enum(&borrowed, value)?)
        }
        DefValType::List(elem_ty) => {
            // ADR-018 Option B: `Bytes` fast path (memfull dyn walker).
            if let ComponentValue::Bytes(bytes) = value {
                if !matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    return Err(type_mismatch("list", value));
                }
                let elem_align =
                    align_of_vt_local(component, local_types, elem_ty)?;
                #[allow(clippy::cast_possible_truncation)]
                let count = bytes.len() as u32;
                let ptr = if count == 0 {
                    0
                } else {
                    let ptr =
                        call_realloc_dyn(engine, realloc, elem_align, count)?;
                    engine
                        .memory_write(memory, u64::from(ptr), bytes)
                        .map_err(RuntimeError::Engine)?;
                    ptr
                };
                #[allow(clippy::cast_possible_wrap)]
                return Ok(vec![
                    CoreValue::I32(ptr as i32),
                    CoreValue::I32(count as i32),
                ]);
            }
            let ComponentValue::List(items) = value else {
                return Err(type_mismatch("list", value));
            };
            let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
            let elem_align = align_of_vt_local(component, local_types, elem_ty)?;
            #[allow(clippy::cast_possible_truncation)]
            let count = items.len() as u32;
            let ptr = if count == 0 {
                0
            } else {
                let total = elem_size
                    .checked_mul(count)
                    .ok_or_else(|| unsupported_overflow("list payload size"))?;
                let ptr = call_realloc_dyn(engine, realloc, elem_align, total)?;
                // ADR-018 MARSHAL-LIST-U8-BULK (Option A): retained
                // for producers that still hand us `List(Vec<U8>)`.
                if matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    let mut bytes = Vec::with_capacity(items.len());
                    for item in items {
                        let ComponentValue::U8(b) = item else {
                            return Err(type_mismatch("u8", item));
                        };
                        bytes.push(*b);
                    }
                    engine
                        .memory_write(memory, u64::from(ptr), &bytes)
                        .map_err(RuntimeError::Engine)?;
                } else {
                    for (i, item) in items.iter().enumerate() {
                        #[allow(clippy::cast_possible_truncation)]
                        let step = (i as u32)
                            .checked_mul(elem_size)
                            .ok_or_else(|| unsupported_overflow("list element step"))?;
                        let addr = ptr
                            .checked_add(step)
                            .ok_or_else(|| unsupported_overflow("list element address"))?;
                        store_value_at_dyn(
                            engine, component, local_types, elem_ty, item, memory, addr,
                            realloc, encoding, resources,
                        )?;
                    }
                }
                ptr
            };
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![
                CoreValue::I32(ptr as i32),
                CoreValue::I32(count as i32),
            ])
        }
        DefValType::Variant(cases) => lower_flat_variant_memfull(
            engine, memory, realloc, encoding, component, local_types, cases, value,
            resources,
        ),
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local(component, local_types, inner)?;
            let mut sub_err: Option<RuntimeError> = None;
            let out = wasmcm_canonical::flat_lower_option(
                &some_flat,
                value,
                |pv| match lower_flat_component_value_memfull(
                    engine, memory, realloc, encoding, component, local_types, inner, pv,
                    resources,
                ) {
                    Ok(v) => Ok(v),
                    Err(e) => {
                        sub_err = Some(e);
                        Err(CanonError::TypeMismatch {
                            expected: "runtime error smuggled",
                            found: "runtime error smuggled",
                        })
                    }
                },
            );
            if let Some(e) = sub_err {
                return Err(e);
            }
            Ok(out?)
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local(component, local_types, v)?),
            };
            let variant = wasmcm_canonical::result_to_variant(value)?;
            let cases_for_lower: [(&str, Option<&[CoreFlatType]>); 2] =
                [("ok", ok_flat.as_deref()), ("err", err_flat.as_deref())];
            let mut sub_err: Option<RuntimeError> = None;
            let out = wasmcm_canonical::flat_lower_variant(
                &cases_for_lower,
                &variant,
                |case_idx, pv| {
                    let payload_ty = if case_idx == 0 {
                        ok.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result ok payload declared",
                            found: "no ok type but ok arm carries a payload",
                        })?
                    } else {
                        err.as_deref().ok_or(CanonError::TypeMismatch {
                            expected: "result err payload declared",
                            found: "no err type but err arm carries a payload",
                        })?
                    };
                    match lower_flat_component_value_memfull(
                        engine, memory, realloc, encoding, component, local_types,
                        payload_ty, pv, resources,
                    ) {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            sub_err = Some(e);
                            Err(CanonError::TypeMismatch {
                                expected: "runtime error smuggled",
                                found: "runtime error smuggled",
                            })
                        }
                    }
                },
            );
            if let Some(e) = sub_err {
                return Err(e);
            }
            Ok(out?)
        }
        // Wall 15: memfull lower path — the wall-7 lift-to-lower
        // adapter's LOWER side. See [`ResourceCtx::wire_of_by_id`]
        // for why the wire carries the raw handle rather than the
        // rep.
        DefValType::Own(target) => {
            let ComponentValue::Own(handle) = value else {
                return Err(type_mismatch("own", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Own)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![CoreValue::I32(raw as i32)])
        }
        DefValType::Borrow(target) => {
            let ComponentValue::Borrow(handle) = value else {
                return Err(type_mismatch("borrow", value));
            };
            let id = resolve_resource_id_local(component, local_types, *target, resources)?;
            let raw = resources.wire_of_by_id(id, *handle, WireKind::Borrow)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(vec![CoreValue::I32(raw as i32)])
        }
        other => Err(RuntimeError::Unsupported(format!(
            "memory-mode lower: unsupported shape {}",
            def_kind_str(other)
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_flat_variant_memfull(
    engine: &dyn HostEngine,
    memory: MemoryHandle,
    realloc: FuncHandle,
    encoding: StringEncoding,
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    cases: &[VariantCase],
    value: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<CoreValue>, RuntimeError> {
    let case_flats = variant_case_flats_local(component, local_types, cases)?;
    let labels: Vec<String> = cases
        .iter()
        .map(|c| label_of(component, c.name).map(ToString::to_string))
        .collect::<Result<_, _>>()?;
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lower: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let mut sub_err: Option<RuntimeError> = None;
    let out = wasmcm_canonical::flat_lower_variant(
        &cases_for_lower,
        value,
        |case_idx, pv| {
            let payload_ty = cases[case_idx]
                .ty
                .as_ref()
                .expect("callback only fires when case has payload");
            match lower_flat_component_value_memfull(
                engine, memory, realloc, encoding, component, local_types, payload_ty, pv,
                resources,
            ) {
                Ok(v) => Ok(v),
                Err(e) => {
                    sub_err = Some(e);
                    Err(CanonError::TypeMismatch {
                        expected: "runtime error smuggled",
                        found: "runtime error smuggled",
                    })
                }
            }
        },
    );
    if let Some(e) = sub_err {
        return Err(e);
    }
    Ok(out?)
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
