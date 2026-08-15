//! Canon-lower value-shape classification.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains the type-classification seam every canon-lower / canon-
//! lift path routes through:
//!
//! - [`ScalarKind`] — the 12 scalar CM value families that lift/lower
//!   without spilling to memory
//! - [`ValShape`] — the three shapes a canon-lower parameter/result
//!   takes on the flat wire (scalar / memory-free aggregate / memory-
//!   mode)
//! - [`scalar_kind_of`] — classify a `ValType` into a `ScalarKind`
//! - [`val_shape_of`] — classify a `ValType` into a `ValShape`
//! - [`contains_error_context`] — cycle-guarded walker that reports
//!   whether a value type transitively contains `error-context`
//!   (deferred to M12a on the memory-mode path)
//! - [`core_flat_to_host_valtype`] — bridge from canonical-ABI flat
//!   type to host-api ValType (kept adjacent to the shape family
//!   that produces the flat sequences)

use alloc::vec::Vec;

use wasmcm_ir::{Component, DefValType, PrimValType, TypeDef, ValType};

use crate::{
    marshal, type_walk_depth_error, type_walk_recursion_error, RuntimeError,
    TYPE_WALK_RECURSION_DEPTH_CAP,
};

/// The 12 scalar Component-Model value families the canon-lower
/// trampoline knows how to lift/lower without spilling to memory.
/// Aggregate signatures — records / tuples / variants / options /
/// results / enums / flags / own / borrow whose transitive flat form
/// is memory-free — take the [`ValShape::Aggregate`] path added for
/// holdout-3; see `component_func_ty_to_core` for how the
/// per-param / result flat sequences merge into the emitted core
/// [`wasmcm_host_api::FuncType`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum ScalarKind {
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
}

/// Classify a component `ValType` into a [`ScalarKind`] or refuse. Used
/// at synthesis time to precompute the trampoline's per-arg kind list.
///
/// Wall 10b follow-through: chases [`ValType::Ref`] through the outer
/// component's type space to a leaf [`DefValType::Prim`] whenever the
/// alias chain ultimately points at a scalar. A wit `type instant =
/// u64` declaration surfaces here as `Ref(TypeIdx(K))` where
/// `types[K]` is `Defined(Prim(U64))`; without the chase the scalar-
/// only bridge refuses the Ref and the canon-lower host-callback wire
/// fails synthesis with a diagnostic that reads like a shape gap even
/// though the underlying type is a plain u64.
pub(crate) fn scalar_kind_of(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<ScalarKind, RuntimeError> {
    let prim = match vt {
        ValType::Prim(p) => *p,
        ValType::Ref(idx) => {
            // Interface-local overrides win over the outer type space.
            // Instance-type-body Refs point at the interface's LOCAL
            // type space; the outer's `types_by_idx` at the same
            // numeric index is an unrelated slot, and a multi-shim
            // WAC composition routinely mints outer scalars (a
            // resource's `own(u64)` rep, a `type instant = u64` alias
            // chain) at low indices that collide with an interface-
            // local aggregate (record / variant / result). Falling
            // through to the outer's `resolve_type_def` — which does
            // NOT chase interface-local — silently reclassifies a
            // memory-mode result as `Scalar(U64)` and the trampoline
            // builds a core-Wasm signature that drops the CM retptr
            // the shim was compiled to hand over. Route the
            // resolution through the same two-tier chaser the
            // aggregate / memory-mode walkers use so scalar
            // classification honours the same override.
            let resolved =
                marshal::resolve_local_or_outer_public(component, local_types, *idx)
                    .ok()
                    .map(|cow| cow.into_owned());
            match resolved {
                Some(TypeDef::Defined(DefValType::Prim(p))) => p,
                other => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "canon-lower trampoline: Ref({idx:?}) does not resolve to a scalar \
                         Prim (chased to {other:?}); aggregate / handle types would spill \
                         through the target module's memory — the scalar-only bridge does \
                         not carry that plumbing"
                    )));
                }
            }
        }
    };
    match prim {
        PrimValType::Bool => Ok(ScalarKind::Bool),
        PrimValType::S8 => Ok(ScalarKind::S8),
        PrimValType::U8 => Ok(ScalarKind::U8),
        PrimValType::S16 => Ok(ScalarKind::S16),
        PrimValType::U16 => Ok(ScalarKind::U16),
        PrimValType::S32 => Ok(ScalarKind::S32),
        PrimValType::U32 => Ok(ScalarKind::U32),
        PrimValType::S64 => Ok(ScalarKind::S64),
        PrimValType::U64 => Ok(ScalarKind::U64),
        PrimValType::F32 => Ok(ScalarKind::F32),
        PrimValType::F64 => Ok(ScalarKind::F64),
        PrimValType::Char => Ok(ScalarKind::Char),
        PrimValType::String | PrimValType::ErrorContext => Err(RuntimeError::Unsupported(
            alloc::format!("canon-lower trampoline: scalar-only bridge refuses {prim:?}"),
        )),
    }
}

/// Holdout-3 widening: the shape a canon-lower parameter or result
/// takes on the flat wire.
///
/// Every arm here is memory-free: the trampoline in
/// `Runtime::mint_host_callback_handle` can lift / lower the value
/// against the wire without reaching into guest linear memory.
///
/// - [`ValShape::Scalar`] — one of the twelve historical prim arms
///   ([`ScalarKind`]).  Path unchanged; the fast wire from Wall 10
///   still dominates.
/// - [`ValShape::Aggregate`] — a record / tuple / variant / option /
///   result / enum / flags / own / borrow whose transitive flat form
///   uses only i32 / i64 / f32 / f64 slots.  Lift / lower recurses
///   through
///   [`crate::marshal::lift_flat_component_value_memfree`] /
///   [`crate::marshal::lower_flat_component_value_memfree`].
///
/// Aggregate arms whose flat form injects a `(ptr, len)` pair —
/// `string`, `list<T>`, or any aggregate that transitively contains
/// them — still refuse at synthesis time.  See
/// `Runtime::mint_host_callback_handle` for why: the closure has no
/// engine handle, so lifting a string / list would need a wider
/// architectural refactor.
#[derive(Clone, Debug)]
pub(crate) enum ValShape {
    Scalar(ScalarKind),
    /// A memory-free aggregate.  The owned `ValType` is captured so
    /// the call-time walker can drive lift / lower without
    /// re-consulting the outer canon-lower plumbing; the precomputed
    /// `flat` sequence is what feeds into the emitted
    /// [`wasmcm_host_api::FuncType`].
    Aggregate {
        vt: ValType,
        flat: Vec<wasmcm_host_api::ValType>,
    },
    /// A memory-mode leaf or aggregate — `string`, `list<T>`, or any
    /// aggregate whose transitive flat form includes one of those
    /// leaves.  The trampoline can only lift / lower this shape when
    /// the `ImportedInstance::HostCallback` slot supplies a
    /// `HostCallbackMemory` context; otherwise synthesis refuses
    /// with a diagnostic that names the offending leaf.
    ///
    /// Holdout-3 memory-mode follow-up: introduced alongside
    /// `HostFuncCallbackExt` to close the string / list gap left by
    /// the initial holdout-3 landing.  See
    /// `Runtime::mint_host_callback_handle_with_local` for the
    /// synthesis-time dispatch.
    MemoryMode {
        vt: ValType,
        flat: Vec<wasmcm_host_api::ValType>,
    },
}

/// Classify a component `ValType` for the canon-lower trampoline.
/// Scalars still take the [`scalar_kind_of`] fast path; every other
/// admissible shape rides [`ValShape::Aggregate`] with a precomputed
/// flat-type sequence so the closure can build the core
/// [`wasmcm_host_api::FuncType`] without re-flattening at call time.
///
/// `local_types` (optional) overrides `ValType::Ref` resolution
/// against the interface's own type space; see
/// `resolve_interface_func_slot` for where it comes from.
///
/// Refuses on any shape whose flat form requires guest memory
/// (`string`, `list<T>`, or aggregates transitively containing them).
pub(crate) fn val_shape_of(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<ValShape, RuntimeError> {
    // Scalar fast path — every prim leaf continues through
    // [`scalar_kind_of`], including a `type instant = u64` alias
    // chase to a Prim leaf.  Failure here means either a `string` /
    // `error-context` prim (both refused for the same reason as
    // before) or a non-scalar Ref — the latter falls through to the
    // memfree-aggregate check.
    if let Ok(k) = scalar_kind_of(component, local_types, vt) {
        return Ok(ValShape::Scalar(k));
    }
    if marshal::is_flat_only_type(component, local_types, vt)? {
        let flat_types = marshal::flatten_vt_local(component, local_types, vt)?;
        let core_flat = flat_types
            .into_iter()
            .map(core_flat_to_host_valtype)
            .collect::<Vec<_>>();
        return Ok(ValShape::Aggregate {
            vt: vt.clone(),
            flat: core_flat,
        });
    }
    // Holdout-3 memory-mode follow-up: `string` / `list<T>` (and any
    // aggregate transitively containing them) also have a bounded
    // flat form (`string` = `[i32,i32]`, `list<T>` = `[i32,i32]`,
    // records / tuples / etc. concatenate their field flats).  The
    // trampoline can lift / lower this shape as long as the caller
    // supplies a [`HostCallbackMemory`] context.  Refuse
    // `error-context` here — it's tracked on a separate wire
    // (M12a) and does not benefit from the string/list widening.
    if contains_error_context(component, local_types, vt)? {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "canon-lower trampoline: value type {vt:?} contains \
             `error-context`, which is deferred to M12a"
        )));
    }
    // Attempt to compute the flat form; if it succeeds the trampoline
    // can dispatch it through the memory-mode walker.  If
    // `flatten_vt_local` refuses (e.g. an inner Own / Borrow whose
    // target ordinal is not resolvable), surface a clean diagnostic.
    let flat_types = marshal::flatten_vt_local(component, local_types, vt)?;
    let core_flat = flat_types
        .into_iter()
        .map(core_flat_to_host_valtype)
        .collect::<Vec<_>>();
    Ok(ValShape::MemoryMode {
        vt: vt.clone(),
        flat: core_flat,
    })
}

/// Does the value type transitively contain `error-context`?
/// [`val_shape_of`] refuses those at synthesis time because the
/// canonical wire for `error-context` involves the runtime's
/// component-scoped context table, which the memory-mode walkers
/// do not touch (see M12a for the separate follow-up).
/// Same cycle-guard rationale as [`crate::marshal::flatten_vt_local`]:
/// the pre-fix walker would blow the guest stack when a cross-scope
/// `Alias::InstanceExport` projection substituted an outer Ref that
/// looped back to itself, so every entry to a `ValType::Ref` records
/// the resolved slot in a per-call visited set and refuses on a
/// duplicate. See [`crate::marshal::recursion_error`] for the shape
/// of the error surface. `contains_error_context` runs at synthesis
/// time so a `RangeError` here is diagnosed under
/// `resolve_canon_opts`, not just at value dispatch.
pub(crate) fn contains_error_context(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
) -> Result<bool, RuntimeError> {
    let mut visited: alloc::collections::BTreeSet<(bool, u32)> =
        alloc::collections::BTreeSet::new();
    contains_error_context_guarded(component, local_types, vt, &mut visited)
}

fn contains_error_context_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    vt: &ValType,
    visited: &mut alloc::collections::BTreeSet<(bool, u32)>,
) -> Result<bool, RuntimeError> {
    if visited.len() > TYPE_WALK_RECURSION_DEPTH_CAP {
        return Err(type_walk_depth_error());
    }
    match vt {
        ValType::Prim(PrimValType::ErrorContext) => Ok(true),
        ValType::Prim(_) => Ok(false),
        ValType::Ref(idx) => {
            let is_local = local_types
                .and_then(|lts| lts.get(idx.0 as usize))
                .and_then(Option::as_ref)
                .is_some();
            if !visited.insert((is_local, idx.0)) {
                // Site marker: contains_error_context walker (distinct from
                // type_needs_memory_guarded which uses the same error ctor).
                let mut e = type_walk_recursion_error(*idx);
                if let RuntimeError::Unsupported(ref mut m) = e {
                    m.push_str(" [site=contains_error_context]");
                }
                return Err(e);
            }
            let td = marshal::resolve_local_or_outer_public(component, local_types, *idx)?;
            let out = match td.as_ref() {
                TypeDef::Defined(dvt) => {
                    contains_error_context_def_guarded(component, local_types, dvt, visited)
                }
                _ => Ok(false),
            };
            visited.remove(&(is_local, idx.0));
            out
        }
    }
}

fn contains_error_context_def_guarded(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    dvt: &DefValType,
    visited: &mut alloc::collections::BTreeSet<(bool, u32)>,
) -> Result<bool, RuntimeError> {
    if visited.len() > TYPE_WALK_RECURSION_DEPTH_CAP {
        return Err(type_walk_depth_error());
    }
    match dvt {
        DefValType::Prim(PrimValType::ErrorContext) => Ok(true),
        DefValType::Prim(_) => Ok(false),
        DefValType::Record(fields) => {
            for f in fields {
                if contains_error_context_guarded(component, local_types, &f.ty, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        DefValType::Tuple(elements) => {
            for e in elements {
                if contains_error_context_guarded(component, local_types, e, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        DefValType::Variant(cases) => {
            for c in cases {
                if let Some(p) = &c.ty {
                    if contains_error_context_guarded(component, local_types, p, visited)? {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }
        DefValType::Option(inner) => {
            contains_error_context_guarded(component, local_types, inner, visited)
        }
        DefValType::Result { ok, err } => {
            if let Some(v) = ok {
                if contains_error_context_guarded(component, local_types, v, visited)? {
                    return Ok(true);
                }
            }
            if let Some(v) = err {
                if contains_error_context_guarded(component, local_types, v, visited)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        DefValType::List(inner) => {
            contains_error_context_guarded(component, local_types, inner, visited)
        }
        _ => Ok(false),
    }
}

pub(crate) const fn core_flat_to_host_valtype(
    f: wasmcm_canonical::CoreFlatType,
) -> wasmcm_host_api::ValType {
    match f {
        wasmcm_canonical::CoreFlatType::I32 => wasmcm_host_api::ValType::I32,
        wasmcm_canonical::CoreFlatType::I64 => wasmcm_host_api::ValType::I64,
        wasmcm_canonical::CoreFlatType::F32 => wasmcm_host_api::ValType::F32,
        wasmcm_canonical::CoreFlatType::F64 => wasmcm_host_api::ValType::F64,
    }
}
