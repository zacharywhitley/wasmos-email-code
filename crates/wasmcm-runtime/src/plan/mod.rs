//! M10 R3 marshal plan — precompiled per-binding lift / lower.
//!
//! # Why
//!
//! ADR-004 shipped the R1 generator with an honest flat-passthrough
//! adapter body and R2 wired the runtime cache + fallback + bench
//! harness. The R2 bench showed the generated-adapter path was slower
//! than the interpreter because the interpreter's per-call cost lives
//! *upstream* of the flat wire — inside
//! [`crate::marshal::lower_flat_value`] and [`crate::marshal::lift_flat_value`],
//! which walk the [`wasmcm_ir::FuncType`] recursively, hit
//! `types_by_idx` on every `TypeIdx` reference, and allocate a fresh
//! `Vec<CoreValue>` per call. The adapter body being a passthrough is
//! optimal for the covered arms — see [ADR-007] — but the runtime's
//! own marshaller was still paying interpreter cost.
//!
//! [ADR-007]: ../../../../docs/decisions/ADR-007-r3-call-in-shape.md
//!
//! This module is R3's answer. At bind time we walk the resolved
//! `FuncType` **once** and compile it into a [`MarshalPlan`] — an
//! ordered leaf-op sequence that the call-time hot path executes
//! iteratively: no recursion, no `TypeIdx` resolution, no label
//! resolution, no intermediate `Vec<CoreFlatType>` for the flat
//! sequence. When the plan is present the runtime uses it in place of
//! the interpreter walker; when it isn't (memory-mode, variant /
//! option / result payload arms, or an unresolved ref) the interpreter
//! path stays authoritative.
//!
//! # Covered surface at R3
//!
//! The R3 plan covers exactly the arms whose canonical-ABI flat form
//! is a bit-identical passthrough — i.e. the arms for which the
//! emitted adapter body is already optimal:
//!
//! - Scalars: `bool`, `s8..u64`, `f32`, `f64`, `char`.
//! - Aggregate: `record`, `tuple`, `flags`, `enum`.
//! - Resource handles: `own<T>`, `borrow<T>`.
//!
//! Every other arm — `string`, `list<T>`, `variant`, `option`,
//! `result`, `error-context`, deferred families — falls back to the
//! interpreter path. [`MarshalPlan::try_build`] returns `None` for
//! those shapes so the caller can pattern-match cleanly.
//!
//! # Wire contract
//!
//! - `lower_via_plan` takes an argument slice `&[ComponentValue]` and
//!   produces `Vec<Value>` in the exact flat sequence the adapter (or
//!   the core func) expects. It never touches guest memory (memory-mode
//!   shapes are rejected at plan-build time).
//! - `lift_via_plan` takes the flat `&[Value]` results and folds them
//!   back into a single [`ComponentValue`] matching the func's
//!   declared result type.
//!
//! # `no_std`
//!
//! Compiles under `#![no_std]` with `extern crate alloc`. Uses
//! `alloc::vec::Vec` and `alloc::string::String`; no `HashSet` (the
//! canon spec caps `flags` at 32 labels, so linear-scan lookup is
//! bounded per-call).

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use wasmcm_canonical::{
    align_up, alignment, flatten, flatten_variant, size_of, CoreFlatType, StringEncoding,
};
use wasmcm_host_api::{FuncHandle, HostEngine, MemoryHandle};
use wasmcm_ir::{
    Component, DefValType, FuncType, PrimValType, RecordField, ResourceId, ResourceType,
    TypeDef, TypeIdx, ValType, VariantCase,
};

use crate::{resolve_type_def, InstanceResources, RuntimeError, SUBRES_SYNTH_BASE};

// Only `resolve_type_def` is used from `crate::`; `ValType` /
// `DefValType` are re-exported through wasmcm_ir so the plan builder
// can pattern-match without pulling anything from the runtime's own
// module tree.

// Sibling submodules (extracted from this file across a series of
// mechanical splits; boundaries follow the `// ---` section headers
// in the source). `pub(crate) use` at the bottom of each block
// keeps every `crate::plan::foo` external reference resolvable
// without touching the call sites.
mod lower;
#[allow(unused_imports)]
pub(crate) use lower::{lower_via_plan, lower_via_plan_memfull};
mod lift;
#[allow(unused_imports)]
pub(crate) use lift::{lift_via_plan, lift_via_plan_memfull};
mod reverse;
#[allow(unused_imports)]
pub(crate) use reverse::{
    lift_params_via_plan, lift_params_via_plan_memfull, lower_result_via_plan,
    lower_result_via_plan_memfull,
};

#[cfg(test)]
mod tests;

/// R3-Lower G7 coverage extension (2026-08-13): resolve a `TypeIdx`
/// against the interface-local type-space override FIRST, then fall
/// back to the outer component's `types_by_idx`.
///
/// Mirrors [`crate::marshal::resolve_local_or_outer`]'s precedence.
/// See `docs/wasmcm-interpreter-replacement-plan.md` §5.5.3 for the
/// G7 rationale — pre-G7 interface-local aggregate Refs missed the
/// plan and every trampoline fell through to the interpreter.
///
/// Wall 27: pure metadata read; safe on the fast path.
fn resolve_ref_local_or_outer<'a>(
    component: &'a Component,
    local_types: Option<&'a [Option<TypeDef>]>,
    idx: TypeIdx,
) -> Option<&'a TypeDef> {
    if let Some(slots) = local_types {
        if let Some(Some(td)) = slots.get(idx.0 as usize) {
            return Some(td);
        }
    }
    resolve_type_def(component, idx)
}

/// R3-Lower G7 Phase 2 (2026-08-13): build-time [`ResourceId`]
/// resolution for an `own<T>` / `borrow<T>` leaf whose target
/// [`TypeIdx`] may address an interface-local slot.
///
/// Mirrors [`crate::marshal::resolve_resource_id_local`]'s precedence:
/// (1) local Defined body, (2) local→outer preimage (sentinel-aware
/// per M15.7g), (3) direct outer via `resources.resource_id`. Returns
/// `None` when nothing resolves — the caller refuses cleanly so the
/// interpreter takes over.
///
/// Wall 27: pure metadata read.
pub(super) fn resolve_local_own_borrow_id(
    local_types: Option<&[Option<TypeDef>]>,
    local_to_outer_res: Option<&[Option<TypeIdx>]>,
    resources: Option<&InstanceResources>,
    target: TypeIdx,
) -> Option<ResourceId> {
    if let Some(slots) = local_types {
        if let Some(Some(TypeDef::Resource(ResourceType::Defined(dr)))) =
            slots.get(target.0 as usize)
        {
            return Some(dr.id);
        }
    }
    if let Some(preimages) = local_to_outer_res {
        if let Some(Some(outer_idx)) = preimages.get(target.0 as usize) {
            if outer_idx.0 >= SUBRES_SYNTH_BASE {
                let slot = outer_idx.0 - SUBRES_SYNTH_BASE;
                return Some(ResourceId::new(u32::MAX, slot));
            }
            if let Some(res) = resources {
                if let Ok(id) = res.resource_id(*outer_idx) {
                    return Some(id);
                }
            }
        }
    }
    if let Some(res) = resources {
        if let Ok(id) = res.resource_id(target) {
            return Some(id);
        }
    }
    None
}

/// R4 dispatch context — supplied by the `memfull` mint site so
/// [`lift_params_via_plan_memfull`] / [`lower_result_via_plan_memfull`]
/// can resolve `list<u8>` / `string` / `list<T>` scalar leaf ops
/// against guest linear memory + `cabi_realloc` at call time.
///
/// Constructed once at trampoline-mint time and passed by value into
/// the helpers on every invocation (the fields are all `Copy`).
#[derive(Copy, Clone)]
pub(crate) struct MemfullCtx<'a> {
    /// Engine handle used for `memory_read` / `memory_write` and for
    /// `engine.call(realloc, …)` — same handle the trampoline body
    /// receives on `HostFuncCallbackExt`'s `&dyn HostEngine` slot.
    pub engine: &'a dyn HostEngine,
    /// Instance-scope memory the trampoline reads / writes.
    pub memory: MemoryHandle,
    /// Instance-scope `cabi_realloc` handle. Used by the lower-side
    /// leaves that allocate an output payload in guest memory.
    pub realloc: FuncHandle,
    /// The `canon lower`'s declared `(string-encoding …)` opt.
    /// Reserved for future R4.N leaves (e.g. `list<string>`) whose
    /// per-element loop needs to encode / decode a nested `string`
    /// at dispatch time; today's `LeafKind::String(_)` variant bakes
    /// the encoding into the leaf at plan-build time so this field
    /// goes unused for the R4.1 / R4.2 surface.
    #[allow(dead_code)]
    pub encoding: StringEncoding,
}

/// A single leaf operation on the lowering path.
///
/// The plan compiles a func type's argument tree into a linear list of
/// `LowerOp`s. The runtime executes them one after another, extracting
/// each leaf from the [`ComponentValue`] tree via the address chain
/// baked into the containing structural ops.
#[derive(Debug, Clone)]
pub(super) enum LeafKind {
    Bool,
    S8,
    U8,
    S16,
    U16,
    S32,
    U32,
    S64,
    U64,
    F32,
    F64,
    Char,
    /// Flags — labels resolved once at plan-build time. On lower we
    /// scan the value's set for each label to compute the packed
    /// discriminant. Flat width is one `i32` for 1..=32 labels (the
    /// only shape the canon spec supports today; 0-label flags are
    /// validator-rejected).
    Flags(Box<[String]>),
    /// Enum — case labels resolved once at plan-build time. On lower
    /// we linear-scan the label to compute the discriminant. Flat width
    /// is one `i32`.
    Enum(Box<[String]>),
    /// `own<T>` — the target resource typeidx. On lower we translate
    /// the [`wasmcm_canonical::ResourceHandle`] to its underlying rep
    /// via the [`ResourceCtx`]; on lift we mint a fresh handle in the
    /// same table.
    Own(TypeIdx),
    /// `borrow<T>` — see `Own`. Lift is unsupported at M6 and stays
    /// unsupported at R3 (per the parent interpreter path, which surfaces
    /// a clean `Unsupported`); the plan builder still accepts the arm on
    /// the lower side because guests routinely pass borrows into host
    /// callbacks.
    Borrow(TypeIdx),
    /// R3-Lower G7 Phase 2 (2026-08-13): `own<T>` leaf whose
    /// [`ResourceId`] has been pre-resolved at plan-build time from
    /// the interface-local type space via
    /// [`resolve_local_own_borrow_id`]. Executor uses
    /// [`ResourceCtx::wire_of_by_id_pub`] /
    /// [`ResourceCtx::adopt_wire_handle_by_id_pub`] — id-keyed,
    /// bypasses `type_idx_to_id` (which is outer-keyed only and would
    /// miss on interface-local `TypeIdx`s).
    OwnById(ResourceId),
    /// R3-Lower G7 Phase 2: `borrow<T>` sibling of [`Self::OwnById`].
    BorrowById(ResourceId),
    // -------- R4 memfull leaves (require a [`MemfullCtx`] at dispatch)
    /// R4.1 `list<u8>` — bulk-byte copy shape. Flat width = 2 slots
    /// (ptr, count). Lift reads `count` bytes from guest memory and
    /// produces [`ComponentValue::Bytes`] (per ADR-018 Option B —
    /// the codec-side hot path already produces `Bytes`, and lower
    /// accepts either `Bytes` or a `List` of `U8`). Lower calls
    /// `realloc(0, 0, 1, count)` then `memory_write` and emits
    /// `(ptr, count)`.
    ListU8,
    /// R4.1 (utf-8) / R4.2 (utf-16, latin1+utf16) `string`. Flat width
    /// = 2 slots (ptr, tagged). Lift reads the byte-derived range from
    /// guest memory and produces [`ComponentValue::Str`]; lower encodes
    /// per the surface's declared encoding, calls
    /// `realloc(0, 0, align, byte_len)` then `memory_write`, emits
    /// `(ptr, tagged)`.
    ///
    /// The declared encoding is baked into the leaf at plan-build time
    /// from the `canon lower` opts, so the executor never has to
    /// consult the surface-level opt bag at call time.
    String(StringEncoding),
    /// R4.2 `list<T>` for a trivially-copyable scalar `T` — bulk-copy
    /// shape. Flat width = 2 slots (ptr, count). Element buffer is
    /// bulk-copied in one `memory_read` (lift) or one `memory_write`
    /// after `realloc(0, 0, elem_align, count * elem_size)` (lower).
    ///
    /// Lift produces [`ComponentValue::List`] whose inner
    /// [`ComponentValue`] variants match `elem_prim`'s natural shape
    /// (`ComponentValue::U16` for `list<u16>` etc.). Lower accepts a
    /// `List` whose entries match; type mismatches surface as
    /// [`CanonError::TypeMismatch`] before the realloc fires.
    ///
    /// `elem_size` / `elem_align` are pre-computed at plan-build time
    /// via [`wasmcm_canonical::size_of`] /
    /// [`wasmcm_canonical::alignment`] so the executor pays no layout
    /// math per call.
    ListScalar {
        elem_prim: PrimValType,
        elem_size: u32,
        elem_align: u32,
    },
    /// R4.N Phase 2 (2026-08-14): `list<own<T>>` with the target
    /// resource's [`ResourceId`] baked at plan-build time (G7 Phase 2
    /// path). Flat width = 2 slots (ptr, count). The element buffer is
    /// `count` contiguous `i32` handle wires (4 bytes each, align 4);
    /// each element is remapped through
    /// [`ResourceCtx::wire_of_by_id_pub`] (lower) /
    /// [`ResourceCtx::adopt_wire_handle_by_id_pub`] (lift) so both
    /// STD-Canonical-ABI (handle-on-wire) and M6 (rep-on-wire) callers
    /// round-trip.
    ///
    /// Lift produces [`ComponentValue::List`] whose entries are
    /// [`ComponentValue::Own`] holding the adopted [`ResourceHandle`].
    /// Lower accepts a `List` whose entries are `ComponentValue::Own`.
    ///
    /// The G7 baked-ResourceId path is the only entry — the outer-only
    /// (no-`local_types`) plan build refuses `list<own<T>>` so the
    /// interpreter takes over. This matches the pre-Phase-2 semantics
    /// for `list<own<T>>` outside the trampoline path and mirrors how
    /// [`Self::OwnById`] restricts to `ctx.local_types.is_some()`.
    ListOwn {
        resource_id: ResourceId,
    },
    /// R4.N Phase 2b (2026-08-14): `list<borrow<T>>` sibling of
    /// [`Self::ListOwn`]. Same wire (`(ptr, count)` header + `count`
    /// contiguous 4-byte i32 handle slots), same G7 baked-ResourceId
    /// entry constraint. Semantic difference: NO ownership transfer.
    ///
    /// - Lower calls
    ///   [`ResourceCtx::wire_of_by_id_pub`]`(id, handle, WireKind::Borrow)`
    ///   per element. The `Borrow` `WireKind` routes through the
    ///   dialect-1 rep-on-wire path (mirroring
    ///   [`Self::BorrowById`]'s scalar arm) so the callee's
    ///   `TBorrow::lift(rep as usize)` reads the correct object; no
    ///   fresh handle is minted in the callee's table and no
    ///   ownership-transfer bookkeeping fires.
    /// - Lift calls
    ///   [`ResourceCtx::adopt_wire_handle_by_id_pub`] per element then
    ///   wraps as [`ComponentValue::Borrow`] (not `::Own`). The
    ///   underlying adopt is the same helper the `::ListOwn` lift
    ///   uses; the `Borrow` wrapper is what makes the host handler see
    ///   a temporary lease that expires on return (no release fires
    ///   from the plan — the `Borrow` `ComponentValue`'s lifetime is
    ///   the callback duration by construction).
    ///
    /// Fires the WebGPU `render-pipeline-descriptor.layouts:
    /// list<borrow<bind-group-layout>>` shape and
    /// `render-pass-encoder.execute-bundles: func(bundles:
    /// list<borrow<render-bundle>>)`; both were the highest-value R4.N
    /// residual on the WebGPU-heavy TVM lane after Phase 2 shipped.
    ListBorrow {
        resource_id: ResourceId,
    },
    /// R4.N Phase 3 (2026-08-27): `list<string>` — outer canonical
    /// header `[ptr, count]` (2 slots). The buffer at `ptr` is a
    /// packed sequence of per-element `[str_ptr, str_tagged]` i32
    /// pairs (8 bytes / element, align 4) — bit-identical to the
    /// wire layout the interpreter's `store_value_at_dyn` /
    /// `load_value_at_dyn` walkers would produce for
    /// `list<string>`.
    ///
    /// - Lift reads the outer `[ptr, count]` header, then reads
    ///   `count * 8` bytes at `ptr`, decodes each pair into a
    ///   `(str_ptr, str_tagged)` i32, then calls
    ///   `crate::marshal::load_string_dyn` per element to reconstruct
    ///   the [`ComponentValue::Str`] payload. Emits
    ///   [`ComponentValue::List`] of `ComponentValue::Str`.
    /// - Lower iterates the caller's `ComponentValue::List` entries,
    ///   calls [`crate::marshal::encode_string`] per element to build
    ///   the payload bytes + `tagged` word, allocates each payload via
    ///   `cabi_realloc(0, 0, align, payload_len)` (the payload's
    ///   canonical alignment is 1 for utf-8 / latin-1, 2 for
    ///   utf-16), memory-writes the payload, records the resulting
    ///   `(str_ptr, str_tagged)` into a running header buffer, then
    ///   `cabi_realloc(0, 0, 4, count * 8)` for the header, writes it,
    ///   emits the outer `[ptr, count]`.
    ///
    /// The declared encoding is baked at plan-build time (same
    /// discipline as [`Self::String`]) so the per-element loop
    /// never has to consult the surface's opt bag at call time.
    ListString(StringEncoding),
    /// R4.N Phase 4 (2026-08-27): `list<list<T>>` — nested-list
    /// shape covering the common batched cases: `list<list<u8>>`
    /// (batched byte buffers), `list<list<T>>` for scalar `T`
    /// (batched shape vectors etc.), and `list<list<string>>`.
    ///
    /// Wire discipline:
    /// - Outer flat: `[ptr, count]` (2 slots) — same as sibling list
    ///   variants.
    /// - Outer heap buffer at `ptr`: `count * 8` bytes at align 4.
    ///   Each 8-byte entry is a per-element `[inner_ptr, inner_second]`
    ///   i32 pair — bit-identical to what the `LeafKind::ListU8` /
    ///   `LeafKind::ListString` / `LeafKind::ListScalar` outer wire
    ///   emits at the top level.
    /// - Each `inner_ptr` addresses that element's own realloc'd
    ///   payload, sized per the inner leaf's convention:
    ///   `ListU8` → `count` bytes; `ListScalar` → `count * elem_size`
    ///   bytes at `elem_align`; `ListString` → `count * 8` bytes
    ///   header (mirroring the top-level `ListString`).
    ///
    /// The `inner` box is restricted at plan-build time to one of the
    /// three variants above; fully-recursive `list<list<list<_>>>`
    /// falls out to the interpreter until Phase 4b lands. Plan
    /// builder emits `Ok(false)` for the recursive case so the
    /// interpreter fallback fires.
    ListList {
        inner: alloc::boxed::Box<LeafKind>,
    },
    /// R4.N Phase 5a (2026-08-27): `list<record<T>>` where every
    /// field of `T` is a trivially-copyable scalar primitive.
    /// Wire = outer `[ptr, count]` header + `count * elem_size`
    /// contiguous element records laid out per canonical ABI
    /// (fields in declared order, each field aligned to its
    /// natural align, tail-padded to `elem_align`).
    ///
    /// Each `RecordFieldPlan` bakes the field's label (for
    /// name-match at encode time), offset within the element, and
    /// `PrimValType` (for encode/decode routing) at plan-build
    /// time — the executor does no layout math per call.
    ///
    /// Phase 5a scope: fields ∈ scalar prims only (bool, s8..s64,
    /// u8..u64, f32, f64, char). String / list / record / tuple /
    /// variant fields refuse cleanly at build time (Phase 5b+ will
    /// grow the coverage as callers appear).
    ListRecord {
        fields: alloc::boxed::Box<[RecordFieldPlan]>,
        elem_size: u32,
        elem_align: u32,
    },
    /// R4.N Phase 5b (2026-08-27): `list<tuple<T>>` where every
    /// element of `T` is a trivially-copyable scalar primitive.
    /// Positional sibling of [`Self::ListRecord`]: same wire
    /// (outer `[ptr, count]` header + `count * elem_size`
    /// contiguous element tuples laid out per canonical ABI —
    /// elements in declared order, each aligned to its natural
    /// align, tail-padded to `elem_align`), same executor
    /// discipline, only unnamed on the value side (encodes /
    /// decodes as [`wasmcm_canonical::ComponentValue::Tuple`]).
    ///
    /// Each [`TupleElementPlan`] bakes the element's offset and
    /// `PrimValType` at plan-build time — the executor pays no
    /// layout math per element. No `label` field (positional
    /// tuples have no per-element names).
    ///
    /// Phase 5b scope: elements ∈ scalar prims only. String /
    /// list / record / tuple / variant elements refuse cleanly
    /// at build time (future phases will grow the coverage).
    ListTuple {
        elements: alloc::boxed::Box<[TupleElementPlan]>,
        elem_size: u32,
        elem_align: u32,
    },
}

/// Per-field metadata for [`LeafKind::ListRecord`]. Baked at
/// plan-build time; the executor consumes it as a pre-computed
/// layout table.
#[derive(Debug, Clone)]
pub(super) struct RecordFieldPlan {
    pub(super) label: alloc::string::String,
    pub(super) offset: u32,
    pub(super) prim: PrimValType,
}

/// Per-element metadata for [`LeafKind::ListTuple`]. Positional
/// sibling of [`RecordFieldPlan`] — no `label` field (tuples
/// have no per-element names). Baked at plan-build time.
#[derive(Debug, Clone)]
pub(super) struct TupleElementPlan {
    pub(super) offset: u32,
    pub(super) prim: PrimValType,
}

/// One case's plan-time metadata inside a [`PlanOp::Variant`] frame.
///
/// All three subfields are precomputed at bind time:
///
/// - `label` — the case's declared name, interned once (avoids the
///   interpreter's per-call `resolve_labels` walk).
/// - `payload_flats` — the case's own flat-type sequence. Drives
///   [`wasmcm_canonical::coerce_lift`] / [`wasmcm_canonical::coerce_lower`]
///   per slot against the joined type at the same position.
/// - `payload_ops` — the nested plan for the payload's structural
///   shape. `None` for payload-less cases (e.g. `variant.none`).
#[derive(Debug, Clone)]
pub(super) struct VariantCasePlan {
    pub(super) label: String,
    pub(super) payload_flats: Box<[CoreFlatType]>,
    pub(super) payload_ops: Option<Box<[PlanOp]>>,
}

/// Which caller-visible shape a [`PlanOp::Variant`] frame despecialises
/// out of.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum VariantShape {
    /// A `variant` declared in the component type table — the
    /// caller / callee see [`ComponentValue::Variant`] directly.
    Variant,
    /// An `option<T>` — despecialises to `variant { none, some(T) }`.
    /// The lift path re-wraps as [`ComponentValue::Option`]; the
    /// lower path unwraps it back into a synthesised
    /// [`ComponentValue::Variant`] for dispatch.
    Option,
    /// A `result<T, E>` — despecialises to
    /// `variant { ok(T)?, err(E)? }`.
    Result,
}

/// One tree-shaped structural entry in the plan's op sequence.
///
/// `Leaf` is a primitive read/write; the two `Enter*` variants open
/// an aggregate frame the runtime walks until it sees the matching
/// `Leave`. Record frames carry their declared field labels so the
/// lift path can emit a `ComponentValue::Record` with the correct
/// names in one pass — no post-lift `apply_result_labels` walk.
///
/// [`PlanOp::Variant`] is *self-contained*: it does not use the
/// `Enter/Leave` bracketing because the join-slot layout makes the
/// consumed / produced flat width dependent on the *joined* form,
/// not on individual case ops. Each variant frame carries its cases'
/// full plan-time metadata inline and dispatches on the discriminant
/// at execution time.
#[derive(Debug, Clone)]
pub(super) enum PlanOp {
    Leaf(LeafKind),
    /// Enter a `record` — the next N ops are its fields, in
    /// declaration order. `labels[i]` is the label for field `i`;
    /// interned once at plan-build time.
    EnterRecord { labels: Box<[String]> },
    /// Enter a `tuple` — the next `element_count` ops are its
    /// elements, in declaration order.
    EnterTuple { element_count: usize },
    /// Leave the current aggregate frame. Balanced with `EnterRecord`
    /// / `EnterTuple` at plan-build time.
    Leave,
    /// A `variant` / `option` / `result` frame. The M10 R3.1
    /// join-of-payloads path. Consumes / produces
    /// `joined_flats.len()` flat slots — one discriminant plus the
    /// joined payload region. Each case's slot-by-slot coercion runs
    /// through [`wasmcm_canonical::coerce_lift`] /
    /// [`wasmcm_canonical::coerce_lower`] against the precomputed
    /// `payload_flats`, matching
    /// [`wasmcm_canonical::flat_lift_variant`] /
    /// [`wasmcm_canonical::flat_lower_variant`] at the bit level.
    Variant {
        cases: Box<[VariantCasePlan]>,
        joined_flats: Box<[CoreFlatType]>,
        shape: VariantShape,
    },
}

/// A compiled per-func marshal plan.
///
/// Built at bind time by [`Self::try_build`] from a resolved
/// [`FuncType`]. Executed on the hot path by [`lower_via_plan`] /
/// [`lift_via_plan`].
#[derive(Debug, Clone)]
pub(crate) struct MarshalPlan {
    /// One structural op sequence per param — kept partitioned so the
    /// runtime can zip against `&[ComponentValue]` without a separate
    /// arg-boundary marker in the op stream.
    pub(super) params: Vec<Vec<PlanOp>>,
    /// Op sequence for the (single) result, or `None` if the func
    /// returns no result. Same shape as `params`.
    pub(super) result: Option<Vec<PlanOp>>,
    /// Pre-computed flat width of all params combined — sized
    /// `Vec<Value>` at call time in one allocation.
    pub(super) params_flat_width: usize,
    /// Pre-computed flat width of the result, if any.
    pub(super) result_flat_width: usize,
    /// R4: `true` when at least one leaf op in the plan is a memfull
    /// shape (`ListU8`, `String(_)`, `ListScalar { … }`) that requires
    /// a [`MemfullCtx`] to execute. Plans built by [`Self::try_build`]
    /// always set this to `false` — that entry point rejects
    /// memory-mode arms and returns `None` instead. Plans built by
    /// [`Self::try_build_memfull`] set it based on whether any
    /// memfull leaf was accepted.
    pub(super) requires_memory: bool,
}

impl MarshalPlan {
    /// Attempt to build a plan for this func type against the outer
    /// component's type space only. Returns `None` when the shape is
    /// outside the R3 covered surface.
    ///
    /// Backward-compat wrapper — trampoline callers SHOULD prefer
    /// [`Self::try_build_with_local`] to pick up G7's interface-local
    /// Ref resolution, and [`Self::try_build_memfull_with_local`] to
    /// additionally accept R4 memfull leaves.
    pub(crate) fn try_build(
        component: &Component,
        func_ty: &FuncType,
    ) -> Result<Option<Self>, RuntimeError> {
        Self::try_build_with_ctx(component, func_ty, BuildCtx::empty())
    }

    /// R3-Lower G7 (2026-08-13): build against the interface-local type
    /// space FIRST, falling back to the outer `component.types_by_idx`
    /// when a Ref misses locally. Memfree-only — call
    /// [`Self::try_build_memfull_with_local`] to also accept R4 memfull
    /// leaves.
    ///
    /// See `docs/wasmcm-interpreter-replacement-plan.md` §5.5.3 for
    /// the coverage rationale.
    pub(crate) fn try_build_with_local(
        component: &Component,
        func_ty: &FuncType,
        local_types: Option<&[Option<TypeDef>]>,
        local_to_outer_res: Option<&[Option<TypeIdx>]>,
        resources: Option<&InstanceResources>,
    ) -> Result<Option<Self>, RuntimeError> {
        Self::try_build_with_ctx(
            component,
            func_ty,
            BuildCtx {
                local_types,
                local_to_outer_res,
                resources,
                allow_memfull: None,
            },
        )
    }

    /// R4 (2026-08-13) memfull-aware plan build. Accepts every shape
    /// [`Self::try_build`] accepts PLUS the R4.1 / R4.2 memory-mode
    /// leaves (`list<u8>` / `string` / `list<T>` scalar).
    ///
    /// Backward-compat wrapper — trampoline callers SHOULD prefer
    /// [`Self::try_build_memfull_with_local`] to also pick up G7's
    /// interface-local Ref resolution.
    #[allow(dead_code)]
    pub(crate) fn try_build_memfull(
        component: &Component,
        func_ty: &FuncType,
        encoding: StringEncoding,
    ) -> Result<Option<Self>, RuntimeError> {
        Self::try_build_with_ctx(
            component,
            func_ty,
            BuildCtx {
                local_types: None,
                local_to_outer_res: None,
                resources: None,
                allow_memfull: Some(encoding),
            },
        )
    }

    /// R4 + G7 combined (2026-08-13): interface-local Ref resolution +
    /// baked ResourceId for local own/borrow + accept memfull leaves
    /// (list<u8>/string/list<T> scalar). This is the API the memfull
    /// trampoline mint (`mint_host_callback_handle_memfull`) uses to
    /// widen coverage on both axes at once.
    pub(crate) fn try_build_memfull_with_local(
        component: &Component,
        func_ty: &FuncType,
        encoding: StringEncoding,
        local_types: Option<&[Option<TypeDef>]>,
        local_to_outer_res: Option<&[Option<TypeIdx>]>,
        resources: Option<&InstanceResources>,
    ) -> Result<Option<Self>, RuntimeError> {
        Self::try_build_with_ctx(
            component,
            func_ty,
            BuildCtx {
                local_types,
                local_to_outer_res,
                resources,
                allow_memfull: Some(encoding),
            },
        )
    }

    fn try_build_with_ctx(
        component: &Component,
        func_ty: &FuncType,
        ctx: BuildCtx<'_>,
    ) -> Result<Option<Self>, RuntimeError> {
        if func_ty.is_async {
            return Ok(None);
        }
        let mut params = Vec::with_capacity(func_ty.params.len());
        let mut params_flat_width = 0usize;
        let mut requires_memory = false;
        for (_, vt) in &func_ty.params {
            let Some(ops) = try_build_val_ops(component, vt, ctx)? else {
                return Ok(None);
            };
            params_flat_width = params_flat_width.saturating_add(count_flat_slots(&ops));
            requires_memory |= ops_require_memory(&ops);
            params.push(ops);
        }
        let (result, result_flat_width) = match &func_ty.result {
            None => (None, 0usize),
            Some(vt) => {
                let Some(ops) = try_build_val_ops(component, vt, ctx)? else {
                    return Ok(None);
                };
                let w = count_flat_slots(&ops);
                requires_memory |= ops_require_memory(&ops);
                (Some(ops), w)
            }
        };
        Ok(Some(Self {
            params,
            result,
            params_flat_width,
            result_flat_width,
            requires_memory,
        }))
    }

    /// R4: `true` when at least one leaf op in this plan requires a
    /// [`MemfullCtx`] to execute. See the field docstring for the
    /// contract; see the module docstring's "R4 memfull covered
    /// surface" for the surface `try_build_memfull` opens.
    pub(crate) const fn requires_memory(&self) -> bool {
        self.requires_memory
    }

    /// The compiled flat-param width. Used by the R3 dispatch to size
    /// the outgoing `Vec<Value>` in one allocation.
    #[allow(dead_code)]
    pub(crate) const fn params_flat_width(&self) -> usize {
        self.params_flat_width
    }

    /// The compiled flat-result width.
    #[allow(dead_code)]
    pub(crate) const fn result_flat_width(&self) -> usize {
        self.result_flat_width
    }
}

/// R4 + G7 combined build-time context bundle. Threaded through every
/// helper so the plan builder can (a) resolve interface-local Refs
/// (G7), (b) pre-compute [`ResourceId`]s for own/borrow leaves
/// addressing local slots (G7 Phase 2), and (c) accept R4 memfull
/// leaves when `allow_memfull` is `Some(encoding)`.
///
/// Fields are `Option<&_>` so the export path (or memfree-only
/// callers) can pass `None`/`None` and inherit the pre-G7 / pre-R4
/// outer-only-memfree-only semantics.
#[derive(Copy, Clone)]
pub(super) struct BuildCtx<'a> {
    local_types: Option<&'a [Option<TypeDef>]>,
    local_to_outer_res: Option<&'a [Option<TypeIdx>]>,
    resources: Option<&'a InstanceResources>,
    /// R4: `Some(encoding)` opts memfull leaves in; `None` keeps the
    /// pre-R4 memfree-only surface.
    allow_memfull: Option<StringEncoding>,
}

impl<'a> BuildCtx<'a> {
    const fn empty() -> Self {
        Self {
            local_types: None,
            local_to_outer_res: None,
            resources: None,
            allow_memfull: None,
        }
    }
}

/// Try to compile ops for one [`ValType`]. Returns `Ok(None)` if the
/// shape falls outside the covered surface.
fn try_build_val_ops(
    component: &Component,
    vt: &ValType,
    ctx: BuildCtx<'_>,
) -> Result<Option<Vec<PlanOp>>, RuntimeError> {
    let mut out = Vec::new();
    if !push_val_ops(component, vt, ctx, &mut out)? {
        return Ok(None);
    }
    Ok(Some(out))
}

fn push_val_ops(
    component: &Component,
    vt: &ValType,
    ctx: BuildCtx<'_>,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    match vt {
        ValType::Prim(p) => Ok(push_prim_op(*p, ctx, out)),
        ValType::Ref(idx) => {
            let td = resolve_ref_local_or_outer(component, ctx.local_types, *idx)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "plan builder: type index {} outside the type space \
                         (local_types={} slots{})",
                        idx.0,
                        ctx.local_types.map_or(0, <[Option<TypeDef>]>::len),
                        if ctx.local_types.is_some() {
                            " searched"
                        } else {
                            " unavailable"
                        }
                    ))
                })?;
            let wasmcm_ir::TypeDef::Defined(dvt) = td else {
                return Ok(false);
            };
            push_def_ops(component, dvt, ctx, out)
        }
    }
}

fn push_prim_op(
    p: PrimValType,
    ctx: BuildCtx<'_>,
    out: &mut Vec<PlanOp>,
) -> bool {
    let leaf = match p {
        PrimValType::Bool => LeafKind::Bool,
        PrimValType::S8 => LeafKind::S8,
        PrimValType::U8 => LeafKind::U8,
        PrimValType::S16 => LeafKind::S16,
        PrimValType::U16 => LeafKind::U16,
        PrimValType::S32 => LeafKind::S32,
        PrimValType::U32 => LeafKind::U32,
        PrimValType::S64 => LeafKind::S64,
        PrimValType::U64 => LeafKind::U64,
        PrimValType::F32 => LeafKind::F32,
        PrimValType::F64 => LeafKind::F64,
        PrimValType::Char => LeafKind::Char,
        // R4: `string` accepted when the caller opts into memfull;
        // interpreter fallback otherwise.
        PrimValType::String => match ctx.allow_memfull {
            Some(enc) => LeafKind::String(enc),
            None => return false,
        },
        PrimValType::ErrorContext => return false,
    };
    out.push(PlanOp::Leaf(leaf));
    true
}

fn push_def_ops(
    component: &Component,
    dvt: &DefValType,
    ctx: BuildCtx<'_>,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    match dvt {
        DefValType::Prim(p) => Ok(push_prim_op(*p, ctx, out)),
        DefValType::Record(fields) => push_record_ops(component, fields, ctx, out),
        DefValType::Tuple(elements) => push_tuple_ops(component, elements, ctx, out),
        DefValType::Flags(labels) => {
            let mut resolved = Vec::with_capacity(labels.len());
            for id in labels {
                let s = component.strings.get(*id).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan: string table missing an interned flag label".into(),
                    )
                })?;
                resolved.push(s.to_string());
            }
            out.push(PlanOp::Leaf(LeafKind::Flags(resolved.into_boxed_slice())));
            Ok(true)
        }
        DefValType::Enum(cases) => {
            let mut resolved = Vec::with_capacity(cases.len());
            for id in cases {
                let s = component.strings.get(*id).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan: string table missing an interned enum case label".into(),
                    )
                })?;
                resolved.push(s.to_string());
            }
            out.push(PlanOp::Leaf(LeafKind::Enum(resolved.into_boxed_slice())));
            Ok(true)
        }
        DefValType::Own(target) => {
            // R3-Lower G7 Phase 2 (2026-08-13): when `local_types` is
            // supplied, the target `TypeIdx` may address the
            // interface's local slot — the outer-keyed executor path
            // would trap. Resolve the ResourceId at build time and
            // emit `LeafKind::OwnById` (id-keyed executor path).
            // Export path keeps the pre-G7 outer-TypeIdx leaf.
            if ctx.local_types.is_some() {
                match resolve_local_own_borrow_id(
                    ctx.local_types,
                    ctx.local_to_outer_res,
                    ctx.resources,
                    *target,
                ) {
                    Some(id) => {
                        out.push(PlanOp::Leaf(LeafKind::OwnById(id)));
                        Ok(true)
                    }
                    None => Ok(false),
                }
            } else {
                out.push(PlanOp::Leaf(LeafKind::Own(*target)));
                Ok(true)
            }
        }
        DefValType::Borrow(target) => {
            // R3-Lower G7 Phase 2: symmetric with the `Own` arm.
            if ctx.local_types.is_some() {
                match resolve_local_own_borrow_id(
                    ctx.local_types,
                    ctx.local_to_outer_res,
                    ctx.resources,
                    *target,
                ) {
                    Some(id) => {
                        out.push(PlanOp::Leaf(LeafKind::BorrowById(id)));
                        Ok(true)
                    }
                    None => Ok(false),
                }
            } else {
                out.push(PlanOp::Leaf(LeafKind::Borrow(*target)));
                Ok(true)
            }
        }
        // M10 R3.1: variant / option / result now build to a
        // `PlanOp::Variant` frame; the case-flats and joined types
        // are resolved once here at bind time so the executor only
        // pays for discriminant dispatch + per-slot coercion at
        // call time.
        DefValType::Variant(cases) => {
            push_variant_ops(component, cases, VariantShape::Variant, ctx, out)
        }
        DefValType::Option(inner) => push_option_ops(component, inner, ctx, out),
        DefValType::Result { ok, err } => push_result_ops(
            component,
            ok.as_deref(),
            err.as_deref(),
            ctx,
            out,
        ),
        // R4: `list<T>` handled via `push_list_ops` when the caller
        // opts into memfull. Elements outside the trivially-copyable
        // scalar surface still refuse; per-element aggregate loops
        // stay scoped for a later R4.N landing.
        DefValType::List(elem) => match ctx.allow_memfull {
            Some(_) => push_list_ops(component, elem, ctx, out),
            None => Ok(false),
        },
        // Deferred families — plan refuses so the interpreter takes
        // over.
        DefValType::Stream(_)
        | DefValType::Future(_)
        | DefValType::Map { .. }
        | DefValType::FixedLengthList { .. }
        | DefValType::ErrorContext => Ok(false),
    }
}

/// Build a single R4 `LeafKind::ListU8` / `LeafKind::ListScalar` /
/// `LeafKind::ListOwn` / `LeafKind::ListBorrow` op for a `list<T>`
/// whose element `T` is a trivially-copyable scalar primitive OR
/// (R4.N Phase 2 / 2b) an `own<Resource>` / `borrow<Resource>` whose
/// id resolves via the G7 baked-ResourceId path. Elements carrying
/// out-of-line data (`list<string>` / `list<list<_>>` / lists of
/// aggregates) surface as `Ok(false)` so the caller falls back to
/// the interpreter path — the per-element marshal loop for those
/// shapes is a separate R4.N landing (Phase 3+).
pub(super) fn push_list_ops(
    component: &Component,
    elem_ty: &ValType,
    ctx: BuildCtx<'_>,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    // R4.N Phase 2 (2026-08-14): `list<own<T>>` is not a scalar-prim
    // list — the element is a `DefValType::Own(target)` Ref. R4.N
    // Phase 2b (2026-08-14) adds the sibling `list<borrow<T>>` shape
    // for the same reason. Detect BOTH shapes BEFORE the scalar-prim
    // classification below so the per-element handle-remap loop takes
    // the plan fast path (`LeafKind::ListOwn { resource_id }` /
    // `LeafKind::ListBorrow { resource_id }`) instead of falling
    // through to the interpreter. Only fires under the G7
    // baked-ResourceId path (`ctx.local_types.is_some()`) — the
    // outer-only build lacks the `resolve_local_own_borrow_id` inputs
    // and refuses cleanly so the interpreter takes over. Mirrors the
    // per-target vs by-id dichotomy in `push_def_ops` for the bare
    // `Own` / `Borrow` leaves.
    if ctx.local_types.is_some() {
        if let ValType::Ref(idx) = elem_ty {
            if let Some(td) = resolve_ref_local_or_outer(component, ctx.local_types, *idx) {
                match td {
                    wasmcm_ir::TypeDef::Defined(DefValType::Own(target)) => {
                        return match resolve_local_own_borrow_id(
                            ctx.local_types,
                            ctx.local_to_outer_res,
                            ctx.resources,
                            *target,
                        ) {
                            Some(id) => {
                                out.push(PlanOp::Leaf(LeafKind::ListOwn { resource_id: id }));
                                Ok(true)
                            }
                            None => Ok(false),
                        };
                    }
                    wasmcm_ir::TypeDef::Defined(DefValType::Borrow(target)) => {
                        return match resolve_local_own_borrow_id(
                            ctx.local_types,
                            ctx.local_to_outer_res,
                            ctx.resources,
                            *target,
                        ) {
                            Some(id) => {
                                out.push(PlanOp::Leaf(LeafKind::ListBorrow {
                                    resource_id: id,
                                }));
                                Ok(true)
                            }
                            None => Ok(false),
                        };
                    }
                    _ => {}
                }
            }
        }
    }
    // R4.N Phase 5a (2026-08-27): `list<record<{scalar fields}>>` —
    // batched scalar-field structs. Element `T` must be a record
    // whose fields are ALL trivially-copyable scalar prims (bool,
    // integer, float, char); string / list / aggregate fields
    // refuse cleanly so the interpreter takes over (Phase 5b+
    // territory). Field labels + offsets + prims baked at build
    // time so the executor pays no layout math per element.
    if let ValType::Ref(idx) = elem_ty {
        if let Some(td) = resolve_ref_local_or_outer(component, ctx.local_types, *idx) {
            if let wasmcm_ir::TypeDef::Defined(DefValType::Record(fields)) = td {
                let mut elem_align: u32 = 1;
                let mut cursor: u32 = 0;
                let mut field_plans: Vec<RecordFieldPlan> = Vec::with_capacity(fields.len());
                let mut refuse = false;
                for f in fields.iter() {
                    let ValType::Prim(prim) = &f.ty else {
                        refuse = true;
                        break;
                    };
                    if matches!(prim, PrimValType::String | PrimValType::ErrorContext) {
                        refuse = true;
                        break;
                    }
                    let field_align = alignment(prim);
                    let field_size = size_of(prim);
                    if field_align > elem_align {
                        elem_align = field_align;
                    }
                    cursor = align_up(cursor, field_align);
                    let label = component
                        .strings
                        .get(f.name)
                        .ok_or_else(|| {
                            RuntimeError::Unsupported(
                                "plan: string table missing an interned record field label"
                                    .into(),
                            )
                        })?
                        .to_string();
                    field_plans.push(RecordFieldPlan {
                        label,
                        offset: cursor,
                        prim: *prim,
                    });
                    cursor = cursor.saturating_add(field_size);
                }
                if !refuse && !field_plans.is_empty() {
                    let elem_size = align_up(cursor, elem_align);
                    out.push(PlanOp::Leaf(LeafKind::ListRecord {
                        fields: field_plans.into_boxed_slice(),
                        elem_size,
                        elem_align,
                    }));
                    return Ok(true);
                }
                // Non-scalar field or empty-record shape → fall
                // through to the interpreter.
                if refuse {
                    return Ok(false);
                }
            }
        }
    }
    // R4.N Phase 5b (2026-08-27): `list<tuple<{scalar elements}>>` —
    // positional sibling of Phase 5a. Element `T` must be a tuple
    // whose elements are ALL trivially-copyable scalar prims; string
    // / list / aggregate elements refuse cleanly so the interpreter
    // takes over. Element offsets + prims baked at build time so the
    // executor pays no layout math per element.
    if let ValType::Ref(idx) = elem_ty {
        if let Some(td) = resolve_ref_local_or_outer(component, ctx.local_types, *idx) {
            if let wasmcm_ir::TypeDef::Defined(DefValType::Tuple(elements)) = td {
                let mut elem_align: u32 = 1;
                let mut cursor: u32 = 0;
                let mut element_plans: Vec<TupleElementPlan> =
                    Vec::with_capacity(elements.len());
                let mut refuse = false;
                for e in elements.iter() {
                    let ValType::Prim(prim) = e else {
                        refuse = true;
                        break;
                    };
                    if matches!(prim, PrimValType::String | PrimValType::ErrorContext) {
                        refuse = true;
                        break;
                    }
                    let e_align = alignment(prim);
                    let e_size = size_of(prim);
                    if e_align > elem_align {
                        elem_align = e_align;
                    }
                    cursor = align_up(cursor, e_align);
                    element_plans.push(TupleElementPlan {
                        offset: cursor,
                        prim: *prim,
                    });
                    cursor = cursor.saturating_add(e_size);
                }
                if !refuse && !element_plans.is_empty() {
                    let elem_size = align_up(cursor, elem_align);
                    out.push(PlanOp::Leaf(LeafKind::ListTuple {
                        elements: element_plans.into_boxed_slice(),
                        elem_size,
                        elem_align,
                    }));
                    return Ok(true);
                }
                if refuse {
                    return Ok(false);
                }
            }
        }
    }
    // R4.N Phase 4 (2026-08-27): `list<list<T>>` — before the
    // scalar-prim classification refuses non-prim inner types,
    // detect the nested-list shape. Recursively build a sub-plan
    // for the inner `list<T'>`, extract its resulting single
    // memfull-list Leaf, and wrap it in `LeafKind::ListList { inner }`.
    //
    // Phase 4a landed the base shapes: inner ∈ {ListU8, ListScalar,
    // ListString}. Phase 4b (2026-08-27) promotes the guard to ALSO
    // accept `ListList` as inner — the encode / decode helpers in
    // lower.rs / lift.rs recurse into themselves, so
    // `list<list<list<_>>>` and deeper nesting land through the same
    // `LeafKind::ListList { inner: Box<ListList { ... }> }` chain.
    // Aggregate-element inners (list<record<_>>, list<own<T>>
    // nested inside a list, etc.) still refuse cleanly — those are
    // Phase 5's territory.
    if let ValType::Ref(idx) = elem_ty {
        if let Some(td) = resolve_ref_local_or_outer(component, ctx.local_types, *idx) {
            if let wasmcm_ir::TypeDef::Defined(DefValType::List(inner_ty)) = td {
                let mut sub: Vec<PlanOp> = Vec::new();
                if !push_list_ops(component, inner_ty, ctx, &mut sub)? {
                    return Ok(false);
                }
                if sub.len() != 1 {
                    return Ok(false);
                }
                let inner_leaf = match sub.into_iter().next().unwrap() {
                    PlanOp::Leaf(k) => k,
                    _ => return Ok(false),
                };
                if !matches!(
                    &inner_leaf,
                    LeafKind::ListU8
                        | LeafKind::ListScalar { .. }
                        | LeafKind::ListString(_)
                        | LeafKind::ListList { .. }
                ) {
                    return Ok(false);
                }
                out.push(PlanOp::Leaf(LeafKind::ListList {
                    inner: alloc::boxed::Box::new(inner_leaf),
                }));
                return Ok(true);
            }
        }
    }
    let elem_prim = match elem_ty {
        ValType::Prim(p) => *p,
        ValType::Ref(idx) => {
            let td = resolve_ref_local_or_outer(component, ctx.local_types, *idx)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "plan builder: list element type index {} outside the type space",
                        idx.0
                    ))
                })?;
            let wasmcm_ir::TypeDef::Defined(dvt) = td else {
                return Ok(false);
            };
            match dvt {
                DefValType::Prim(p) => *p,
                _ => return Ok(false),
            }
        }
    };
    // R4.1 `list<u8>` fast path — same wire as R4.2 `list<T>` scalar
    // but the lift arm emits `ComponentValue::Bytes` (ADR-018 Option
    // B) rather than `List<U8>`. Keep the arms separate at the leaf
    // level so the dispatcher never has to re-check `elem_prim`.
    if matches!(elem_prim, PrimValType::U8) {
        out.push(PlanOp::Leaf(LeafKind::ListU8));
        return Ok(true);
    }
    // R4.N Phase 3 (2026-08-27) `list<string>` — same shape as
    // `LeafKind::String` but repeated `count` times behind an outer
    // `[ptr, count]` header. Only reachable when the caller opts into
    // memfull; the outer-only / memfree build still surfaces
    // `Ok(false)` so the interpreter fallback fires for `list<string>`
    // signatures that never opted in.
    if matches!(elem_prim, PrimValType::String) {
        return match ctx.allow_memfull {
            Some(enc) => {
                out.push(PlanOp::Leaf(LeafKind::ListString(enc)));
                Ok(true)
            }
            None => Ok(false),
        };
    }
    // Error-context isn't trivially-copyable — refuse up front.
    if matches!(elem_prim, PrimValType::ErrorContext) {
        return Ok(false);
    }
    let elem_size = size_of(&elem_prim);
    let elem_align = alignment(&elem_prim);
    out.push(PlanOp::Leaf(LeafKind::ListScalar {
        elem_prim,
        elem_size,
        elem_align,
    }));
    Ok(true)
}

/// R4: `true` when any leaf in `ops` (recursively through Enter/Leave
/// frames + variant payloads) is a memfull kind that needs a
/// [`MemfullCtx`] to execute.
fn ops_require_memory(ops: &[PlanOp]) -> bool {
    for op in ops {
        match op {
            PlanOp::Leaf(k) => match k {
                LeafKind::ListU8
                | LeafKind::String(_)
                | LeafKind::ListScalar { .. }
                | LeafKind::ListOwn { .. }
                | LeafKind::ListBorrow { .. }
                | LeafKind::ListString(_)
                | LeafKind::ListList { .. }
                | LeafKind::ListRecord { .. }
                | LeafKind::ListTuple { .. } => return true,
                _ => {}
            },
            PlanOp::Variant { cases, .. } => {
                for c in cases.iter() {
                    if let Some(payload_ops) = c.payload_ops.as_deref() {
                        if ops_require_memory(payload_ops) {
                            return true;
                        }
                    }
                }
            }
            PlanOp::EnterRecord { .. }
            | PlanOp::EnterTuple { .. }
            | PlanOp::Leave => {}
        }
    }
    false
}

/// Build a [`PlanOp::Variant`] for a named `variant` from the
/// component's type table. Any case whose payload the R3 plan can't
/// cover (e.g. a `string` payload inside a variant case) surfaces as
/// `Ok(false)` — the parent then rewinds via the same channel and
/// the interpreter takes over.
fn push_variant_ops(
    component: &Component,
    cases: &[VariantCase],
    shape: VariantShape,
    ctx: BuildCtx<'_>,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    let mut case_plans: Vec<VariantCasePlan> = Vec::with_capacity(cases.len());
    let mut case_flats_owned: Vec<Option<Vec<CoreFlatType>>> = Vec::with_capacity(cases.len());
    for c in cases {
        let label = component
            .strings
            .get(c.name)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan: string table missing an interned variant case label".into(),
                )
            })?
            .to_string();
        let (payload_ops, payload_flats) = match &c.ty {
            None => (None, Vec::new()),
            Some(vt) => {
                // R4.N Phase 1 (2026-08-13): propagate the full ctx
                // (including `allow_memfull`) into variant payloads so
                // `result<list<u8>, string>` / `option<list<u8>>` /
                // `variant { a(string), b(u32) }` etc. build to a plan
                // when the caller opts into memfull. The prior "R4.N
                // holdout" refusal over-scoped the blocker:
                // `lower_variant` / `lift_variant` already thread
                // `mem_ctx` into `lower_one` / `lift_one`, so a memfull
                // leaf inside a variant case flattens to its
                // (ptr, count) pair and rides the joined-flats
                // coercion unchanged (both slots are I32; the join may
                // widen to I64 in one case-arm slot, but `coerce_lift`
                // / `coerce_lower` preserve the low 32 bits on the
                // round trip for the same-discriminant case that reads
                // them back). local_types stays threaded through `ctx`
                // so interface-local Refs inside payloads still
                // resolve (G7 preservation).
                let Some(ops) = try_build_val_ops(component, vt, ctx)? else {
                    return Ok(false);
                };
                let flats = flatten_vt_local(component, vt, ctx.local_types)?;
                (Some(ops.into_boxed_slice()), flats)
            }
        };
        case_flats_owned.push(if payload_ops.is_some() {
            Some(payload_flats.clone())
        } else {
            None
        });
        case_plans.push(VariantCasePlan {
            label,
            payload_flats: payload_flats.into_boxed_slice(),
            payload_ops,
        });
    }
    let borrowed: Vec<Option<&[CoreFlatType]>> =
        case_flats_owned.iter().map(|o| o.as_deref()).collect();
    let joined_flats = flatten_variant(&borrowed);
    out.push(PlanOp::Variant {
        cases: case_plans.into_boxed_slice(),
        joined_flats: joined_flats.into_boxed_slice(),
        shape,
    });
    Ok(true)
}

/// Build a [`PlanOp::Variant`] for an `option<T>` — despecialises
/// to `variant { none, some(T) }`. Case labels are the fixed strings
/// `"none"` / `"some"` per the canonical spec (matching the
/// interpreter's [`wasmcm_canonical::option_to_variant`] wrapping).
fn push_option_ops(
    component: &Component,
    inner: &ValType,
    ctx: BuildCtx<'_>,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    // R4.N Phase 1 (2026-08-13): `option<string>` / `option<list<u8>>`
    // / `option<list<T:scalar>>` inner payloads now build when the
    // caller opts into memfull. See the R4.N Phase 1 note on
    // `push_variant_ops` for the joined-flats coercion rationale.
    // The full `ctx` (including `allow_memfull` and local_types) is
    // propagated to preserve G7 interface-local Ref resolution.
    let Some(inner_ops) = try_build_val_ops(component, inner, ctx)? else {
        return Ok(false);
    };
    let inner_flats = flatten_vt_local(component, inner, ctx.local_types)?;
    let cases: Vec<VariantCasePlan> = alloc::vec![
        VariantCasePlan {
            label: "none".into(),
            payload_flats: Box::new([]),
            payload_ops: None,
        },
        VariantCasePlan {
            label: "some".into(),
            payload_flats: inner_flats.clone().into_boxed_slice(),
            payload_ops: Some(inner_ops.into_boxed_slice()),
        },
    ];
    let per_case: [Option<&[CoreFlatType]>; 2] = [None, Some(inner_flats.as_slice())];
    let joined_flats = flatten_variant(&per_case);
    out.push(PlanOp::Variant {
        cases: cases.into_boxed_slice(),
        joined_flats: joined_flats.into_boxed_slice(),
        shape: VariantShape::Option,
    });
    Ok(true)
}

/// Build a [`PlanOp::Variant`] for a `result<T, E>` — despecialises
/// to `variant { ok(T)?, err(E)? }`. Both sides are independently
/// `Option<ValType>`; all four presence-arm combos are valid.
fn push_result_ops(
    component: &Component,
    ok: Option<&ValType>,
    err: Option<&ValType>,
    ctx: BuildCtx<'_>,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    // R4.N Phase 1 (2026-08-13): `result<list<u8>, string>` etc.
    // now build when the caller opts into memfull. See the R4.N
    // Phase 1 note on `push_variant_ops` for the joined-flats
    // coercion rationale. The full `ctx` (including local_types) is
    // propagated to preserve G7 interface-local Ref resolution.
    let (ok_ops, ok_flats) = match ok {
        None => (None, Vec::new()),
        Some(vt) => {
            let Some(o) = try_build_val_ops(component, vt, ctx)? else {
                return Ok(false);
            };
            (
                Some(o.into_boxed_slice()),
                flatten_vt_local(component, vt, ctx.local_types)?,
            )
        }
    };
    let (err_ops, err_flats) = match err {
        None => (None, Vec::new()),
        Some(vt) => {
            let Some(o) = try_build_val_ops(component, vt, ctx)? else {
                return Ok(false);
            };
            (
                Some(o.into_boxed_slice()),
                flatten_vt_local(component, vt, ctx.local_types)?,
            )
        }
    };
    let ok_case = VariantCasePlan {
        label: "ok".into(),
        payload_flats: ok_flats.clone().into_boxed_slice(),
        payload_ops: ok_ops,
    };
    let err_case = VariantCasePlan {
        label: "err".into(),
        payload_flats: err_flats.clone().into_boxed_slice(),
        payload_ops: err_ops,
    };
    let per_case: [Option<&[CoreFlatType]>; 2] = [
        if ok.is_some() { Some(ok_flats.as_slice()) } else { None },
        if err.is_some() { Some(err_flats.as_slice()) } else { None },
    ];
    let joined_flats = flatten_variant(&per_case);
    out.push(PlanOp::Variant {
        cases: alloc::vec![ok_case, err_case].into_boxed_slice(),
        joined_flats: joined_flats.into_boxed_slice(),
        shape: VariantShape::Result,
    });
    Ok(true)
}

/// A trimmed reproduction of [`crate::marshal::flatten_vt`] scoped
/// to the value families the plan builder itself handles.
///
/// The marshal one is `pub(crate)`; re-deriving here with the
/// canonical crate's public helpers keeps this module dependency-slim
/// and its test surface focused on the plan's own logic. Any shape
/// the plan already refuses (e.g. `stream`) also surfaces here as
/// `RuntimeError::Unsupported` — that's fine because the caller has
/// already gated on `try_build_val_ops` returning `Some(...)` before
/// this helper runs.
fn flatten_vt_local(
    component: &Component,
    vt: &ValType,
    local_types: Option<&[Option<TypeDef>]>,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    match vt {
        ValType::Prim(p) => Ok(flatten(p)),
        ValType::Ref(idx) => {
            let td = resolve_ref_local_or_outer(component, local_types, *idx).ok_or_else(
                || {
                    RuntimeError::Unsupported(alloc::format!(
                        "plan: unresolved type index {} in variant payload flatten",
                        idx.0
                    ))
                },
            )?;
            let wasmcm_ir::TypeDef::Defined(dvt) = td else {
                return Err(RuntimeError::Unsupported(
                    "plan: variant payload references a non-defvaltype".into(),
                ));
            };
            flatten_def_local(component, dvt, local_types)
        }
    }
}

fn flatten_def_local(
    component: &Component,
    dvt: &DefValType,
    local_types: Option<&[Option<TypeDef>]>,
) -> Result<Vec<CoreFlatType>, RuntimeError> {
    use wasmcm_canonical::{flatten_enum, flatten_flags, flatten_record, flatten_tuple};
    #[allow(clippy::cast_possible_truncation)]
    match dvt {
        DefValType::Prim(p) => Ok(flatten(p)),
        DefValType::Record(fields) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(fields.len());
            for f in fields {
                flats.push(flatten_vt_local(component, &f.ty, local_types)?);
            }
            Ok(flatten_record(flats.iter().map(Vec::as_slice)))
        }
        DefValType::Tuple(elements) => {
            let mut flats: Vec<Vec<CoreFlatType>> = Vec::with_capacity(elements.len());
            for e in elements {
                flats.push(flatten_vt_local(component, e, local_types)?);
            }
            Ok(flatten_tuple(flats.iter().map(Vec::as_slice)))
        }
        DefValType::Flags(labels) => Ok(flatten_flags(labels.len() as u32)),
        DefValType::Enum(cases) => Ok(flatten_enum(cases.len() as u32)),
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(alloc::vec![CoreFlatType::I32]),
        DefValType::Variant(cases) => {
            let mut per: Vec<Option<Vec<CoreFlatType>>> = Vec::with_capacity(cases.len());
            for c in cases {
                per.push(match &c.ty {
                    None => None,
                    Some(vt) => Some(flatten_vt_local(component, vt, local_types)?),
                });
            }
            let borrowed: Vec<Option<&[CoreFlatType]>> =
                per.iter().map(|o| o.as_deref()).collect();
            Ok(flatten_variant(&borrowed))
        }
        DefValType::Option(inner) => {
            let inner_flat = flatten_vt_local(component, inner, local_types)?;
            let per: [Option<&[CoreFlatType]>; 2] = [None, Some(&inner_flat)];
            Ok(flatten_variant(&per))
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                None => None,
                Some(v) => Some(flatten_vt_local(component, v, local_types)?),
            };
            let err_flat = match err {
                None => None,
                Some(v) => Some(flatten_vt_local(component, v, local_types)?),
            };
            let per: [Option<&[CoreFlatType]>; 2] = [ok_flat.as_deref(), err_flat.as_deref()];
            Ok(flatten_variant(&per))
        }
        // R4.N Phase 1: `list<T>` always flattens to `(ptr, count)` —
        // two `i32` slots regardless of element type. The plan builder
        // only accepts lists with a memfull leaf (`ListU8` /
        // `ListScalar { … }`) which write both slots; adding this arm
        // to the flatten helper is required so variant / option /
        // result payloads containing a `list<T>` can compute their
        // per-case flat sequence at build time.
        DefValType::List(_) => Ok(alloc::vec![CoreFlatType::I32, CoreFlatType::I32]),
        other => Err(RuntimeError::Unsupported(alloc::format!(
            "plan: flatten unsupported for {other:?}",
        ))),
    }
}

fn push_record_ops(
    component: &Component,
    fields: &[RecordField],
    ctx: BuildCtx<'_>,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    let mut labels: Vec<String> = Vec::with_capacity(fields.len());
    for f in fields {
        let s = component.strings.get(f.name).ok_or_else(|| {
            RuntimeError::Unsupported(
                "plan: string table missing an interned record field label".into(),
            )
        })?;
        labels.push(s.to_string());
    }
    out.push(PlanOp::EnterRecord {
        labels: labels.into_boxed_slice(),
    });
    for f in fields {
        if !push_val_ops(component, &f.ty, ctx, out)? {
            return Ok(false);
        }
    }
    out.push(PlanOp::Leave);
    Ok(true)
}

fn push_tuple_ops(
    component: &Component,
    elements: &[ValType],
    ctx: BuildCtx<'_>,
    out: &mut Vec<PlanOp>,
) -> Result<bool, RuntimeError> {
    out.push(PlanOp::EnterTuple {
        element_count: elements.len(),
    });
    for e in elements {
        if !push_val_ops(component, e, ctx, out)? {
            return Ok(false);
        }
    }
    out.push(PlanOp::Leave);
    Ok(true)
}

/// Count how many flat `Value` slots this op sequence emits when
/// lowered / lifted. Precomputed once at plan-build time.
///
/// Op-family widths:
/// - [`PlanOp::Leaf`] contributes exactly one slot (the leaf reads /
///   writes one [`Value`] in every arm — scalars, own, borrow).
/// - [`PlanOp::EnterRecord`] / [`PlanOp::EnterTuple`] / [`PlanOp::Leave`]
///   are structural — the payload's own leaf ops sit inside the
///   brackets and get counted directly.
/// - [`PlanOp::Variant`] is *self-contained* (see [`PlanOp`]'s doc):
///   its width is `joined_flats.len()` — one discriminant slot plus
///   the joined payload region. The per-case coercion at execute time
///   walks this same joined width, so counting `joined_flats.len()`
///   here matches the wire the R3.1 variant path lifts / lowers.
fn count_flat_slots(ops: &[PlanOp]) -> usize {
    let mut n = 0usize;
    for op in ops {
        match op {
            PlanOp::Leaf(k) => {
                let w = leaf_flat_width(k);
                // G12 discipline (post-B1.1): assert every leaf width
                // lands in the {1, 2} envelope every executor arm
                // (`lower_leaf` / `lift_leaf`) and canonical-ABI
                // flatten spec agrees on. A leaf with width 0 or > 2
                // means a new [`LeafKind`] variant was landed without
                // matching executor + width updates — the
                // wire-arity check in `try_build_with_ctx` would go
                // stale and the trampoline mint's arg-count guard
                // would miss the mismatch. See the B1.1 join-width
                // fix note on `leaf_flat_width`.
                debug_assert!(
                    (1..=2).contains(&w),
                    "leaf_flat_width({k:?}) = {w} outside the {{1, 2}} envelope; \
                     any new LeafKind variant MUST land its width in \
                     `leaf_flat_width` and this assertion when the executor \
                     arm goes in"
                );
                n = n.saturating_add(w);
            }
            PlanOp::Variant { joined_flats, .. } => {
                n = n.saturating_add(joined_flats.len());
            }
            PlanOp::EnterRecord { .. }
            | PlanOp::EnterTuple { .. }
            | PlanOp::Leave => {}
        }
    }
    n
}

/// Per-leaf flat width. R3 leaves are single-slot; R4 memfull leaves
/// carry a two-slot canonical `(ptr, second)` header.
///
/// **G12 discipline**: this match is exhaustive (no wildcard) so any
/// new [`LeafKind`] variant forces the author to think about its flat
/// width at compile time. B1.1 shipped a variant-width bug because
/// `count_flat_slots` under-counted the joined variant frame — the fix
/// stipulated that any new leaf variant MUST land its width here or
/// the plan's `params_flat_width` / `result_flat_width` counters go
/// stale and mint-time wire-arity checks miss the mismatch.
pub(super) const fn leaf_flat_width(k: &LeafKind) -> usize {
    match k {
        // R4 memfull leaves carry a two-slot canonical (ptr, second)
        // header. `ListOwn` / `ListBorrow`'s second slot is the
        // element count (a `count` of i32 handles, 4-byte stride),
        // same shape as `ListU8` / `ListScalar`.
        LeafKind::ListU8
        | LeafKind::String(_)
        | LeafKind::ListScalar { .. }
        | LeafKind::ListOwn { .. }
        | LeafKind::ListBorrow { .. }
        | LeafKind::ListString(_)
        | LeafKind::ListList { .. }
        | LeafKind::ListRecord { .. }
        | LeafKind::ListTuple { .. } => 2,
        // R3 memfree leaves — all single-slot.
        LeafKind::Bool
        | LeafKind::S8
        | LeafKind::U8
        | LeafKind::S16
        | LeafKind::U16
        | LeafKind::S32
        | LeafKind::U32
        | LeafKind::S64
        | LeafKind::U64
        | LeafKind::F32
        | LeafKind::F64
        | LeafKind::Char
        | LeafKind::Flags(_)
        | LeafKind::Enum(_)
        | LeafKind::Own(_)
        | LeafKind::Borrow(_)
        | LeafKind::OwnById(_)
        | LeafKind::BorrowById(_) => 1,
    }
}

