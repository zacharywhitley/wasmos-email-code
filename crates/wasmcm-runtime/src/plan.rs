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

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use wasmcm_canonical::{
    alignment, coerce_lift, coerce_lower, flatten, flatten_variant, size_of, CanonError,
    ComponentValue, CoreFlatType, CoreValue, StringEncoding,
};
use wasmcm_host_api::{FuncHandle, HostEngine, MemoryHandle, Value};
use wasmcm_ir::{
    Component, DefValType, FuncType, PrimValType, RecordField, ResourceId, ResourceType,
    TypeDef, TypeIdx, ValType, VariantCase,
};

use crate::marshal::ResourceCtx;
use crate::{resolve_type_def, InstanceResources, RuntimeError, SUBRES_SYNTH_BASE};

// Only `resolve_type_def` is used from `crate::`; `ValType` /
// `DefValType` are re-exported through wasmcm_ir so the plan builder
// can pattern-match without pulling anything from the runtime's own
// module tree.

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
fn resolve_local_own_borrow_id(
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
enum LeafKind {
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
struct VariantCasePlan {
    label: String,
    payload_flats: Box<[CoreFlatType]>,
    payload_ops: Option<Box<[PlanOp]>>,
}

/// Which caller-visible shape a [`PlanOp::Variant`] frame despecialises
/// out of.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum VariantShape {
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
enum PlanOp {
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
    params: Vec<Vec<PlanOp>>,
    /// Op sequence for the (single) result, or `None` if the func
    /// returns no result. Same shape as `params`.
    result: Option<Vec<PlanOp>>,
    /// Pre-computed flat width of all params combined — sized
    /// `Vec<Value>` at call time in one allocation.
    params_flat_width: usize,
    /// Pre-computed flat width of the result, if any.
    result_flat_width: usize,
    /// R4: `true` when at least one leaf op in the plan is a memfull
    /// shape (`ListU8`, `String(_)`, `ListScalar { … }`) that requires
    /// a [`MemfullCtx`] to execute. Plans built by [`Self::try_build`]
    /// always set this to `false` — that entry point rejects
    /// memory-mode arms and returns `None` instead. Plans built by
    /// [`Self::try_build_memfull`] set it based on whether any
    /// memfull leaf was accepted.
    requires_memory: bool,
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
struct BuildCtx<'a> {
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
fn push_list_ops(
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
    // String / error-context aren't trivially-copyable — refuse up front.
    if matches!(elem_prim, PrimValType::String | PrimValType::ErrorContext) {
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
                | LeafKind::ListBorrow { .. } => return true,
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
const fn leaf_flat_width(k: &LeafKind) -> usize {
    match k {
        // R4 memfull leaves carry a two-slot canonical (ptr, second)
        // header. `ListOwn` / `ListBorrow`'s second slot is the
        // element count (a `count` of i32 handles, 4-byte stride),
        // same shape as `ListU8` / `ListScalar`.
        LeafKind::ListU8
        | LeafKind::String(_)
        | LeafKind::ListScalar { .. }
        | LeafKind::ListOwn { .. }
        | LeafKind::ListBorrow { .. } => 2,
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

// -----------------------------------------------------------------------------
// Execution — lower.
// -----------------------------------------------------------------------------

/// Execute the plan's lower path over `args`, producing the flat
/// `Vec<Value>` the adapter or core func expects.
///
/// This is the R3 replacement for [`crate::marshal::lower_flat_value`]
/// on the plan-covered surface. Behaviour is identical to the
/// interpreter path — the R3 win is a shorter code path per call
/// (no `flatten_vt` recursion, no `resolve_labels` string allocation,
/// no intermediate `Vec<CoreValue>` before conversion to `Value`).
pub(crate) fn lower_via_plan(
    plan: &MarshalPlan,
    args: &[ComponentValue],
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<Value>, RuntimeError> {
    if plan.requires_memory {
        return Err(RuntimeError::Unsupported(
            "plan lower_via_plan: memfull plan requires MemfullCtx; \
             call lower_via_plan_memfull instead"
                .into(),
        ));
    }
    lower_via_plan_impl(plan, args, resources, None)
}

/// R4 memfull-aware [`lower_via_plan`]. Accepts every plan
/// [`lower_via_plan`] accepts PLUS plans with R4 memfull leaves.
/// The [`MemfullCtx`] is consulted only by the memfull leaf ops.
#[allow(dead_code)]
pub(crate) fn lower_via_plan_memfull(
    plan: &MarshalPlan,
    args: &[ComponentValue],
    resources: &mut ResourceCtx<'_>,
    mem_ctx: MemfullCtx<'_>,
) -> Result<Vec<Value>, RuntimeError> {
    lower_via_plan_impl(plan, args, resources, Some(&mem_ctx))
}

fn lower_via_plan_impl(
    plan: &MarshalPlan,
    args: &[ComponentValue],
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<Vec<Value>, RuntimeError> {
    if args.len() != plan.params.len() {
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "plan-params arity matches arg count",
            found: "arg count differs from plan-params",
        }));
    }
    let mut out = Vec::with_capacity(plan.params_flat_width);
    for (ops, arg) in plan.params.iter().zip(args.iter()) {
        lower_one(ops, arg, &mut out, resources, mem_ctx)?;
    }
    Ok(out)
}

fn lower_one(
    ops: &[PlanOp],
    root: &ComponentValue,
    out: &mut Vec<Value>,
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<(), RuntimeError> {
    // A single work stack of frames. Each frame either has an owned
    // Vec (for record-shaped aggregates, where we need to copy field
    // values out of the `Vec<(String, ComponentValue)>` structure) or
    // borrows a slice (for tuple-shaped, where `ComponentValue::Tuple`
    // stores a `Vec<ComponentValue>` directly).
    //
    // Note: to keep the hot loop straight-line, we treat the incoming
    // `root` as an initial one-shot frame — `LowerFrame::Single(root)`
    // — so subsequent op-handling never needs to check "am I at the
    // top level or nested?".
    let mut stack: Vec<LowerFrame<'_>> = Vec::new();
    stack.push(LowerFrame::Single(root));

    for op in ops {
        match op {
            PlanOp::EnterRecord { labels } => {
                let target = next_lower_target(&mut stack)?;
                let ComponentValue::Record(fields) = target else {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record",
                        found: target.kind_str(),
                    }));
                };
                if fields.len() != labels.len() {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record with declared field count",
                        found: "record with mismatched field count",
                    }));
                }
                let owned: Vec<ComponentValue> =
                    fields.iter().map(|(_, v)| v.clone()).collect();
                stack.push(LowerFrame::Owned { values: owned, cursor: 0 });
            }
            PlanOp::EnterTuple { element_count } => {
                let target = next_lower_target(&mut stack)?;
                let ComponentValue::Tuple(elements) = target else {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "tuple",
                        found: target.kind_str(),
                    }));
                };
                if elements.len() != *element_count {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "tuple with declared element count",
                        found: "tuple with mismatched element count",
                    }));
                }
                // Tuple field values are shape-identical to the owned
                // path; keep the frame representation uniform to avoid
                // a per-op discriminant check on `.next()`.
                let owned: Vec<ComponentValue> = elements.clone();
                stack.push(LowerFrame::Owned { values: owned, cursor: 0 });
            }
            PlanOp::Leave => {
                stack.pop();
            }
            PlanOp::Leaf(kind) => {
                let target_owned = next_lower_target_owned(&mut stack)?;
                lower_leaf(kind, &target_owned, out, resources, mem_ctx)?;
            }
            PlanOp::Variant {
                cases,
                joined_flats,
                shape,
            } => {
                let target_owned = next_lower_target_owned(&mut stack)?;
                lower_variant(
                    cases,
                    joined_flats,
                    *shape,
                    &target_owned,
                    out,
                    resources,
                    mem_ctx,
                )?;
            }
        }
    }
    Ok(())
}

/// Lower a `PlanOp::Variant` frame: unwrap the caller's value into a
/// canonical variant view, look up the case by label, lower the
/// payload with the per-case nested plan ops, coerce each slot up to
/// the joined type via [`coerce_lower`], and pad any joined tail slots
/// this case doesn't fill. Mirrors
/// [`wasmcm_canonical::flat_lower_variant`] exactly at the bit level.
fn lower_variant(
    cases: &[VariantCasePlan],
    joined_flats: &[CoreFlatType],
    shape: VariantShape,
    value: &ComponentValue,
    out: &mut Vec<Value>,
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<(), RuntimeError> {
    let variant = shape_to_variant_view(shape, value)?;
    let ComponentValue::Variant {
        case, payload, ..
    } = &variant
    else {
        // shape_to_variant_view always returns a Variant view; a
        // mismatch here means the helper's own invariant broke.
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "variant view",
            found: variant.kind_str(),
        }));
    };
    let case_idx = cases
        .iter()
        .position(|c| c.label == *case)
        .ok_or_else(|| RuntimeError::Canonical(CanonError::UnknownVariantCase(case.clone())))?;
    let case_plan = &cases[case_idx];

    // Discriminant slot.
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    out.push(Value::I32(case_idx as i32));

    // Payload — lower with the per-case nested plan, then coerce each
    // slot up to the joined type.
    let raw_payload: Vec<Value> = match (payload.as_deref(), case_plan.payload_ops.as_deref()) {
        (None, None) => Vec::new(),
        (Some(pv), Some(ops)) => {
            let mut buf: Vec<Value> = Vec::with_capacity(case_plan.payload_flats.len());
            lower_one(ops, pv, &mut buf, resources, mem_ctx)?;
            buf
        }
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
    if raw_payload.len() != case_plan.payload_flats.len() {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: case_plan.payload_flats.len(),
            found: raw_payload.len(),
        }));
    }
    // Coerce case-slot → joined-slot per position.
    for (i, raw) in raw_payload.into_iter().enumerate() {
        let case_ty = case_plan.payload_flats[i];
        let joined_ty = joined_flats[1 + i];
        let coerced = coerce_lower(case_ty, joined_ty, value_to_core(raw)?)?;
        out.push(core_to_value(coerced));
    }
    // Pad any remaining joined tail slots this case's payload doesn't
    // reach — the wire always carries `joined_flats.len()` slots.
    for joined_ty in &joined_flats[1 + case_plan.payload_flats.len()..] {
        out.push(core_to_value(zero_of_core(*joined_ty)));
    }
    Ok(())
}

/// Unwrap the caller-visible `ComponentValue::Option` / `::Result` /
/// `::Variant` into a canonical `ComponentValue::Variant` view so the
/// lower path can dispatch on case label uniformly.
fn shape_to_variant_view(
    shape: VariantShape,
    value: &ComponentValue,
) -> Result<ComponentValue, RuntimeError> {
    match shape {
        VariantShape::Variant => match value {
            ComponentValue::Variant { .. } => Ok(value.clone()),
            other => Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "variant",
                found: other.kind_str(),
            })),
        },
        VariantShape::Option => match value {
            ComponentValue::Option(_) => Ok(wasmcm_canonical::option_to_variant(value)?),
            other => Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "option",
                found: other.kind_str(),
            })),
        },
        VariantShape::Result => match value {
            ComponentValue::Result(_) => Ok(wasmcm_canonical::result_to_variant(value)?),
            other => Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "result",
                found: other.kind_str(),
            })),
        },
    }
}

/// Convert a flat host [`Value`] slot to the canonical [`CoreValue`]
/// slot the [`coerce_lift`] / [`coerce_lower`] helpers expect. The
/// canonical ABI flat vocabulary is a strict subset of `Value`'s
/// seven arms, so any `V128 / FuncRef / ExternRef` on the flat wire
/// is a genuine layout bug.
fn value_to_core(v: Value) -> Result<CoreValue, RuntimeError> {
    match v {
        Value::I32(x) => Ok(CoreValue::I32(x)),
        Value::I64(x) => Ok(CoreValue::I64(x)),
        Value::F32(x) => Ok(CoreValue::F32(x)),
        Value::F64(x) => Ok(CoreValue::F64(x)),
        Value::V128(_) | Value::FuncRef(_) | Value::ExternRef(_) => Err(RuntimeError::Canonical(
            CanonError::TypeMismatch {
                expected: "canonical flat scalar",
                found: "non-flat core value",
            },
        )),
    }
}

const fn core_to_value(v: CoreValue) -> Value {
    match v {
        CoreValue::I32(x) => Value::I32(x),
        CoreValue::I64(x) => Value::I64(x),
        CoreValue::F32(x) => Value::F32(x),
        CoreValue::F64(x) => Value::F64(x),
    }
}

/// A zero of the given core flat type — used to pad joined tail slots
/// on the lower side when the selected case's payload is shorter than
/// the joined flat sequence.
const fn zero_of_core(t: CoreFlatType) -> CoreValue {
    match t {
        CoreFlatType::I32 => CoreValue::I32(0),
        CoreFlatType::I64 => CoreValue::I64(0),
        CoreFlatType::F32 => CoreValue::F32(0.0),
        CoreFlatType::F64 => CoreValue::F64(0.0),
    }
}

/// A lowering-side frame — either a one-shot pointer into the incoming
/// root value (initial frame only) or an owned aggregate we
/// materialised out of the parent value.
enum LowerFrame<'a> {
    Single(&'a ComponentValue),
    Owned {
        values: Vec<ComponentValue>,
        cursor: usize,
    },
}

/// Peek the next value to hand to an Enter* op — used only for the
/// aggregate-typed leaf handling where we need to inspect the shape
/// without consuming the frame. Returns a reference borrowed from the
/// stack; the caller must not further borrow the stack until it drops
/// this reference.
fn next_lower_target<'a>(
    stack: &'a mut Vec<LowerFrame<'_>>,
) -> Result<&'a ComponentValue, RuntimeError> {
    let top = stack.last_mut().ok_or(RuntimeError::Canonical(
        CanonError::TypeMismatch {
            expected: "plan cursor: at least one active frame",
            found: "plan cursor: exhausted",
        },
    ))?;
    match top {
        LowerFrame::Single(v) => {
            // Steal the reference — after consuming, the caller's op
            // will push a new frame (Enter*) so this frame is done
            // being consumed anyway. Retain a duplicate reference on
            // the stack so the borrow checker keeps it live.
            let vr: &ComponentValue = v;
            Ok(vr)
        }
        LowerFrame::Owned { values, cursor } => {
            if *cursor >= values.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "plan cursor: field index within bounds",
                    found: "plan cursor: out of bounds",
                }));
            }
            let idx = *cursor;
            *cursor = cursor.saturating_add(1);
            Ok(&values[idx])
        }
    }
}

/// Same as [`next_lower_target`] but returns an owned clone so the
/// call site can free the stack borrow before dispatching to
/// [`lower_leaf`] (which needs `&mut ResourceCtx`). This is only
/// per-leaf, not per-aggregate, so the clone cost is bounded by the
/// leaf's own size — for the R3 covered surface the largest is a
/// `Vec<String>` inside `ComponentValue::Flags`, which is rare.
fn next_lower_target_owned(
    stack: &mut Vec<LowerFrame<'_>>,
) -> Result<ComponentValue, RuntimeError> {
    let top = stack.last_mut().ok_or(RuntimeError::Canonical(
        CanonError::TypeMismatch {
            expected: "plan cursor: at least one active frame",
            found: "plan cursor: exhausted",
        },
    ))?;
    match top {
        LowerFrame::Single(v) => Ok((*v).clone()),
        LowerFrame::Owned { values, cursor } => {
            if *cursor >= values.len() {
                return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                    expected: "plan cursor: field index within bounds",
                    found: "plan cursor: out of bounds",
                }));
            }
            let idx = *cursor;
            *cursor = cursor.saturating_add(1);
            Ok(values[idx].clone())
        }
    }
}

// `lower_leaf` and `lift_leaf` are one big per-arm match; splitting
// them into per-family helpers would obscure the "one branch per
// wire-type" reading and doesn't reduce cyclomatic complexity.
#[allow(clippy::too_many_lines)]
fn lower_leaf(
    kind: &LeafKind,
    v: &ComponentValue,
    out: &mut Vec<Value>,
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<(), RuntimeError> {
    match kind {
        LeafKind::Bool => {
            let ComponentValue::Bool(x) = v else {
                return Err(mismatch("bool", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::S8 => {
            let ComponentValue::S8(x) = v else {
                return Err(mismatch("s8", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::U8 => {
            let ComponentValue::U8(x) = v else {
                return Err(mismatch("u8", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::S16 => {
            let ComponentValue::S16(x) = v else {
                return Err(mismatch("s16", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::U16 => {
            let ComponentValue::U16(x) = v else {
                return Err(mismatch("u16", v));
            };
            out.push(Value::I32(i32::from(*x)));
        }
        LeafKind::S32 => {
            let ComponentValue::S32(x) = v else {
                return Err(mismatch("s32", v));
            };
            out.push(Value::I32(*x));
        }
        LeafKind::U32 => {
            let ComponentValue::U32(x) = v else {
                return Err(mismatch("u32", v));
            };
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(*x as i32));
        }
        LeafKind::S64 => {
            let ComponentValue::S64(x) = v else {
                return Err(mismatch("s64", v));
            };
            out.push(Value::I64(*x));
        }
        LeafKind::U64 => {
            let ComponentValue::U64(x) = v else {
                return Err(mismatch("u64", v));
            };
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I64(*x as i64));
        }
        LeafKind::F32 => {
            let ComponentValue::F32(x) = v else {
                return Err(mismatch("f32", v));
            };
            out.push(Value::F32(*x));
        }
        LeafKind::F64 => {
            let ComponentValue::F64(x) = v else {
                return Err(mismatch("f64", v));
            };
            out.push(Value::F64(*x));
        }
        LeafKind::Char => {
            let ComponentValue::Char(c) = v else {
                return Err(mismatch("char", v));
            };
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(u32::from(*c) as i32));
        }
        LeafKind::Flags(labels) => {
            let ComponentValue::Flags(set) = v else {
                return Err(mismatch("flags", v));
            };
            // Pack set-labels into a single i32 word. Labels the value
            // names that aren't declared surface as TypeMismatch. R3
            // caps at 32 labels per canon spec — anything wider would
            // require multi-slot output, which the plan doesn't accept.
            if labels.len() > 32 {
                return Err(RuntimeError::Unsupported(
                    "plan: flags with more than 32 labels not covered at R3".into(),
                ));
            }
            let mut bits: u32 = 0;
            for label in set {
                let mut hit = false;
                for (i, decl) in labels.iter().enumerate() {
                    if decl == label {
                        bits |= 1u32 << i;
                        hit = true;
                        break;
                    }
                }
                if !hit {
                    return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "flag label declared by type",
                        found: "flag label not in declared set",
                    }));
                }
            }
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(bits as i32));
        }
        LeafKind::Enum(cases) => {
            let ComponentValue::Enum { case, .. } = v else {
                return Err(mismatch("enum", v));
            };
            let mut idx: Option<usize> = None;
            for (i, decl) in cases.iter().enumerate() {
                if decl == case {
                    idx = Some(i);
                    break;
                }
            }
            let idx = idx.ok_or(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "enum case declared by type",
                found: "enum case not in declared list",
            }))?;
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            out.push(Value::I32(idx as i32));
        }
        // Wall 15: plan-executor's lower emits the handle's raw i32
        // (standard Canonical-ABI wire), matching the interpreter's
        // `wire_of_by_id` path in `marshal.rs`. See
        // `ResourceCtx::wire_of` for the M6-vs-STD reconciliation.
        LeafKind::Own(target) => {
            let ComponentValue::Own(handle) = v else {
                return Err(mismatch("own", v));
            };
            let raw =
                resources.wire_of_pub(*target, *handle, crate::marshal::WireKind::Own)?;
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(raw as i32));
        }
        LeafKind::Borrow(target) => {
            let ComponentValue::Borrow(handle) = v else {
                return Err(mismatch("borrow", v));
            };
            let raw =
                resources.wire_of_pub(*target, *handle, crate::marshal::WireKind::Borrow)?;
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(raw as i32));
        }
        // R3-Lower G7 Phase 2 (2026-08-13): id-keyed own/borrow. The
        // `ResourceId` was baked at plan-build time by
        // `resolve_local_own_borrow_id`; executor goes straight to
        // the id-keyed `wire_of_by_id_pub` (bypasses `type_idx_to_id`).
        LeafKind::OwnById(id) => {
            let ComponentValue::Own(handle) = v else {
                return Err(mismatch("own", v));
            };
            let raw =
                resources.wire_of_by_id_pub(*id, *handle, crate::marshal::WireKind::Own)?;
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(raw as i32));
        }
        LeafKind::BorrowById(id) => {
            let ComponentValue::Borrow(handle) = v else {
                return Err(mismatch("borrow", v));
            };
            let raw = resources.wire_of_by_id_pub(
                *id,
                *handle,
                crate::marshal::WireKind::Borrow,
            )?;
            #[allow(clippy::cast_possible_wrap)]
            out.push(Value::I32(raw as i32));
        }
        // R4.1 `list<u8>` — canonical `[ptr, count]` wire pair.
        // Accepts either the ADR-018 Option B `ComponentValue::Bytes`
        // fast form OR the classical `ComponentValue::List(Vec<U8>)`
        // shape — the codec-side hot path emits `Bytes` but older
        // lift walkers still emit `List<U8>`, and the interpreter's
        // paired lower accepts both. Mirror that acceptance so the
        // fused path is a strict superset.
        LeafKind::ListU8 => {
            let ctx = require_mem_ctx(mem_ctx, "list<u8>")?;
            let bytes: Cow<'_, [u8]> = match v {
                ComponentValue::Bytes(b) => Cow::Borrowed(b.as_slice()),
                ComponentValue::List(elems) => {
                    let mut buf = Vec::with_capacity(elems.len());
                    for e in elems {
                        let ComponentValue::U8(x) = e else {
                            return Err(mismatch("list<u8> element", e));
                        };
                        buf.push(*x);
                    }
                    Cow::Owned(buf)
                }
                other => return Err(mismatch("list<u8>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = bytes.len() as u32;
            let ptr = if count == 0 {
                0
            } else {
                let p = crate::marshal::call_realloc_dyn(ctx.engine, ctx.realloc, 1, count)?;
                ctx.engine
                    .memory_write(ctx.memory, u64::from(p), bytes.as_ref())
                    .map_err(RuntimeError::Engine)?;
                p
            };
            #[allow(clippy::cast_possible_wrap)]
            {
                out.push(Value::I32(ptr as i32));
                out.push(Value::I32(count as i32));
            }
        }
        // R4.1/R4.2 `string` — encode per the leaf's baked encoding
        // (from the `canon lower` opt bag at plan-build time),
        // allocate via `cabi_realloc`, `memory_write` the payload,
        // emit `[ptr, tagged]`.
        LeafKind::String(encoding) => {
            let ctx = require_mem_ctx(mem_ctx, "string")?;
            let ComponentValue::Str(s) = v else {
                return Err(mismatch("string", v));
            };
            let (payload, tagged, align) = crate::marshal::encode_string(s, *encoding)?;
            #[allow(clippy::cast_possible_truncation)]
            let payload_len = payload.len() as u32;
            let ptr = if payload_len == 0 {
                0
            } else {
                let p = crate::marshal::call_realloc_dyn(
                    ctx.engine,
                    ctx.realloc,
                    align,
                    payload_len,
                )?;
                ctx.engine
                    .memory_write(ctx.memory, u64::from(p), &payload)
                    .map_err(RuntimeError::Engine)?;
                p
            };
            #[allow(clippy::cast_possible_wrap)]
            {
                out.push(Value::I32(ptr as i32));
                out.push(Value::I32(tagged as i32));
            }
        }
        // R4.N Phase 2 (2026-08-14) `list<own<T>>` — per-element
        // remap each `ComponentValue::Own(handle)` through
        // `wire_of_by_id_pub` (id was baked at plan-build time), pack
        // the resulting `u32` wires into a contiguous `count * 4`
        // buffer, allocate via `cabi_realloc(0, 0, 4, byte_len)`,
        // `memory_write` the buffer, emit `[ptr, count]`.
        //
        // Every element consumes exactly 4 bytes (i32 handle wire) at
        // alignment 4 — matching the canonical-ABI flatten for
        // `own<T>` (single `i32` slot). The buffer layout is thus
        // `[count × i32-LE]` — bit-identical to the interpreter's
        // `store_value_at_dyn` walker over an aggregate `list<own<T>>`.
        LeafKind::ListOwn { resource_id } => {
            let ctx = require_mem_ctx(mem_ctx, "list<own<T>>")?;
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<own<T>>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let byte_len = count.checked_mul(4).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lower_leaf: list<own<T>> byte length overflows u32".into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut buf = Vec::with_capacity(byte_len as usize);
                for e in elems {
                    let ComponentValue::Own(handle) = e else {
                        return Err(mismatch("list<own<T>> element", e));
                    };
                    let raw = resources.wire_of_by_id_pub(
                        *resource_id,
                        *handle,
                        crate::marshal::WireKind::Own,
                    )?;
                    buf.extend_from_slice(&raw.to_le_bytes());
                }
                debug_assert_eq!(
                    buf.len() as u32,
                    byte_len,
                    "list<own<T>> encoded byte length mismatches count * 4"
                );
                let p = crate::marshal::call_realloc_dyn(
                    ctx.engine,
                    ctx.realloc,
                    4,
                    byte_len,
                )?;
                ctx.engine
                    .memory_write(ctx.memory, u64::from(p), &buf)
                    .map_err(RuntimeError::Engine)?;
                p
            };
            #[allow(clippy::cast_possible_wrap)]
            {
                out.push(Value::I32(ptr as i32));
                out.push(Value::I32(count as i32));
            }
        }
        // R4.N Phase 2b (2026-08-14) `list<borrow<T>>` — sibling of
        // `LeafKind::ListOwn` above. Same wire layout (`[ptr, count]`
        // header + `count` × i32-LE at align 4), same G7 baked
        // ResourceId. Semantic difference: per-element remap calls
        // `wire_of_by_id_pub(_, _, WireKind::Borrow)` (mirroring the
        // scalar `LeafKind::BorrowById` arm) so the wire matches the
        // callee's `TBorrow::lift(rep as usize)` convention on
        // dialect-1 rep-on-wire targets. No fresh handle is minted in
        // the callee's table; on return the plan does NOT release —
        // the borrow's lifetime is scoped to the callback duration by
        // construction (the caller's `ComponentValue::Borrow` wrapper
        // documents that lease, matching how `LeafKind::BorrowById`'s
        // scalar arm operates).
        LeafKind::ListBorrow { resource_id } => {
            let ctx = require_mem_ctx(mem_ctx, "list<borrow<T>>")?;
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<borrow<T>>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let byte_len = count.checked_mul(4).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lower_leaf: list<borrow<T>> byte length overflows u32".into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut buf = Vec::with_capacity(byte_len as usize);
                for e in elems {
                    let ComponentValue::Borrow(handle) = e else {
                        return Err(mismatch("list<borrow<T>> element", e));
                    };
                    let raw = resources.wire_of_by_id_pub(
                        *resource_id,
                        *handle,
                        crate::marshal::WireKind::Borrow,
                    )?;
                    buf.extend_from_slice(&raw.to_le_bytes());
                }
                debug_assert_eq!(
                    buf.len() as u32,
                    byte_len,
                    "list<borrow<T>> encoded byte length mismatches count * 4"
                );
                let p = crate::marshal::call_realloc_dyn(
                    ctx.engine,
                    ctx.realloc,
                    4,
                    byte_len,
                )?;
                ctx.engine
                    .memory_write(ctx.memory, u64::from(p), &buf)
                    .map_err(RuntimeError::Engine)?;
                p
            };
            #[allow(clippy::cast_possible_wrap)]
            {
                out.push(Value::I32(ptr as i32));
                out.push(Value::I32(count as i32));
            }
        }
        // R4.2 `list<T>` for a trivially-copyable scalar `T` —
        // per-element convert into a contiguous byte buffer, allocate
        // via `cabi_realloc` at `elem_align`, `memory_write` the
        // buffer, emit `[ptr, count]`.
        LeafKind::ListScalar {
            elem_prim,
            elem_size,
            elem_align,
        } => {
            let ctx = require_mem_ctx(mem_ctx, "list<T> scalar")?;
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<T>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let byte_len = count.checked_mul(*elem_size).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lower_leaf: list<T> byte length overflows u32".into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut buf = Vec::with_capacity(byte_len as usize);
                for e in elems {
                    encode_scalar_into(*elem_prim, e, &mut buf)?;
                }
                debug_assert_eq!(
                    buf.len() as u32,
                    byte_len,
                    "list<T> encoded byte length mismatches count * elem_size"
                );
                let p = crate::marshal::call_realloc_dyn(
                    ctx.engine,
                    ctx.realloc,
                    *elem_align,
                    byte_len,
                )?;
                ctx.engine
                    .memory_write(ctx.memory, u64::from(p), &buf)
                    .map_err(RuntimeError::Engine)?;
                p
            };
            #[allow(clippy::cast_possible_wrap)]
            {
                out.push(Value::I32(ptr as i32));
                out.push(Value::I32(count as i32));
            }
        }
    }
    Ok(())
}

/// Extract a [`MemfullCtx`] from `mem_ctx` or surface a diagnostic
/// naming the offending shape when the caller neglected to route
/// through the memfull entry point.
fn require_mem_ctx<'a>(
    mem_ctx: Option<&MemfullCtx<'a>>,
    shape: &'static str,
) -> Result<MemfullCtx<'a>, RuntimeError> {
    // `MemfullCtx` is `Copy` — safe to return an owned copy so the
    // caller doesn't have to juggle borrow lifetimes.
    match mem_ctx {
        Some(c) => Ok(*c),
        None => Err(RuntimeError::Unsupported(alloc::format!(
            "plan {shape} leaf reached without a MemfullCtx — plan was built via \
             try_build (memfree-only) but a memfull leaf slipped in; this indicates \
             a plan-build vs mint-site routing bug (see R4 wire in \
             mint_host_callback_handle_memfull)"
        ))),
    }
}

/// Append the little-endian byte representation of a canonical-ABI
/// scalar value onto `buf`, matching the wire layout
/// [`crate::marshal::store_value_at_dyn`] would produce for a leaf of
/// the given [`PrimValType`].
///
/// Rejects `PrimValType::String` / `ErrorContext` — those aren't
/// trivially-copyable and never reach [`LeafKind::ListScalar`]
/// dispatch (the plan builder rejects them at build time).
fn encode_scalar_into(
    prim: PrimValType,
    v: &ComponentValue,
    buf: &mut Vec<u8>,
) -> Result<(), RuntimeError> {
    match prim {
        PrimValType::Bool => match v {
            ComponentValue::Bool(x) => buf.push(u8::from(*x)),
            other => return Err(mismatch("bool", other)),
        },
        PrimValType::S8 => match v {
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S8(x) => buf.push(*x as u8),
            other => return Err(mismatch("s8", other)),
        },
        PrimValType::U8 => match v {
            ComponentValue::U8(x) => buf.push(*x),
            other => return Err(mismatch("u8", other)),
        },
        PrimValType::S16 => match v {
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S16(x) => buf.extend_from_slice(&(*x as u16).to_le_bytes()),
            other => return Err(mismatch("s16", other)),
        },
        PrimValType::U16 => match v {
            ComponentValue::U16(x) => buf.extend_from_slice(&x.to_le_bytes()),
            other => return Err(mismatch("u16", other)),
        },
        PrimValType::S32 => match v {
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S32(x) => buf.extend_from_slice(&(*x as u32).to_le_bytes()),
            other => return Err(mismatch("s32", other)),
        },
        PrimValType::U32 => match v {
            ComponentValue::U32(x) => buf.extend_from_slice(&x.to_le_bytes()),
            other => return Err(mismatch("u32", other)),
        },
        PrimValType::S64 => match v {
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S64(x) => buf.extend_from_slice(&(*x as u64).to_le_bytes()),
            other => return Err(mismatch("s64", other)),
        },
        PrimValType::U64 => match v {
            ComponentValue::U64(x) => buf.extend_from_slice(&x.to_le_bytes()),
            other => return Err(mismatch("u64", other)),
        },
        PrimValType::F32 => match v {
            ComponentValue::F32(x) => buf.extend_from_slice(&x.to_le_bytes()),
            other => return Err(mismatch("f32", other)),
        },
        PrimValType::F64 => match v {
            ComponentValue::F64(x) => buf.extend_from_slice(&x.to_le_bytes()),
            other => return Err(mismatch("f64", other)),
        },
        PrimValType::Char => match v {
            ComponentValue::Char(c) => buf.extend_from_slice(&u32::from(*c).to_le_bytes()),
            other => return Err(mismatch("char", other)),
        },
        PrimValType::String | PrimValType::ErrorContext => {
            return Err(RuntimeError::Unsupported(
                "plan encode_scalar_into: string / error-context are not \
                 trivially-copyable and cannot ride LeafKind::ListScalar"
                    .into(),
            ))
        }
    }
    Ok(())
}

/// Read the little-endian byte representation of a canonical-ABI
/// scalar value from `buf[offset..offset+elem_size]` into a
/// [`ComponentValue`], matching the wire layout
/// [`crate::marshal::load_value_at_dyn`] would consume.
fn decode_scalar_at(
    prim: PrimValType,
    buf: &[u8],
    offset: usize,
) -> Result<ComponentValue, RuntimeError> {
    let out_of_range = || {
        RuntimeError::Unsupported(alloc::format!(
            "plan decode_scalar_at: offset {} + elem out of buffer length {}",
            offset,
            buf.len()
        ))
    };
    match prim {
        PrimValType::Bool => {
            let b = *buf.get(offset).ok_or_else(out_of_range)?;
            Ok(ComponentValue::Bool(b != 0))
        }
        PrimValType::S8 => {
            let b = *buf.get(offset).ok_or_else(out_of_range)?;
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S8(b as i8))
        }
        PrimValType::U8 => {
            let b = *buf.get(offset).ok_or_else(out_of_range)?;
            Ok(ComponentValue::U8(b))
        }
        PrimValType::S16 => {
            let mut a = [0u8; 2];
            a.copy_from_slice(buf.get(offset..offset + 2).ok_or_else(out_of_range)?);
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S16(u16::from_le_bytes(a) as i16))
        }
        PrimValType::U16 => {
            let mut a = [0u8; 2];
            a.copy_from_slice(buf.get(offset..offset + 2).ok_or_else(out_of_range)?);
            Ok(ComponentValue::U16(u16::from_le_bytes(a)))
        }
        PrimValType::S32 => {
            let mut a = [0u8; 4];
            a.copy_from_slice(buf.get(offset..offset + 4).ok_or_else(out_of_range)?);
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S32(u32::from_le_bytes(a) as i32))
        }
        PrimValType::U32 => {
            let mut a = [0u8; 4];
            a.copy_from_slice(buf.get(offset..offset + 4).ok_or_else(out_of_range)?);
            Ok(ComponentValue::U32(u32::from_le_bytes(a)))
        }
        PrimValType::S64 => {
            let mut a = [0u8; 8];
            a.copy_from_slice(buf.get(offset..offset + 8).ok_or_else(out_of_range)?);
            #[allow(clippy::cast_possible_wrap)]
            Ok(ComponentValue::S64(u64::from_le_bytes(a) as i64))
        }
        PrimValType::U64 => {
            let mut a = [0u8; 8];
            a.copy_from_slice(buf.get(offset..offset + 8).ok_or_else(out_of_range)?);
            Ok(ComponentValue::U64(u64::from_le_bytes(a)))
        }
        PrimValType::F32 => {
            let mut a = [0u8; 4];
            a.copy_from_slice(buf.get(offset..offset + 4).ok_or_else(out_of_range)?);
            Ok(ComponentValue::F32(f32::from_le_bytes(a)))
        }
        PrimValType::F64 => {
            let mut a = [0u8; 8];
            a.copy_from_slice(buf.get(offset..offset + 8).ok_or_else(out_of_range)?);
            Ok(ComponentValue::F64(f64::from_le_bytes(a)))
        }
        PrimValType::Char => {
            let mut a = [0u8; 4];
            a.copy_from_slice(buf.get(offset..offset + 4).ok_or_else(out_of_range)?);
            let scalar = u32::from_le_bytes(a);
            char::from_u32(scalar)
                .map(ComponentValue::Char)
                .ok_or(RuntimeError::Canonical(CanonError::InvalidChar(scalar)))
        }
        PrimValType::String | PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
            "plan decode_scalar_at: string / error-context are not \
             trivially-copyable and cannot ride LeafKind::ListScalar"
                .into(),
        )),
    }
}

fn mismatch(expected: &'static str, found: &ComponentValue) -> RuntimeError {
    RuntimeError::Canonical(CanonError::TypeMismatch {
        expected,
        found: found.kind_str(),
    })
}

// -----------------------------------------------------------------------------
// Execution — lift.
// -----------------------------------------------------------------------------

/// Execute the plan's lift path over `host_results`, producing a
/// single [`ComponentValue`] matching the func's declared result type.
/// Returns `None` if the plan has no result — caller then produces
/// an empty result vec.
pub(crate) fn lift_via_plan(
    plan: &MarshalPlan,
    host_results: &[Value],
    resources: &mut ResourceCtx<'_>,
) -> Result<Option<ComponentValue>, RuntimeError> {
    if plan.requires_memory {
        return Err(RuntimeError::Unsupported(
            "plan lift_via_plan: memfull plan requires MemfullCtx; \
             call lift_via_plan_memfull instead"
                .into(),
        ));
    }
    lift_via_plan_impl(plan, host_results, resources, None)
}

/// R4 memfull-aware [`lift_via_plan`]. Accepts every plan
/// [`lift_via_plan`] accepts PLUS plans with R4 memfull leaves.
#[allow(dead_code)]
pub(crate) fn lift_via_plan_memfull(
    plan: &MarshalPlan,
    host_results: &[Value],
    resources: &mut ResourceCtx<'_>,
    mem_ctx: MemfullCtx<'_>,
) -> Result<Option<ComponentValue>, RuntimeError> {
    lift_via_plan_impl(plan, host_results, resources, Some(&mem_ctx))
}

fn lift_via_plan_impl(
    plan: &MarshalPlan,
    host_results: &[Value],
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<Option<ComponentValue>, RuntimeError> {
    let Some(result_ops) = plan.result.as_ref() else {
        if !host_results.is_empty() {
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "no-result func returns zero flat values",
                found: "extra flat values on the return wire",
            }));
        }
        return Ok(None);
    };
    if host_results.len() != plan.result_flat_width {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: plan.result_flat_width,
            found: host_results.len(),
        }));
    }
    let mut cursor = 0usize;
    let v = lift_one(result_ops, host_results, &mut cursor, resources, mem_ctx)?;
    debug_assert_eq!(cursor, host_results.len(), "plan lift cursor unbalanced");
    Ok(Some(v))
}

fn lift_one(
    ops: &[PlanOp],
    host_results: &[Value],
    cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<ComponentValue, RuntimeError> {
    // Iterate ops with a cursor. On EnterRecord/Tuple we recurse
    // through a small helper that builds the child list up to the
    // matching Leave. This is not the tightest possible loop but
    // matches lower_one's shape and stays readable.
    let mut i = 0usize;
    lift_step(ops, &mut i, host_results, cursor, resources, mem_ctx)
}

fn lift_step(
    ops: &[PlanOp],
    op_cursor: &mut usize,
    host_results: &[Value],
    slot_cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<ComponentValue, RuntimeError> {
    let op = &ops[*op_cursor];
    *op_cursor = op_cursor.saturating_add(1);
    match op {
        PlanOp::Leaf(kind) => lift_leaf(kind, host_results, slot_cursor, resources, mem_ctx),
        PlanOp::EnterRecord { labels } => {
            // Declared field labels are cached inside the plan at
            // build time — the lift path emits `ComponentValue::Record`
            // with correct names in one pass; no post-lift walk needed.
            let mut fields = Vec::with_capacity(labels.len());
            for label in labels {
                let v = lift_step(
                    ops, op_cursor, host_results, slot_cursor, resources, mem_ctx,
                )?;
                fields.push((label.clone(), v));
            }
            match &ops[*op_cursor] {
                PlanOp::Leave => *op_cursor = op_cursor.saturating_add(1),
                _ => {
                    return Err(RuntimeError::Unsupported(
                        "plan: unbalanced EnterRecord / Leave".into(),
                    ))
                }
            }
            Ok(ComponentValue::Record(fields))
        }
        PlanOp::EnterTuple { element_count } => {
            let mut elems = Vec::with_capacity(*element_count);
            for _ in 0..*element_count {
                let v = lift_step(
                    ops, op_cursor, host_results, slot_cursor, resources, mem_ctx,
                )?;
                elems.push(v);
            }
            match &ops[*op_cursor] {
                PlanOp::Leave => *op_cursor = op_cursor.saturating_add(1),
                _ => {
                    return Err(RuntimeError::Unsupported(
                        "plan: unbalanced EnterTuple / Leave".into(),
                    ))
                }
            }
            Ok(ComponentValue::Tuple(elems))
        }
        PlanOp::Leave => Err(RuntimeError::Unsupported(
            "plan: stray Leave without matching Enter".into(),
        )),
        PlanOp::Variant {
            cases,
            joined_flats,
            shape,
        } => lift_variant(
            cases,
            joined_flats,
            *shape,
            host_results,
            slot_cursor,
            resources,
            mem_ctx,
        ),
    }
}

/// Lift a `PlanOp::Variant` frame: consume `joined_flats.len()`
/// slots, dispatch on the discriminant, coerce each payload slot
/// from joined-type down to case-flat-type via [`coerce_lift`], and
/// recursively lift the case's payload through its nested plan.
/// Reshapes the synthesised variant back into
/// [`ComponentValue::Option`] / [`::Result`] when the frame was
/// built from an `option<T>` / `result<T, E>` shape.
fn lift_variant(
    cases: &[VariantCasePlan],
    joined_flats: &[CoreFlatType],
    shape: VariantShape,
    host_results: &[Value],
    slot_cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<ComponentValue, RuntimeError> {
    let start = *slot_cursor;
    let end = start
        .checked_add(joined_flats.len())
        .ok_or(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: joined_flats.len(),
            found: 0,
        }))?;
    if end > host_results.len() {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: joined_flats.len(),
            found: host_results.len().saturating_sub(start),
        }));
    }
    // The wire always carries exactly `joined_flats.len()` slots for
    // this variant; advance the outer cursor past the whole region
    // even if the selected case reads a shorter prefix.
    *slot_cursor = end;

    let disc = match host_results[start] {
        Value::I32(x) => x,
        ref other => {
            let _ = other;
            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                expected: "i32 variant discriminant",
                found: "non-i32 discriminant slot",
            }));
        }
    };
    #[allow(clippy::cast_sign_loss)]
    let disc_u = disc as u32;
    #[allow(clippy::cast_possible_truncation)]
    let n_cases = cases.len() as u32;
    if disc_u >= n_cases {
        return Err(RuntimeError::Canonical(CanonError::InvalidVariantCase {
            discriminant: disc_u,
            cases: n_cases,
        }));
    }
    let case_idx = disc_u as usize;
    let case_plan = &cases[case_idx];

    // Payload — coerce each slot back to the case's own flat type,
    // then recursively lift through the nested plan.
    let payload_val: Option<ComponentValue> = match case_plan.payload_ops.as_deref() {
        None => None,
        Some(ops) => {
            let payload_start = start + 1;
            let mut coerced: Vec<Value> = Vec::with_capacity(case_plan.payload_flats.len());
            for (i, ft) in case_plan.payload_flats.iter().enumerate() {
                let joined_ty = joined_flats[1 + i];
                let raw = value_to_core(host_results[payload_start + i])?;
                let c = coerce_lift(joined_ty, *ft, raw)?;
                coerced.push(core_to_value(c));
            }
            // The nested lift consumes exactly `payload_flats.len()`
            // slots from a private cursor over `coerced`.
            let mut inner_cursor = 0usize;
            let v = lift_one(ops, &coerced, &mut inner_cursor, resources, mem_ctx)?;
            debug_assert_eq!(
                inner_cursor,
                case_plan.payload_flats.len(),
                "variant payload lift cursor unbalanced"
            );
            Some(v)
        }
    };

    let variant = ComponentValue::Variant {
        case: case_plan.label.clone(),
        case_index: disc_u,
        payload: payload_val.map(Box::new),
    };
    match shape {
        VariantShape::Variant => Ok(variant),
        VariantShape::Option => Ok(wasmcm_canonical::variant_to_option(variant)?),
        VariantShape::Result => Ok(wasmcm_canonical::variant_to_result(variant)?),
    }
}

#[allow(clippy::too_many_lines)]
fn lift_leaf(
    kind: &LeafKind,
    host_results: &[Value],
    cursor: &mut usize,
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<ComponentValue, RuntimeError> {
    // R4 memfull leaves consume TWO slots (ptr + count/tagged) from
    // the wire and reach guest memory via `mem_ctx`. Handle them up
    // front so the R3 single-slot bookkeeping below stays as-is.
    match kind {
        LeafKind::ListU8 => {
            let ctx = require_mem_ctx(mem_ctx, "list<u8>")?;
            let (ptr, count) = lift_pair_i32(host_results, cursor)?;
            if count == 0 {
                // Canonical: a zero-count list has an unused ptr;
                // return the ADR-018 Option B fast form so codec
                // consumers see the same shape as the interpreter's
                // `load_list_dyn` fast path.
                return Ok(ComponentValue::Bytes(Vec::new()));
            }
            let bytes = ctx
                .engine
                .memory_read(ctx.memory, u64::from(ptr), u64::from(count))
                .map_err(RuntimeError::Engine)?;
            return Ok(ComponentValue::Bytes(bytes));
        }
        LeafKind::String(encoding) => {
            let ctx = require_mem_ctx(mem_ctx, "string")?;
            let (ptr, tagged) = lift_pair_i32(host_results, cursor)?;
            let s = crate::marshal::load_string_dyn(ctx.engine, ctx.memory, ptr, tagged, *encoding)?;
            return Ok(ComponentValue::Str(s));
        }
        LeafKind::ListScalar {
            elem_prim,
            elem_size,
            ..
        } => {
            let ctx = require_mem_ctx(mem_ctx, "list<T> scalar")?;
            let (ptr, count) = lift_pair_i32(host_results, cursor)?;
            if count == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let byte_len = count.checked_mul(*elem_size).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lift_leaf: list<T> byte length overflows u32".into(),
                )
            })?;
            let bytes = ctx
                .engine
                .memory_read(ctx.memory, u64::from(ptr), u64::from(byte_len))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let off = i.checked_mul(*elem_size as usize).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<T> element offset overflows usize".into(),
                    )
                })?;
                out.push(decode_scalar_at(*elem_prim, &bytes, off)?);
            }
            return Ok(ComponentValue::List(out));
        }
        // R4.N Phase 2 (2026-08-14) `list<own<T>>` — read the
        // per-element wire buffer as `count * 4` bytes, decode each
        // `i32` little-endian, adopt through the baked ResourceId, and
        // produce a `ComponentValue::List` of `ComponentValue::Own`
        // entries. Symmetric to the `LeafKind::ListOwn` lower path
        // above; same 4-byte stride at align 4. Zero-count fast path
        // returns `List(Vec::new())` — canonical: a zero-count list
        // has an unused `ptr` slot (no memory read).
        LeafKind::ListOwn { resource_id } => {
            let ctx = require_mem_ctx(mem_ctx, "list<own<T>>")?;
            let (ptr, count) = lift_pair_i32(host_results, cursor)?;
            if count == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let byte_len = count.checked_mul(4).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lift_leaf: list<own<T>> byte length overflows u32".into(),
                )
            })?;
            let bytes = ctx
                .engine
                .memory_read(ctx.memory, u64::from(ptr), u64::from(byte_len))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let off = i.checked_mul(4).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<own<T>> element offset overflows usize".into(),
                    )
                })?;
                let end = off.checked_add(4).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<own<T>> element end offset overflows usize"
                            .into(),
                    )
                })?;
                let slice = bytes.get(off..end).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "plan lift_leaf: list<own<T>> element {i} out of buffer \
                         length {}",
                        bytes.len()
                    ))
                })?;
                let mut a = [0u8; 4];
                a.copy_from_slice(slice);
                let raw = u32::from_le_bytes(a);
                let handle = resources.adopt_wire_handle_by_id_pub(*resource_id, raw)?;
                out.push(ComponentValue::Own(handle));
            }
            return Ok(ComponentValue::List(out));
        }
        // R4.N Phase 2b (2026-08-14) `list<borrow<T>>` — symmetric with
        // the `LeafKind::ListBorrow` lower path above and structurally
        // identical to the `LeafKind::ListOwn` lift arm. Same wire
        // (`[ptr, count]` header + `count` × i32-LE at align 4), same
        // baked-ResourceId adopt helper. Semantic difference: elements
        // wrap as [`ComponentValue::Borrow`] (not `::Own`) so the host
        // handler observes a temporary lease valid only for the callback
        // duration — no fresh handle is minted in the caller's table
        // and no release fires from the plan (mirroring the scalar
        // `LeafKind::BorrowById` arm's discipline). Zero-count fast
        // path returns `List(Vec::new())` — canonical: a zero-count
        // list has an unused `ptr` slot (no memory read).
        LeafKind::ListBorrow { resource_id } => {
            let ctx = require_mem_ctx(mem_ctx, "list<borrow<T>>")?;
            let (ptr, count) = lift_pair_i32(host_results, cursor)?;
            if count == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let byte_len = count.checked_mul(4).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lift_leaf: list<borrow<T>> byte length overflows u32".into(),
                )
            })?;
            let bytes = ctx
                .engine
                .memory_read(ctx.memory, u64::from(ptr), u64::from(byte_len))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let off = i.checked_mul(4).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<borrow<T>> element offset overflows usize"
                            .into(),
                    )
                })?;
                let end = off.checked_add(4).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<borrow<T>> element end offset overflows usize"
                            .into(),
                    )
                })?;
                let slice = bytes.get(off..end).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "plan lift_leaf: list<borrow<T>> element {i} out of buffer \
                         length {}",
                        bytes.len()
                    ))
                })?;
                let mut a = [0u8; 4];
                a.copy_from_slice(slice);
                let raw = u32::from_le_bytes(a);
                let handle = resources.adopt_wire_handle_by_id_pub(*resource_id, raw)?;
                out.push(ComponentValue::Borrow(handle));
            }
            return Ok(ComponentValue::List(out));
        }
        _ => {}
    }
    let v = host_results.get(*cursor).ok_or_else(|| {
        RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: cursor.saturating_add(1),
            found: host_results.len(),
        })
    })?;
    *cursor = cursor.saturating_add(1);
    match kind {
        LeafKind::Bool => match v {
            Value::I32(x) => Ok(ComponentValue::Bool(*x != 0)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::S8 => match v {
            #[allow(clippy::cast_possible_truncation)]
            Value::I32(x) => Ok(ComponentValue::S8(*x as i8)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::U8 => match v {
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            Value::I32(x) => Ok(ComponentValue::U8(*x as u8)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::S16 => match v {
            #[allow(clippy::cast_possible_truncation)]
            Value::I32(x) => Ok(ComponentValue::S16(*x as i16)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::U16 => match v {
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            Value::I32(x) => Ok(ComponentValue::U16(*x as u16)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::S32 => match v {
            Value::I32(x) => Ok(ComponentValue::S32(*x)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::U32 => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => Ok(ComponentValue::U32(*x as u32)),
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::S64 => match v {
            Value::I64(x) => Ok(ComponentValue::S64(*x)),
            _ => Err(flat_shape_mismatch("i64", v)),
        },
        LeafKind::U64 => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I64(x) => Ok(ComponentValue::U64(*x as u64)),
            _ => Err(flat_shape_mismatch("i64", v)),
        },
        LeafKind::F32 => match v {
            Value::F32(x) => Ok(ComponentValue::F32(*x)),
            _ => Err(flat_shape_mismatch("f32", v)),
        },
        LeafKind::F64 => match v {
            Value::F64(x) => Ok(ComponentValue::F64(*x)),
            _ => Err(flat_shape_mismatch("f64", v)),
        },
        LeafKind::Char => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let scalar = *x as u32;
                char::from_u32(scalar)
                    .map(ComponentValue::Char)
                    .ok_or(RuntimeError::Canonical(CanonError::InvalidChar(scalar)))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::Flags(labels) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let bits = *x as u32;
                let mut set = Vec::new();
                for (i, decl) in labels.iter().enumerate() {
                    if (bits >> i) & 1 == 1 {
                        set.push(decl.clone());
                    }
                }
                Ok(ComponentValue::Flags(set))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::Enum(cases) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let idx = *x as u32;
                let case = cases.get(idx as usize).cloned().ok_or(
                    RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "enum discriminant within declared range",
                        found: "enum discriminant out of range",
                    }),
                )?;
                Ok(ComponentValue::Enum {
                    case,
                    case_index: idx,
                })
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        // Wall 15: plan-executor's lift adopts the wire's i32 as
        // either a live STD-canon-ABI handle or a fresh M6-mode rep.
        // See `ResourceCtx::adopt_wire_handle` for the disambiguation.
        LeafKind::Own(target) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let raw = *x as u32;
                let handle = resources.adopt_wire_handle_pub(*target, raw)?;
                Ok(ComponentValue::Own(handle))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::Borrow(target) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let raw = *x as u32;
                let handle = resources.adopt_wire_handle_pub(*target, raw)?;
                Ok(ComponentValue::Borrow(handle))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        // R3-Lower G7 Phase 2 (2026-08-13): id-keyed own/borrow lift.
        // Mirrors the by-target arm but drives `adopt_wire_handle_by_id_pub`
        // with the id resolved at plan-build time.
        LeafKind::OwnById(id) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let raw = *x as u32;
                let handle = resources.adopt_wire_handle_by_id_pub(*id, raw)?;
                Ok(ComponentValue::Own(handle))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        LeafKind::BorrowById(id) => match v {
            #[allow(clippy::cast_sign_loss)]
            Value::I32(x) => {
                let raw = *x as u32;
                let handle = resources.adopt_wire_handle_by_id_pub(*id, raw)?;
                Ok(ComponentValue::Borrow(handle))
            }
            _ => Err(flat_shape_mismatch("i32", v)),
        },
        // R4 memfull leaves are handled by the top-of-fn early returns
        // above (which consume TWO slots each); reaching this arm
        // means the top-of-fn match's wildcard fell through with a
        // memfull kind — invariant break.
        LeafKind::ListU8
        | LeafKind::String(_)
        | LeafKind::ListScalar { .. }
        | LeafKind::ListOwn { .. }
        | LeafKind::ListBorrow { .. } => Err(RuntimeError::Unsupported(
            "plan lift_leaf: memfull leaf reached single-slot dispatch path — \
             the top-of-fn early return should have handled it"
                .into(),
        )),
    }
}

fn flat_shape_mismatch(expected: &'static str, v: &Value) -> RuntimeError {
    let _ = v;
    RuntimeError::Canonical(CanonError::TypeMismatch {
        expected,
        found: "non-matching flat slot",
    })
}

/// R4 helper: consume two flat i32 slots at `cursor` (advancing it by
/// 2), returning the canonical `(ptr, second)` pair every memfull
/// leaf's wire carries. Refuses non-i32 slots — the canonical ABI
/// header slots are always i32.
fn lift_pair_i32(
    host_results: &[Value],
    cursor: &mut usize,
) -> Result<(u32, u32), RuntimeError> {
    let need_end = cursor.saturating_add(2);
    if need_end > host_results.len() {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: need_end,
            found: host_results.len(),
        }));
    }
    let start = *cursor;
    *cursor = need_end;
    let ptr = match host_results[start] {
        Value::I32(x) => {
            #[allow(clippy::cast_sign_loss)]
            (x as u32)
        }
        _ => return Err(flat_shape_mismatch("i32 (ptr)", &host_results[start])),
    };
    let second = match host_results[start + 1] {
        Value::I32(x) => {
            #[allow(clippy::cast_sign_loss)]
            (x as u32)
        }
        _ => return Err(flat_shape_mismatch("i32 (count/tagged)", &host_results[start + 1])),
    };
    Ok((ptr, second))
}

// -----------------------------------------------------------------------------
// R3-Lower — guest → host trampoline direction.
// -----------------------------------------------------------------------------
//
// These two helpers mirror `lower_via_plan` / `lift_via_plan` for the
// reverse crossing. The wiring at
// `crate::mint_host_callback_handle_with_local` /
// `crate::mint_host_callback_handle_memfull` (guest → host callback
// trampolines) currently walks `marshal::lift_flat_component_value_memfree`
// / `marshal::lower_flat_component_value_memfree` per aggregate param /
// result — the interpreter tree-walk that R3 already replaced for the
// export direction. The plan-shaped analogs live here so the trampoline
// mint sites can consult a per-trampoline `Option<Arc<MarshalPlan>>` and
// bypass the interpreter walker on the plan-covered surface.
//
// The R3 covered surface applies identically in this direction — the
// same `try_build` returns `Some(plan)` iff every param and (optional)
// result classifies to the R3 scalar / record / tuple / flags / enum /
// variant / option / result / own / borrow subset. Everything else
// (memory-mode `string`, `list<T>`, `stream`, `future`, ...) surfaces as
// `None` and the trampoline stays on the interpreter path unchanged.
//
// Wall 27 (ADR-015) compliance: neither helper acquires the resource
// registry lock for anything but a single leaf op (`own` / `borrow`),
// matching `lower_via_plan` / `lift_via_plan` exactly. The trampoline
// invokes the JS host handler between `lift_params_via_plan` and
// `lower_result_via_plan`; no wasmcm-owned guard survives across that
// dispatch because every `with_registry` scope is contained inside a
// leaf op.

/// Execute the plan's lift path over the flat `guest_params` a `canon
/// lower` trampoline received, producing the `Vec<ComponentValue>` the
/// host callback handler consumes.
///
/// This is the R3-Lower analog of [`lower_via_plan`] — same plan-covered
/// surface, reverse direction. On the export direction the host has a
/// `Vec<ComponentValue>` and needs a flat wire; here the guest handed a
/// flat wire and the host needs a `Vec<ComponentValue>` (one entry per
/// declared param).
///
/// The `guest_params` slice MUST equal `plan.params_flat_width` in
/// length; a mismatch surfaces as [`CanonError::FlatArityMismatch`]
/// because the guest and plan disagree about the trampoline's wire.
pub(crate) fn lift_params_via_plan(
    plan: &MarshalPlan,
    guest_params: &[Value],
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<ComponentValue>, RuntimeError> {
    if plan.requires_memory {
        return Err(RuntimeError::Unsupported(
            "plan lift_params_via_plan: memfull plan requires MemfullCtx; \
             call lift_params_via_plan_memfull instead"
                .into(),
        ));
    }
    lift_params_via_plan_impl(plan, guest_params, resources, None)
}

/// R4 memfull-aware [`lift_params_via_plan`] — accepts plans built by
/// [`MarshalPlan::try_build_memfull`] which may include R4 memfull
/// leaves. The [`MemfullCtx`] MUST be the same one the memfull mint
/// captured for this trampoline: same engine handle, same memory,
/// same string encoding — otherwise the lift can end up reading
/// stale bytes or the wrong instance's memory.
///
/// Wall 27 (ADR-015) discipline: the R4 memfull leaves invoke
/// `engine.memory_read` (and, on the lower side, `engine.call` for
/// `cabi_realloc`). Both are engine RPCs and neither acquires the
/// wasmcm resource-registry lock, so the routing rule stays: no
/// wasmcm-owned guard survives across the JS host dispatch. See the
/// module-doc "R4 memfull covered surface" section.
pub(crate) fn lift_params_via_plan_memfull(
    plan: &MarshalPlan,
    guest_params: &[Value],
    resources: &mut ResourceCtx<'_>,
    mem_ctx: MemfullCtx<'_>,
) -> Result<Vec<ComponentValue>, RuntimeError> {
    lift_params_via_plan_impl(plan, guest_params, resources, Some(&mem_ctx))
}

fn lift_params_via_plan_impl(
    plan: &MarshalPlan,
    guest_params: &[Value],
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<Vec<ComponentValue>, RuntimeError> {
    if guest_params.len() != plan.params_flat_width {
        return Err(RuntimeError::Canonical(CanonError::FlatArityMismatch {
            expected: plan.params_flat_width,
            found: guest_params.len(),
        }));
    }
    let mut out = Vec::with_capacity(plan.params.len());
    let mut slot_cursor = 0usize;
    for ops in &plan.params {
        let mut op_cursor = 0usize;
        let v = lift_step(
            ops,
            &mut op_cursor,
            guest_params,
            &mut slot_cursor,
            resources,
            mem_ctx,
        )?;
        // Every param's op sequence is self-contained (its topmost
        // ops open exactly one aggregate frame — or is a single
        // `Leaf` — and the recursive `lift_step` consumes it in one
        // pass). An op-cursor short of `ops.len()` here signals a
        // plan-builder invariant break: a param sequence with a
        // stray tail op past the balanced Enter/Leave brackets.
        debug_assert_eq!(
            op_cursor,
            ops.len(),
            "plan lift_params: per-param op cursor unbalanced ({} of {})",
            op_cursor,
            ops.len()
        );
        out.push(v);
    }
    debug_assert_eq!(
        slot_cursor,
        guest_params.len(),
        "plan lift_params: slot cursor unbalanced across params \
         (consumed {} of {})",
        slot_cursor,
        guest_params.len()
    );
    Ok(out)
}

/// Execute the plan's lower path over the single [`ComponentValue`] the
/// host callback handler produced, yielding the flat wire the guest's
/// `canon lower` trampoline hands back on return.
///
/// This is the R3-Lower analog of [`lift_via_plan`] — same plan-covered
/// surface, reverse direction. On the export direction the plan's
/// result path folded a flat wire into a `ComponentValue`; here the
/// plan's result path unfolds a `ComponentValue` back onto that flat
/// wire.
///
/// Callers MUST NOT invoke this helper for a plan with `result = None`;
/// a no-result func's return path is empty and doesn't need a lower
/// pass at all. If it happens anyway the helper surfaces
/// [`CanonError::TypeMismatch`] rather than silently emitting an empty
/// vec — the trampoline should never reach this branch by construction.
pub(crate) fn lower_result_via_plan(
    plan: &MarshalPlan,
    host_result: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
) -> Result<Vec<Value>, RuntimeError> {
    if plan.requires_memory {
        return Err(RuntimeError::Unsupported(
            "plan lower_result_via_plan: memfull plan requires MemfullCtx; \
             call lower_result_via_plan_memfull instead"
                .into(),
        ));
    }
    lower_result_via_plan_impl(plan, host_result, resources, None)
}

/// R4 memfull-aware [`lower_result_via_plan`]. Same wall-27 discipline
/// as [`lift_params_via_plan_memfull`].
pub(crate) fn lower_result_via_plan_memfull(
    plan: &MarshalPlan,
    host_result: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
    mem_ctx: MemfullCtx<'_>,
) -> Result<Vec<Value>, RuntimeError> {
    lower_result_via_plan_impl(plan, host_result, resources, Some(&mem_ctx))
}

fn lower_result_via_plan_impl(
    plan: &MarshalPlan,
    host_result: &ComponentValue,
    resources: &mut ResourceCtx<'_>,
    mem_ctx: Option<&MemfullCtx<'_>>,
) -> Result<Vec<Value>, RuntimeError> {
    let Some(result_ops) = plan.result.as_deref() else {
        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
            expected: "func with a declared result",
            found: "no-result func handed a value to lower",
        }));
    };
    let mut out = Vec::with_capacity(plan.result_flat_width);
    lower_one(result_ops, host_result, &mut out, resources, mem_ctx)?;
    debug_assert_eq!(
        out.len(),
        plan.result_flat_width,
        "plan lower_result: emitted {} slots vs plan.result_flat_width {}",
        out.len(),
        plan.result_flat_width
    );
    Ok(out)
}

// -----------------------------------------------------------------------------
// Tests.
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    //! Round-trip tests for the R3 / R3-Lower plan helpers.
    //!
    //! Each test builds a synthetic [`FuncType`], compiles the plan,
    //! constructs an owned [`InstanceResources`] with an empty registry
    //! (no `own` / `borrow` arms are exercised here — that surface
    //! needs the runtime's resource-table machinery), then walks a
    //! value through both directions:
    //!
    //! - `lower_via_plan` (host → guest params) → `lift_params_via_plan`
    //!   MUST reproduce the input `Vec<ComponentValue>` bit-identically.
    //! - `lower_result_via_plan` (host → guest result) →
    //!   `lift_via_plan` MUST reproduce the input `ComponentValue`
    //!   bit-identically.
    //!
    //! These prove the two direction-pairs are exact inverses on the
    //! plan-covered surface — the invariant that lets the trampoline
    //! mint sites swap `marshal::lift_flat_component_value_memfree` for
    //! `lift_params_via_plan` without changing observable semantics.
    #![allow(clippy::too_many_lines)]

    use super::*;
    use alloc::collections::{BTreeMap, BTreeSet};
    use alloc::string::ToString;
    use alloc::sync::Arc;
    use alloc::vec;
    use wasmcm_ir::{Component, DefValType, FuncType, PrimValType, TypeDef, TypeIdx, ValType};

    fn empty_resources() -> crate::InstanceResources {
        let registry: crate::SharedResourceRegistry =
            Arc::new(crate::nospin::Mutex::new(crate::CanonResourceRegistry {
                tables: BTreeMap::new(),
                owner: wasmcm_resources::InstanceOwner::new(0),
                error_contexts: crate::ErrorContextTable::new(),
                futures: crate::FutureTable::default(),
                waitable_sets: crate::WaitableSetTable::default(),
                streams: crate::StreamTable::default(),
            }));
        crate::InstanceResources {
            registry,
            owner: wasmcm_resources::InstanceOwner::new(0),
            type_idx_to_id: Arc::new(BTreeMap::new()),
            types_with_rep_import: Arc::new(BTreeSet::new()),
            // nm3 imported-resource-drop observer (main @b633bc5).
            // Test-only synthesizer path — empty map is sufficient
            // (no imported-drop observers to fire in the plan-emit
            // tests here).
            imported_drop_observers: Arc::new(
                crate::nospin::Mutex::new(BTreeMap::new()),
            ),
        }
    }

    /// Build a `FuncType` from raw `(label, ValType)` params + optional
    /// result, using `comp.strings` for label interning so the plan
    /// builder can resolve them at build time.
    fn func_ty(
        comp: &mut Component,
        params: &[(&str, ValType)],
        result: Option<ValType>,
    ) -> FuncType {
        let params_boxed: alloc::boxed::Box<[_]> = params
            .iter()
            .map(|(name, vt)| (comp.strings.intern(name), vt.clone()))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        FuncType {
            params: params_boxed,
            result,
            is_async: false,
        }
    }

    /// Sanity check the invariant every subsequent test relies on:
    /// [`lower_via_plan`] and [`lift_params_via_plan`] agree on the
    /// flat wire for the scalar arm — the smallest possible plan.
    #[test]
    fn scalar_params_round_trip() {
        let mut comp = Component::empty(0);
        let ft = func_ty(
            &mut comp,
            &[
                ("a", ValType::Prim(PrimValType::U32)),
                ("b", ValType::Prim(PrimValType::S64)),
                ("c", ValType::Prim(PrimValType::F32)),
                ("d", ValType::Prim(PrimValType::Bool)),
            ],
            None,
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("scalar plan builds")
            .expect("scalar plan is covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };

        let inputs = vec![
            ComponentValue::U32(0xDEAD_BEEF),
            ComponentValue::S64(-42),
            ComponentValue::F32(3.5),
            ComponentValue::Bool(true),
        ];
        let lowered =
            lower_via_plan(&plan, &inputs, &mut ctx).expect("lower_via_plan on scalars");
        assert_eq!(lowered.len(), plan.params_flat_width());
        let recovered =
            lift_params_via_plan(&plan, &lowered, &mut ctx).expect("lift_params_via_plan");
        assert_eq!(inputs, recovered, "scalar params round-trip must be exact");
    }

    /// Record + tuple + flags + enum round-trip through both
    /// directions — the R3 aggregate surface that R3-Lower must
    /// bit-preserve on the trampoline path.
    #[test]
    fn aggregate_params_round_trip() {
        let mut comp = Component::empty(0);
        // record { x: u32, y: s32 }
        let name_x = comp.strings.intern("x");
        let name_y = comp.strings.intern("y");
        let rec_ty = TypeDef::Defined(DefValType::Record(
            vec![
                wasmcm_ir::RecordField {
                    name: name_x,
                    ty: ValType::Prim(PrimValType::U32),
                },
                wasmcm_ir::RecordField {
                    name: name_y,
                    ty: ValType::Prim(PrimValType::S32),
                },
            ]
            .into_boxed_slice(),
        ));
        comp.types.push(rec_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(0)));
        let rec_idx = TypeIdx(0);
        // tuple<f64, u8>
        let tup_ty = TypeDef::Defined(DefValType::Tuple(
            vec![
                ValType::Prim(PrimValType::F64),
                ValType::Prim(PrimValType::U8),
            ]
            .into_boxed_slice(),
        ));
        comp.types.push(tup_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(1)));
        let tup_idx = TypeIdx(1);
        // flags { r, w, x }
        let flag_r = comp.strings.intern("r");
        let flag_w = comp.strings.intern("w");
        let flag_x = comp.strings.intern("x");
        let flags_ty = TypeDef::Defined(DefValType::Flags(
            vec![flag_r, flag_w, flag_x].into_boxed_slice(),
        ));
        comp.types.push(flags_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(2)));
        let flags_idx = TypeIdx(2);
        // enum { red, green, blue }
        let en_red = comp.strings.intern("red");
        let en_green = comp.strings.intern("green");
        let en_blue = comp.strings.intern("blue");
        let enum_ty = TypeDef::Defined(DefValType::Enum(
            vec![en_red, en_green, en_blue].into_boxed_slice(),
        ));
        comp.types.push(enum_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(3)));
        let enum_idx = TypeIdx(3);

        let ft = func_ty(
            &mut comp,
            &[
                ("r", ValType::Ref(rec_idx)),
                ("t", ValType::Ref(tup_idx)),
                ("f", ValType::Ref(flags_idx)),
                ("e", ValType::Ref(enum_idx)),
            ],
            None,
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("aggregate plan builds")
            .expect("aggregate plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };

        let inputs = vec![
            ComponentValue::Record(vec![
                ("x".to_string(), ComponentValue::U32(0x1234_5678)),
                ("y".to_string(), ComponentValue::S32(-99)),
            ]),
            ComponentValue::Tuple(vec![
                ComponentValue::F64(2.718281828),
                ComponentValue::U8(255),
            ]),
            ComponentValue::Flags(vec!["r".to_string(), "x".to_string()]),
            ComponentValue::Enum {
                case: "green".to_string(),
                case_index: 1,
            },
        ];

        let lowered =
            lower_via_plan(&plan, &inputs, &mut ctx).expect("lower_via_plan aggregates");
        assert_eq!(lowered.len(), plan.params_flat_width());
        let recovered =
            lift_params_via_plan(&plan, &lowered, &mut ctx).expect("lift_params_via_plan");
        assert_eq!(inputs, recovered, "aggregate round-trip must be exact");
    }

    /// `option<u32>` params + result — both `some` and `none` arms —
    /// through the R3.1 variant-frame path in both directions.
    #[test]
    fn option_result_round_trips() {
        let mut comp = Component::empty(0);
        let opt_ty = TypeDef::Defined(DefValType::Option(alloc::boxed::Box::new(
            ValType::Prim(PrimValType::U32),
        )));
        comp.types.push(opt_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(0)));
        let opt_idx = TypeIdx(0);
        let ft = func_ty(
            &mut comp,
            &[("in", ValType::Ref(opt_idx))],
            Some(ValType::Ref(opt_idx)),
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("option plan builds")
            .expect("option plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };

        // arm — some(x)
        {
            let arg =
                ComponentValue::Option(Some(alloc::boxed::Box::new(ComponentValue::U32(7))));
            let lowered =
                lower_via_plan(&plan, &[arg.clone()], &mut ctx).expect("lower option-some");
            let recovered = lift_params_via_plan(&plan, &lowered, &mut ctx)
                .expect("lift option-some param");
            assert_eq!(recovered, vec![arg.clone()], "option-some param round-trip");
            // Also exercise the result direction.
            let lowered_r =
                lower_result_via_plan(&plan, &arg, &mut ctx).expect("lower option-some result");
            let recovered_r = lift_via_plan(&plan, &lowered_r, &mut ctx)
                .expect("lift option-some result")
                .expect("plan result present");
            assert_eq!(recovered_r, arg, "option-some result round-trip");
        }

        // arm — none
        {
            let arg = ComponentValue::Option(None);
            let lowered =
                lower_via_plan(&plan, &[arg.clone()], &mut ctx).expect("lower option-none");
            let recovered = lift_params_via_plan(&plan, &lowered, &mut ctx)
                .expect("lift option-none param");
            assert_eq!(recovered, vec![arg.clone()]);
            let lowered_r = lower_result_via_plan(&plan, &arg, &mut ctx)
                .expect("lower option-none result");
            let recovered_r = lift_via_plan(&plan, &lowered_r, &mut ctx)
                .expect("lift option-none result")
                .expect("plan result present");
            assert_eq!(recovered_r, arg);
        }
    }

    /// `result<u32, s32>` — both `ok` and `err` arms — through the
    /// R3.1 variant-frame path in both directions.
    #[test]
    fn result_shape_round_trip() {
        let mut comp = Component::empty(0);
        let res_ty = TypeDef::Defined(DefValType::Result {
            ok: Some(alloc::boxed::Box::new(ValType::Prim(PrimValType::U32))),
            err: Some(alloc::boxed::Box::new(ValType::Prim(PrimValType::S32))),
        });
        comp.types.push(res_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(0)));
        let res_idx = TypeIdx(0);
        let ft = func_ty(
            &mut comp,
            &[("in", ValType::Ref(res_idx))],
            Some(ValType::Ref(res_idx)),
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("result plan builds")
            .expect("result plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };

        for arg in [
            ComponentValue::Result(Ok(Some(alloc::boxed::Box::new(ComponentValue::U32(11))))),
            ComponentValue::Result(Err(Some(alloc::boxed::Box::new(ComponentValue::S32(-7))))),
        ] {
            let lowered =
                lower_via_plan(&plan, &[arg.clone()], &mut ctx).expect("lower result param");
            let recovered_p = lift_params_via_plan(&plan, &lowered, &mut ctx)
                .expect("lift result param");
            assert_eq!(recovered_p, vec![arg.clone()], "result param round-trip");
            let lowered_r = lower_result_via_plan(&plan, &arg, &mut ctx)
                .expect("lower result result");
            let recovered_r = lift_via_plan(&plan, &lowered_r, &mut ctx)
                .expect("lift result result")
                .expect("plan result present");
            assert_eq!(recovered_r, arg, "result result round-trip");
        }
    }

    /// A no-result func with only params. [`lower_result_via_plan`]
    /// must NOT be called for it — the helper explicitly guards.
    #[test]
    fn lower_result_via_plan_rejects_no_result_plan() {
        let mut comp = Component::empty(0);
        let ft = func_ty(&mut comp, &[("a", ValType::Prim(PrimValType::U32))], None);
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("plan builds")
            .expect("plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };
        let err = lower_result_via_plan(&plan, &ComponentValue::U32(0), &mut ctx)
            .expect_err("no-result plan must reject lower_result_via_plan");
        match err {
            RuntimeError::Canonical(CanonError::TypeMismatch { .. }) => {}
            other => panic!("unexpected error variant: {other:?}"),
        }
    }

    /// A wire-arity mismatch on the guest → host lift side must
    /// surface as [`CanonError::FlatArityMismatch`], not a silent
    /// underread that leaves stale values in the flat cursor.
    #[test]
    fn lift_params_via_plan_rejects_wire_arity_mismatch() {
        let mut comp = Component::empty(0);
        let ft = func_ty(
            &mut comp,
            &[
                ("a", ValType::Prim(PrimValType::U32)),
                ("b", ValType::Prim(PrimValType::U32)),
            ],
            None,
        );
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("plan builds")
            .expect("plan covered");
        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };
        // Two params of `u32` demand two flat i32 slots. Handing one
        // slot must be rejected up front.
        let too_short = vec![Value::I32(1)];
        let err = lift_params_via_plan(&plan, &too_short, &mut ctx)
            .expect_err("wire-arity mismatch must be rejected");
        match err {
            RuntimeError::Canonical(CanonError::FlatArityMismatch { expected, found }) => {
                assert_eq!(expected, 2);
                assert_eq!(found, 1);
            }
            other => panic!("unexpected error variant: {other:?}"),
        }
    }

    /// R3-Lower G7 regression (2026-08-13): interface-local `TypeIdx`
    /// resolves via `try_build_with_local` but errors via `try_build`.
    #[test]
    fn try_build_with_local_accepts_interface_scoped_ref() {
        let mut comp = Component::empty(0);
        let name_x = comp.strings.intern("x");
        let name_y = comp.strings.intern("y");

        let iface_local_record = TypeDef::Defined(DefValType::Record(
            vec![
                wasmcm_ir::RecordField {
                    name: name_x,
                    ty: ValType::Prim(PrimValType::U32),
                },
                wasmcm_ir::RecordField {
                    name: name_y,
                    ty: ValType::Prim(PrimValType::S32),
                },
            ]
            .into_boxed_slice(),
        ));

        let mut local_types: Vec<Option<TypeDef>> = vec![None; 43];
        local_types[42] = Some(iface_local_record);

        let ft = func_ty(&mut comp, &[("desc", ValType::Ref(TypeIdx(42)))], None);

        let outer_only_err = MarshalPlan::try_build(&comp, &ft)
            .expect_err("outer-only build must error on interface-local Ref");
        match outer_only_err {
            RuntimeError::Unsupported(msg) => {
                assert!(
                    msg.contains("42"),
                    "diagnostic must name the missing TypeIdx: {msg:?}"
                );
            }
            other => panic!("unexpected error variant: {other:?}"),
        }

        let plan =
            MarshalPlan::try_build_with_local(&comp, &ft, Some(&local_types), None, None)
                .expect("local-aware build must succeed")
                .expect("local-aware build must produce a plan");
        assert_eq!(plan.params_flat_width(), 2);
        assert_eq!(plan.result_flat_width(), 0);

        let resources = empty_resources();
        let mut ctx = ResourceCtx {
            resources: &resources,
            local_to_outer_res: None,
        };
        let inputs = vec![ComponentValue::Record(vec![
            ("x".to_string(), ComponentValue::U32(0x1234_5678)),
            ("y".to_string(), ComponentValue::S32(-42)),
        ])];
        let lowered = lower_via_plan(&plan, &inputs, &mut ctx)
            .expect("lower interface-local record via local-aware plan");
        assert_eq!(lowered.len(), plan.params_flat_width());
        let recovered = lift_params_via_plan(&plan, &lowered, &mut ctx)
            .expect("lift interface-local record via local-aware plan");
        assert_eq!(
            inputs, recovered,
            "interface-local record round-trip via local-aware plan"
        );
    }

    /// The `try_build` wrapper must be byte-identical to a
    /// `try_build_with_local(_, _, None, None, None)` call.
    #[test]
    fn try_build_matches_try_build_with_local_none() {
        let mut comp = Component::empty(0);
        let name_a = comp.strings.intern("a");
        let rec_ty = TypeDef::Defined(DefValType::Record(
            vec![wasmcm_ir::RecordField {
                name: name_a,
                ty: ValType::Prim(PrimValType::U32),
            }]
            .into_boxed_slice(),
        ));
        comp.types.push(rec_ty);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
                0,
            )));

        let ft = func_ty(&mut comp, &[("r", ValType::Ref(TypeIdx(0)))], None);
        let base = MarshalPlan::try_build(&comp, &ft)
            .expect("build succeeds")
            .expect("plan covered");
        let aware = MarshalPlan::try_build_with_local(&comp, &ft, None, None, None)
            .expect("with_local(None) build succeeds")
            .expect("with_local(None) plan covered");
        assert_eq!(base.params_flat_width(), aware.params_flat_width());
        assert_eq!(base.result_flat_width(), aware.result_flat_width());
    }

    /// When a `TypeIdx` resolves in BOTH local and outer scopes, the
    /// plan MUST prefer the local body.
    #[test]
    fn try_build_with_local_prefers_local_over_outer() {
        let mut comp = Component::empty(0);
        let outer_tuple = TypeDef::Defined(DefValType::Tuple(
            vec![
                ValType::Prim(PrimValType::F32),
                ValType::Prim(PrimValType::F32),
            ]
            .into_boxed_slice(),
        ));
        comp.types.push(outer_tuple);
        comp.types_by_idx
            .push(wasmcm_ir::ResolvedRef::new(wasmcm_ir::Origin::Definition(
                0,
            )));

        let local_u64 = TypeDef::Defined(DefValType::Prim(PrimValType::U64));
        let local_types: Vec<Option<TypeDef>> = alloc::vec![Some(local_u64)];

        let ft = func_ty(&mut comp, &[("v", ValType::Ref(TypeIdx(0)))], None);

        let outer_plan = MarshalPlan::try_build(&comp, &ft)
            .expect("outer build succeeds")
            .expect("outer plan covered");
        assert_eq!(outer_plan.params_flat_width(), 2);

        let local_plan =
            MarshalPlan::try_build_with_local(&comp, &ft, Some(&local_types), None, None)
                .expect("local build succeeds")
                .expect("local plan covered");
        assert_eq!(local_plan.params_flat_width(), 1);
    }

    /// R3-Lower G7 Phase 2: `own<T>` addressing an interface-local
    /// slot resolves its `ResourceId` at build time (via the
    /// sentinel local_to_outer preimage) and emits `LeafKind::OwnById`.
    #[test]
    fn try_build_with_local_phase2_bakes_resource_id_for_local_own() {
        let mut comp = Component::empty(0);
        let local_to_outer_res: Vec<Option<TypeIdx>> =
            alloc::vec![Some(TypeIdx(SUBRES_SYNTH_BASE))];
        let resources = empty_resources();

        let own_body = TypeDef::Defined(DefValType::Own(TypeIdx(0)));
        let local_types_with_own: Vec<Option<TypeDef>> = alloc::vec![None, Some(own_body)];
        let ft = func_ty(&mut comp, &[], Some(ValType::Ref(TypeIdx(1))));

        let plan = MarshalPlan::try_build_with_local(
            &comp,
            &ft,
            Some(&local_types_with_own),
            Some(&local_to_outer_res),
            Some(&resources),
        )
        .expect("Phase 2 build must not err")
        .expect(
            "Phase 2 MUST accept own<subresource> under interface scope — the id \
             resolves via local_to_outer sentinel to ResourceId(u32::MAX, 0)",
        );
        assert_eq!(plan.result_flat_width(), 1);
        assert_eq!(plan.params_flat_width(), 0);
    }

    /// Phase 2 refusal: no resolvable id → refuse cleanly.
    #[test]
    fn try_build_with_local_phase2_refuses_own_when_no_id_resolvable() {
        let mut comp = Component::empty(0);
        let local_types: Vec<Option<TypeDef>> =
            alloc::vec![None, Some(TypeDef::Defined(DefValType::Own(TypeIdx(0))))];
        let local_to_outer_res: Vec<Option<TypeIdx>> = alloc::vec![None, None];
        let resources = empty_resources();

        let ft = func_ty(&mut comp, &[], Some(ValType::Ref(TypeIdx(1))));

        let refused = MarshalPlan::try_build_with_local(
            &comp,
            &ft,
            Some(&local_types),
            Some(&local_to_outer_res),
            Some(&resources),
        )
        .expect("build must not err on Phase 2 refusal");
        assert!(
            refused.is_none(),
            "own<T> whose local target has no resolvable id MUST refuse"
        );
    }

    // ---------------------------------------------------------------
    // R4.N Phase 1 (2026-08-13) — build-time acceptance for memfull
    // leaves nested inside variant / option / result payloads. These
    // assert the shape-classifier change only; the full round trip
    // through a `MemfullCtx` is exercised by the
    // `r4n_variant_payload_plan_counter.rs` integration test.
    // ---------------------------------------------------------------

    /// Register a `list<u8>` type at the next unused type index and
    /// return its `TypeIdx`. Helper for the R4.N Phase 1 tests below.
    fn register_list_u8(comp: &mut Component) -> TypeIdx {
        #[allow(clippy::cast_possible_truncation)]
        let idx = comp.types.len() as u32;
        let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Prim(
            PrimValType::U8,
        ))));
        comp.types.push(list_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(idx),
        ));
        TypeIdx(idx)
    }

    /// `option<list<u8>>` — previously an R4.N holdout; now accepted
    /// by `try_build_memfull` and refused by the memfree
    /// `try_build`.
    #[test]
    fn try_build_memfull_accepts_option_with_list_u8_payload() {
        let mut comp = Component::empty(0);
        let list_idx = register_list_u8(&mut comp);
        let opt_ty = TypeDef::Defined(DefValType::Option(alloc::boxed::Box::new(
            ValType::Ref(list_idx),
        )));
        #[allow(clippy::cast_possible_truncation)]
        let opt_idx = TypeIdx(comp.types.len() as u32);
        comp.types.push(opt_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(opt_idx.0),
        ));
        let ft = func_ty(&mut comp, &[("in", ValType::Ref(opt_idx))], None);

        // Pre-R4.N (memfree): refuses.
        assert!(
            MarshalPlan::try_build(&comp, &ft)
                .expect("plan build never errors on well-typed IR")
                .is_none(),
            "memfree try_build must still refuse option<list<u8>>"
        );
        // R4.N Phase 1: try_build_memfull accepts.
        let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
            .expect("plan build never errors on well-typed IR")
            .expect("R4.N Phase 1: option<list<u8>> now covered by try_build_memfull");
        assert!(
            plan.requires_memory(),
            "option<list<u8>> plan must mark requires_memory() so the mint routes through the memfull helpers"
        );
    }

    /// `result<list<u8>, string>` — the natural error-return shape for
    /// `wasi:nn` `session::load(bytes) -> result<own<session>, string>`.
    /// Both payload arms carry a memfull leaf.
    #[test]
    fn try_build_memfull_accepts_result_with_list_u8_and_string() {
        let mut comp = Component::empty(0);
        let list_idx = register_list_u8(&mut comp);
        let res_ty = TypeDef::Defined(DefValType::Result {
            ok: Some(alloc::boxed::Box::new(ValType::Ref(list_idx))),
            err: Some(alloc::boxed::Box::new(ValType::Prim(PrimValType::String))),
        });
        #[allow(clippy::cast_possible_truncation)]
        let res_idx = TypeIdx(comp.types.len() as u32);
        comp.types.push(res_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(res_idx.0),
        ));
        let ft = func_ty(
            &mut comp,
            &[("in", ValType::Ref(res_idx))],
            Some(ValType::Ref(res_idx)),
        );

        assert!(
            MarshalPlan::try_build(&comp, &ft)
                .expect("plan build never errors on well-typed IR")
                .is_none(),
            "memfree try_build must refuse result<list<u8>, string>"
        );
        let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
            .expect("plan build never errors on well-typed IR")
            .expect("R4.N Phase 1: result<list<u8>, string> now covered");
        assert!(plan.requires_memory(), "requires_memory() must be true");
    }

    /// `variant { text(string), count(u32) }` — mixed memfull /
    /// memfree cases join to `[i32 disc, i64 slot0]` (the string's ptr
    /// I32 widens to fit the u32 case's I32 payload joined against the
    /// string's second slot). Round-trip on the same-discriminant arm
    /// is byte-lossless.
    #[test]
    fn try_build_memfull_accepts_variant_with_string_case() {
        let mut comp = Component::empty(0);
        let case_text = comp.strings.intern("text");
        let case_count = comp.strings.intern("count");
        let var_ty = TypeDef::Defined(DefValType::Variant(
            alloc::vec![
                wasmcm_ir::VariantCase {
                    name: case_text,
                    ty: Some(ValType::Prim(PrimValType::String)),
                    refines: None,
                },
                wasmcm_ir::VariantCase {
                    name: case_count,
                    ty: Some(ValType::Prim(PrimValType::U32)),
                    refines: None,
                },
            ]
            .into_boxed_slice(),
        ));
        #[allow(clippy::cast_possible_truncation)]
        let var_idx = TypeIdx(comp.types.len() as u32);
        comp.types.push(var_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(var_idx.0),
        ));
        let ft = func_ty(&mut comp, &[("v", ValType::Ref(var_idx))], None);

        assert!(
            MarshalPlan::try_build(&comp, &ft)
                .expect("plan build never errors")
                .is_none(),
            "memfree try_build must refuse variant carrying a string case"
        );
        let plan = MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
            .expect("plan build never errors")
            .expect("R4.N Phase 1: variant with memfull case now covered");
        assert!(plan.requires_memory(), "requires_memory() must be true");
    }

    // ---------------------------------------------------------------
    // R4.N Phase 2 (2026-08-14) — build-time acceptance for
    // `list<own<T>>` under the G7 baked-ResourceId path. Assert the
    // shape-classifier change only; the full round trip through a
    // `MemfullCtx` is exercised by the
    // `r4n_list_own_plan_counter.rs` integration test.
    // ---------------------------------------------------------------

    /// Register a `TypeDef::Resource(ResourceType::Defined)` at the
    /// next unused index and return its `TypeIdx`. Helper for the
    /// R4.N Phase 2 tests below. The `id` scope stays inside the
    /// non-imported range (`component_scope != u32::MAX`) so the
    /// executor's `wire_of_by_id` / `adopt_wire_handle_by_id` path
    /// takes the defined-arm branch (matching the trampoline site
    /// this test targets).
    fn register_defined_resource(comp: &mut Component, id_slot: u32) -> TypeIdx {
        use wasmcm_ir::{DefinedResource, ResourceId, ResourceType};
        #[allow(clippy::cast_possible_truncation)]
        let idx = comp.types.len() as u32;
        let td = TypeDef::Resource(ResourceType::Defined(DefinedResource {
            id: ResourceId::new(0, id_slot),
            rep: wasmcm_ir::CoreValType::I32,
            dtor: None,
        }));
        comp.types.push(td);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(idx),
        ));
        TypeIdx(idx)
    }

    /// Register a `list<own<T>>` type at the next unused index. Helper.
    fn register_list_own(comp: &mut Component, own_target: TypeIdx) -> TypeIdx {
        #[allow(clippy::cast_possible_truncation)]
        let own_idx = comp.types.len() as u32;
        let own_ty = TypeDef::Defined(DefValType::Own(own_target));
        comp.types.push(own_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(own_idx),
        ));
        #[allow(clippy::cast_possible_truncation)]
        let list_idx = comp.types.len() as u32;
        let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
            TypeIdx(own_idx),
        ))));
        comp.types.push(list_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(list_idx),
        ));
        TypeIdx(list_idx)
    }

    /// R4.N Phase 2b (2026-08-14) helper: register a `list<borrow<T>>`
    /// type at the next unused index. Sibling of `register_list_own`.
    fn register_list_borrow(comp: &mut Component, borrow_target: TypeIdx) -> TypeIdx {
        #[allow(clippy::cast_possible_truncation)]
        let borrow_idx = comp.types.len() as u32;
        let borrow_ty = TypeDef::Defined(DefValType::Borrow(borrow_target));
        comp.types.push(borrow_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(borrow_idx),
        ));
        #[allow(clippy::cast_possible_truncation)]
        let list_idx = comp.types.len() as u32;
        let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
            TypeIdx(borrow_idx),
        ))));
        comp.types.push(list_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(list_idx),
        ));
        TypeIdx(list_idx)
    }

    /// `func(handles: list<own<T>>) -> u32` under the G7 baked-ResourceId
    /// path. `try_build_memfull_with_local` accepts and the built plan
    /// marks `requires_memory` (the executor needs `MemfullCtx` to
    /// read / write the per-element handle buffer in guest memory).
    ///
    /// The `try_build` (outer-only, memfree) and `try_build_memfull`
    /// (memfull but no local_types) paths BOTH refuse — Phase 2's
    /// coverage is scoped to the trampoline path only, matching the
    /// baked-ResourceId `OwnById` leaf's discipline.
    #[test]
    fn try_build_memfull_with_local_accepts_list_own() {
        let mut comp = Component::empty(0);
        let res_idx = register_defined_resource(&mut comp, 0);
        let list_own_idx = register_list_own(&mut comp, res_idx);
        // Local types slot 0 → the resource body. Slot 1 → own<0>.
        // Slot 2 → list<own<0>>. Match by outer index; the plan builder
        // consults `local_types` first when resolving Refs.
        let local_types: Vec<Option<TypeDef>> = alloc::vec![
            Some(TypeDef::clone(comp.types.get(res_idx.0 as usize).unwrap())),
            Some(TypeDef::clone(
                comp.types.get(res_idx.0 as usize + 1).unwrap()
            )),
            Some(TypeDef::clone(
                comp.types.get(list_own_idx.0 as usize).unwrap()
            )),
        ];
        let resources = empty_resources();
        let ft = func_ty(
            &mut comp,
            &[("handles", ValType::Ref(list_own_idx))],
            Some(ValType::Prim(PrimValType::U32)),
        );
        // Pre-Phase-2 (memfree, outer-only): refuses.
        assert!(
            MarshalPlan::try_build(&comp, &ft)
                .expect("plan build never errors on well-typed IR")
                .is_none(),
            "memfree try_build must still refuse list<own<T>>"
        );
        // Memfull without local_types: still refuses (the baked-id path
        // requires the interface's local type space).
        assert!(
            MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
                .expect("plan build never errors on well-typed IR")
                .is_none(),
            "memfull try_build (no local_types) must refuse list<own<T>>; \
             baked-ResourceId path requires local_types"
        );
        // R4.N Phase 2: try_build_memfull_with_local accepts.
        let plan = MarshalPlan::try_build_memfull_with_local(
            &comp,
            &ft,
            StringEncoding::Utf8,
            Some(&local_types),
            None,
            Some(&resources),
        )
        .expect("plan build never errors on well-typed IR")
        .expect(
            "R4.N Phase 2: list<own<T>> now covered by try_build_memfull_with_local under \
             the baked-ResourceId path",
        );
        assert!(
            plan.requires_memory(),
            "list<own<T>> plan must mark requires_memory() so the mint routes through \
             the memfull helpers"
        );
        // The wire is [ptr, count] for the params side + [i32 checksum]
        // for the result — 2 + 1 = 3 flat slots split as (2, 1).
        assert_eq!(plan.params_flat_width(), 2);
        assert_eq!(plan.result_flat_width(), 1);
    }

    /// Phase 2 refusal: `list<own<T>>` where the target `own<T>`'s
    /// `ResourceId` cannot resolve (no local body, no local_to_outer
    /// preimage, no outer `resources.resource_id` hit) must refuse
    /// cleanly so the interpreter takes over. Mirrors the bare `Own`
    /// leaf's Phase 2 refusal discipline (see
    /// [`try_build_with_local_phase2_refuses_own_when_no_id_resolvable`]).
    #[test]
    fn try_build_memfull_with_local_refuses_list_own_when_no_id_resolvable() {
        let mut comp = Component::empty(0);
        // Type 0: own<TypeIdx(99)> where 99 has no local body and no
        // outer resolution.
        let own_ty = TypeDef::Defined(DefValType::Own(TypeIdx(99)));
        comp.types.push(own_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(0),
        ));
        // Type 1: list<own<99>>.
        let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
            TypeIdx(0),
        ))));
        comp.types.push(list_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(1),
        ));
        let list_idx = TypeIdx(1);
        // local_types populated (activates the G7 baked-id path) but
        // no resource body at slot 99.
        let mut local_types: Vec<Option<TypeDef>> = alloc::vec![None; 100];
        // Slot 0 = own<99>; slot 1 = list<own<99>>. The plan reads
        // both when resolving.
        local_types[0] = Some(TypeDef::Defined(DefValType::Own(TypeIdx(99))));
        local_types[1] = Some(TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(
            ValType::Ref(TypeIdx(0)),
        ))));
        let resources = empty_resources();
        let ft = func_ty(&mut comp, &[("h", ValType::Ref(list_idx))], None);
        let refused = MarshalPlan::try_build_memfull_with_local(
            &comp,
            &ft,
            StringEncoding::Utf8,
            Some(&local_types),
            None,
            Some(&resources),
        )
        .expect("plan build must not err on Phase 2 refusal");
        assert!(
            refused.is_none(),
            "list<own<T>> whose target has no resolvable ResourceId MUST refuse"
        );
    }

    /// G12 discipline (post-B1.1): every LeafKind variant that
    /// `push_list_ops` can emit MUST be sized correctly by
    /// `leaf_flat_width`. If the ListOwn / ListBorrow variants are
    /// landed but their widths aren't added, the plan's
    /// `params_flat_width` / `result_flat_width` counters go stale
    /// and the mint-time wire-arity check misses the mismatch. This
    /// test regression-guards that every list-family leaf reports
    /// width 2.
    #[test]
    fn leaf_flat_width_list_family_is_two() {
        use wasmcm_ir::ResourceId;
        assert_eq!(leaf_flat_width(&LeafKind::ListU8), 2);
        assert_eq!(
            leaf_flat_width(&LeafKind::String(StringEncoding::Utf8)),
            2
        );
        assert_eq!(
            leaf_flat_width(&LeafKind::ListScalar {
                elem_prim: PrimValType::U32,
                elem_size: 4,
                elem_align: 4,
            }),
            2
        );
        assert_eq!(
            leaf_flat_width(&LeafKind::ListOwn {
                resource_id: ResourceId::new(0, 0),
            }),
            2
        );
        assert_eq!(
            leaf_flat_width(&LeafKind::ListBorrow {
                resource_id: ResourceId::new(0, 0),
            }),
            2
        );
    }

    // ---------------------------------------------------------------
    // R4.N Phase 2b (2026-08-14) — build-time acceptance for
    // `list<borrow<T>>` under the G7 baked-ResourceId path. Mirrors
    // the Phase 2 `list<own<T>>` acceptance tests above.
    // ---------------------------------------------------------------

    /// `func(handles: list<borrow<T>>) -> u32` under the G7 baked-ResourceId
    /// path. `try_build_memfull_with_local` accepts and the built plan
    /// marks `requires_memory` (the executor needs `MemfullCtx` to
    /// read / write the per-element handle buffer in guest memory).
    ///
    /// The `try_build` (outer-only, memfree) and `try_build_memfull`
    /// (memfull but no local_types) paths BOTH refuse — Phase 2b's
    /// coverage is scoped to the trampoline path only, matching the
    /// baked-ResourceId `BorrowById` leaf's discipline and mirroring
    /// Phase 2's `ListOwn` restrictions.
    #[test]
    fn try_build_memfull_with_local_accepts_list_borrow() {
        let mut comp = Component::empty(0);
        let res_idx = register_defined_resource(&mut comp, 0);
        let list_borrow_idx = register_list_borrow(&mut comp, res_idx);
        // Local types slot 0 → the resource body. Slot 1 → borrow<0>.
        // Slot 2 → list<borrow<0>>. Match by outer index; the plan builder
        // consults `local_types` first when resolving Refs.
        let local_types: Vec<Option<TypeDef>> = alloc::vec![
            Some(TypeDef::clone(comp.types.get(res_idx.0 as usize).unwrap())),
            Some(TypeDef::clone(
                comp.types.get(res_idx.0 as usize + 1).unwrap()
            )),
            Some(TypeDef::clone(
                comp.types.get(list_borrow_idx.0 as usize).unwrap()
            )),
        ];
        let resources = empty_resources();
        let ft = func_ty(
            &mut comp,
            &[("handles", ValType::Ref(list_borrow_idx))],
            Some(ValType::Prim(PrimValType::U32)),
        );
        // Pre-Phase-2b (memfree, outer-only): refuses.
        assert!(
            MarshalPlan::try_build(&comp, &ft)
                .expect("plan build never errors on well-typed IR")
                .is_none(),
            "memfree try_build must still refuse list<borrow<T>>"
        );
        // Memfull without local_types: still refuses (the baked-id path
        // requires the interface's local type space).
        assert!(
            MarshalPlan::try_build_memfull(&comp, &ft, StringEncoding::Utf8)
                .expect("plan build never errors on well-typed IR")
                .is_none(),
            "memfull try_build (no local_types) must refuse list<borrow<T>>; \
             baked-ResourceId path requires local_types"
        );
        // R4.N Phase 2b: try_build_memfull_with_local accepts.
        let plan = MarshalPlan::try_build_memfull_with_local(
            &comp,
            &ft,
            StringEncoding::Utf8,
            Some(&local_types),
            None,
            Some(&resources),
        )
        .expect("plan build never errors on well-typed IR")
        .expect(
            "R4.N Phase 2b: list<borrow<T>> now covered by try_build_memfull_with_local under \
             the baked-ResourceId path",
        );
        assert!(
            plan.requires_memory(),
            "list<borrow<T>> plan must mark requires_memory() so the mint routes through \
             the memfull helpers"
        );
        // Wire is [ptr, count] for the params side + [i32 checksum]
        // for the result — 2 + 1 = 3 flat slots split as (2, 1).
        assert_eq!(plan.params_flat_width(), 2);
        assert_eq!(plan.result_flat_width(), 1);
    }

    /// Phase 2b refusal: `list<borrow<T>>` where the target `borrow<T>`'s
    /// `ResourceId` cannot resolve (no local body, no local_to_outer
    /// preimage, no outer `resources.resource_id` hit) must refuse
    /// cleanly so the interpreter takes over. Mirrors the Phase 2
    /// `list<own<T>>` refusal discipline.
    #[test]
    fn try_build_memfull_with_local_refuses_list_borrow_when_no_id_resolvable() {
        let mut comp = Component::empty(0);
        // Type 0: borrow<TypeIdx(99)> where 99 has no local body and no
        // outer resolution.
        let borrow_ty = TypeDef::Defined(DefValType::Borrow(TypeIdx(99)));
        comp.types.push(borrow_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(0),
        ));
        // Type 1: list<borrow<99>>.
        let list_ty = TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(ValType::Ref(
            TypeIdx(0),
        ))));
        comp.types.push(list_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(1),
        ));
        let list_idx = TypeIdx(1);
        // local_types populated (activates the G7 baked-id path) but
        // no resource body at slot 99.
        let mut local_types: Vec<Option<TypeDef>> = alloc::vec![None; 100];
        // Slot 0 = borrow<99>; slot 1 = list<borrow<99>>. The plan reads
        // both when resolving.
        local_types[0] = Some(TypeDef::Defined(DefValType::Borrow(TypeIdx(99))));
        local_types[1] = Some(TypeDef::Defined(DefValType::List(alloc::boxed::Box::new(
            ValType::Ref(TypeIdx(0)),
        ))));
        let resources = empty_resources();
        let ft = func_ty(&mut comp, &[("h", ValType::Ref(list_idx))], None);
        let refused = MarshalPlan::try_build_memfull_with_local(
            &comp,
            &ft,
            StringEncoding::Utf8,
            Some(&local_types),
            None,
            Some(&resources),
        )
        .expect("plan build must not err on Phase 2b refusal");
        assert!(
            refused.is_none(),
            "list<borrow<T>> whose target has no resolvable ResourceId MUST refuse"
        );
    }

    /// The G16 discipline check: a memfree variant/option/result must
    /// keep building via the memfree `try_build`. The R4.N change
    /// added a `List` arm to `flatten_def_local`; regression-guard
    /// that this did not accidentally unlock the memfree path.
    #[test]
    fn try_build_memfree_still_covers_memfree_variant_payloads() {
        let mut comp = Component::empty(0);
        let opt_ty = TypeDef::Defined(DefValType::Option(alloc::boxed::Box::new(
            ValType::Prim(PrimValType::U32),
        )));
        comp.types.push(opt_ty);
        comp.types_by_idx.push(wasmcm_ir::ResolvedRef::new(
            wasmcm_ir::Origin::Definition(0),
        ));
        let opt_idx = TypeIdx(0);
        let ft = func_ty(&mut comp, &[("in", ValType::Ref(opt_idx))], None);
        let plan = MarshalPlan::try_build(&comp, &ft)
            .expect("plan builds")
            .expect("memfree option<u32> still covered by try_build");
        assert!(
            !plan.requires_memory(),
            "memfree plan must not spuriously flip requires_memory()"
        );
    }
}

