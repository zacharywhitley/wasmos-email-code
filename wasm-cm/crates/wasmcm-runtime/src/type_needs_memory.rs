//! Type-needs-memory walker family — the synthesis-time cycle-
//! guarded classifier that decides whether a canon-lift or canon-
//! lower target needs guest memory / realloc access.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains:
//!   - `func_signature_needs_memory` / `func_params_need_realloc`
//!     (per-func-signature entry points)
//!   - `type_needs_memory` / `type_needs_memory_guarded` /
//!     `type_needs_memory_ref` (per-ValType walker; cycle-guarded
//!     via `TypeWalkScope` two-scope visited set + depth cap)
//!   - `TYPE_WALK_RECURSION_DEPTH_CAP` + `type_walk_recursion_error`
//!     + `type_walk_depth_error` (shared guard-error constructors —
//!     also used by `val_shape::contains_error_context*`)
//!
//! Every item is `pub(crate)` so the still-in-lib.rs mint / canon-
//! lower / resolve_canon_opts paths keep working.

use alloc::vec::Vec;

use wasmcm_canonical::MAX_FLAT_RESULTS;
use wasmcm_ir::{Component, FuncType, PrimValType, TypeDef, TypeIdx, ValType};

use crate::{marshal, resolve_type_def, resolve_type_def_through_aliases, RuntimeError};

/// Would this func's params or results have to go through the memory
/// path? Any type that returns a non-empty flat sequence containing
/// something that isn't natively representable as flat args (or that
/// itself contains a string / list / aggregate needing memory) causes
/// this to be `true`.
///
/// The concrete rule we check: if any param's or result's type is a
/// string or list, we need memory. Records/tuples of pure scalars
/// (like `06-record`'s point) do not — their fields ride flat until
/// the join limit is hit. But when the *combined* flat length exceeds
/// [`wasmcm_canonical::MAX_FLAT_PARAMS`] / [`MAX_FLAT_RESULTS`], the
/// spill-into-memory convention kicks in and we'll need both memory
/// and realloc for storing the tuple / loading the tuple.
pub(crate) fn func_signature_needs_memory(
    component: &Component,
    ty: &FuncType,
) -> Result<bool, RuntimeError> {
    for (_, vt) in &ty.params {
        if type_needs_memory(component, vt)? {
            return Ok(true);
        }
    }
    if let Some(vt) = &ty.result {
        if type_needs_memory(component, vt)? {
            return Ok(true);
        }
    }
    // Overall flat-length spill check.
    let mut params_flat: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
    for (_, vt) in &ty.params {
        params_flat.append(&mut marshal::flatten_vt(component, vt)?);
    }
    if params_flat.len() > wasmcm_canonical::MAX_FLAT_PARAMS {
        return Ok(true);
    }
    if let Some(vt) = &ty.result {
        let result_flat = marshal::flatten_vt(component, vt)?;
        if result_flat.len() > MAX_FLAT_RESULTS {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Does a canon-lift's parameter list require host-side allocation
/// into guest memory (i.e., does the runtime need `realloc` to
/// build the params tuple)?
///
/// The distinction matters because the canonical ABI splits
/// allocation duty between caller and callee:
///
/// - **Host-allocates for a param:** if a param is (transitively) a
///   `string` / `list<T>` / `error-context`, or the flat-params tuple
///   exceeds [`wasmcm_canonical::MAX_FLAT_PARAMS`], the host writes
///   the params tuple into guest memory via `realloc` and passes a
///   pointer. Realloc is required.
/// - **Guest-allocates for a result:** if a result is (transitively)
///   a `string` / `list<T>`, the guest allocates the return buffer in
///   its own memory and hands the host a pointer to read from —
///   `post-return` releases it. The host never allocates for results,
///   so realloc is NOT required.
///
/// This asymmetry is why wit-bindgen emits `(memory M)
/// string-encoding=E (post-return N)` — with no `(realloc R)` — for
/// read-only lifts like `() -> string`: no host-side allocation is
/// ever on the path.
pub(crate) fn func_params_need_realloc(
    component: &Component,
    ty: &FuncType,
) -> Result<bool, RuntimeError> {
    for (_, vt) in &ty.params {
        if type_needs_memory(component, vt)? {
            return Ok(true);
        }
    }
    // Flat-params spill: exceeds MAX_FLAT_PARAMS => canonical-ABI
    // routes the tuple through linear memory (indirect params). The
    // host writes that tuple via realloc.
    let mut params_flat: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
    for (_, vt) in &ty.params {
        params_flat.append(&mut marshal::flatten_vt(component, vt)?);
    }
    if params_flat.len() > wasmcm_canonical::MAX_FLAT_PARAMS {
        return Ok(true);
    }
    Ok(false)
}

/// Hard cap on cycle-guarded type-walker recursion depth. Matches
/// [`crate::marshal::FLATTEN_RECURSION_DEPTH_CAP`]. Real corpora don't
/// stack aggregate types this deep; hitting it means the visited-set
/// probably missed a projection cycle (e.g. an outer TypeIdx
/// substitution that landed on a structurally-different-but-recursive
/// slot). Surfaces as `RuntimeError::Unsupported`.
pub(crate) const TYPE_WALK_RECURSION_DEPTH_CAP: usize = 512;

pub(crate) fn type_walk_recursion_error(idx: TypeIdx) -> RuntimeError {
    RuntimeError::Unsupported(alloc::format!(
        "recursive value type at TypeIdx({}) — synthesis-time walker \
         re-entered the same type on a single resolution chain; \
         cross-scope Ref rewriting may have looped through an \
         `Alias::InstanceExport` projection",
        idx.0
    ))
}

pub(crate) fn type_walk_depth_error() -> RuntimeError {
    RuntimeError::Unsupported(alloc::format!(
        "value type walker recursion depth exceeded {} — refusing to \
         blow the guest stack; the type graph is too deep or a \
         projection cycle escaped the visited-set",
        TYPE_WALK_RECURSION_DEPTH_CAP
    ))
}

/// Scope discriminator paired with a `TypeIdx` value inside the
/// [`type_needs_memory_guarded`] visited set. Mirrors
/// [`crate::marshal::RefScope`] and lands for the same reason:
/// interface-local Refs projected in through an
/// `Alias::InstanceExport` chain live in a different index space
/// from the outer component's `types_by_idx`, so a naïve
/// `BTreeSet<u32>` would false-positive when an aliased type's slot
/// N and the outer's slot N both appear on the walk stack — a
/// completely legal shape emitted by any `cargo component build`
/// that lowers a world-level `use <iface>.{<types>...}` clause (or,
/// via an interface-export shape, references a type through the
/// enclosing types instance).
///
/// Threading a scope tag alongside the index keeps the guard precise
/// while still catching every real cycle. Companion to the marshal-
/// side fix at [`crate::marshal::RefVisited`] which the tesseract-
/// browser regression test at `tests/tesseract_recursion_repro.rs`
/// pins; this walker landed after that fix and inherited the same
/// scope-collision bug on the synthesis-time
/// [`resolve_canon_opts`] path.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum TypeWalkScope {
    /// The `TypeIdx` was resolved via the outer component's
    /// `types_by_idx` (the `resolve_type_def` fast path).
    Outer,
    /// The `TypeIdx` was resolved via [`resolve_type_def_through_aliases`]
    /// (an `Alias::Outer` / `Alias::InstanceExport` chase). Field Refs
    /// inside the returned owned `TypeDef` are numerically valid in the
    /// source-scope but numerically overlap with the outer's `Outer`
    /// entries — track them as `Aliased` so the cycle guard doesn't
    /// conflate the two.
    Aliased,
}

/// Recursive: does this type shape ever need memory (via a string /
/// list) even when it rides flat?
///
/// **Cycle-guarded.** See [`type_walk_recursion_error`] for the
/// mechanism — the pre-fix walker matched the marshal-side flatten
/// bug where a cross-scope InstanceExport projection substituted an
/// outer Ref that looped through this walker on synthesis-time
/// `resolve_canon_opts`, blowing the guest wasm stack with a
/// `RangeError` instead of surfacing a diagnosable error.
pub(crate) fn type_needs_memory(component: &Component, vt: &ValType) -> Result<bool, RuntimeError> {
    let mut visited: alloc::collections::BTreeSet<(TypeWalkScope, u32)> =
        alloc::collections::BTreeSet::new();
    type_needs_memory_guarded(component, vt, TypeWalkScope::Outer, 0, &mut visited)
}

pub(crate) fn type_needs_memory_guarded(
    component: &Component,
    vt: &ValType,
    scope: TypeWalkScope,
    depth: usize,
    visited: &mut alloc::collections::BTreeSet<(TypeWalkScope, u32)>,
) -> Result<bool, RuntimeError> {
    // Depth cap spans scope crossings (unlike `visited.len()` which is
    // scope-local) — real deep-but-non-cyclic type graphs still get
    // caught before the guest wasm stack overflows.
    if depth > TYPE_WALK_RECURSION_DEPTH_CAP {
        return Err(type_walk_depth_error());
    }
    match vt {
        ValType::Prim(PrimValType::String | PrimValType::ErrorContext) => Ok(true),
        ValType::Prim(_) => Ok(false),
        ValType::Ref(idx) => {
            let key = (scope, idx.0);
            if !visited.insert(key) {
                return Err(type_walk_recursion_error(*idx));
            }
            let out = type_needs_memory_ref(component, *idx, scope, depth + 1, visited);
            visited.remove(&key);
            out
        }
    }
}

pub(crate) fn type_needs_memory_ref(
    component: &Component,
    idx: TypeIdx,
    caller_scope: TypeWalkScope,
    depth: usize,
    visited: &mut alloc::collections::BTreeSet<(TypeWalkScope, u32)>,
) -> Result<bool, RuntimeError> {
    // Route the typeidx through `types_by_idx` — an aggregate
    // that lives in a re-projected component-level export slot
    // has no direct entry in the producer-keyed `component.types`
    // vector. Same rationale as `resolve_type_def`.
    //
    // Wall 8: when the direct Origin::Definition lookup misses,
    // chase through `resolve_type_def_through_aliases` which
    // walks BOTH `Alias::Outer { sort: Type, count: 0, index }`
    // chains AND `Alias::InstanceExport { sort: Type, instance,
    // name }` chains (via
    // `project_instance_body_type_export`). Wit-bindgen's
    // WAC-composed shim shape mints alias-only type slots
    // (both flavours) for signatures that transitively `use
    // pkg:iface.{some-type}` at the enclosing component scope;
    // the bind-time canon-opts check (via `resolve_canon_opts`
    // → `func_signature_needs_memory`) needs to see through
    // those aliases without changing Origin::Definition
    // semantics for direct-definition slots. The alias-chased
    // path returns an owned `TypeDef` (the projection helper
    // may inline instance-body Refs), so we bind it locally
    // and match on the borrow.
    let owned_td: Option<TypeDef> = if resolve_type_def(component, idx).is_none() {
        resolve_type_def_through_aliases(component, idx)
    } else {
        None
    };
    let td_ref: &TypeDef = if let Some(ref o) = owned_td {
        o
    } else {
        resolve_type_def(component, idx).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "value type references type index {} which is outside the type space",
                idx.0
            ))
        })?
    };
    // Descent scope: if we went through an alias chase to resolve `idx`,
    // the owned `TypeDef`'s field Refs point into the source (interface-
    // local / instance-local) scope, which numerically overlaps the outer
    // component's `types_by_idx`. A single coarse `Aliased` bucket in the
    // visited set is not enough: within a single alias-chased descent the
    // owned `TypeDef` can legitimately reference the SAME TypeIdx more
    // than once across sibling branches (e.g. `record message { source:
    // actor-ref, destination: actor-name, ... }` where `actor-ref` and
    // `actor-name` both project through the same `girder:actor/types`
    // instance and land on overlapping numeric slots) — the caller-scope
    // visited entries would then false-positive against those legitimate
    // sibling revisits.
    //
    // Fix: hand alias-chased descents a FRESH visited set, isolated from
    // whatever the outer walk already had on its stack. Real recursion
    // within the alias-chased type graph is still caught (the fresh set
    // accumulates its own entries). Cross-scope collisions become
    // impossible by construction. Companion in intent to the marshal-
    // side pattern at `crate::marshal::RefVisited`; the extra isolation
    // here is because `resolve_type_def_through_aliases` returns an
    // owned `TypeDef` whose inner Refs are in a source scope opaque to
    // this walker.
    // Descent scope: if we resolved via alias chase, the owned TypeDef's
    // field Refs are in the source (interface-local / instance-local)
    // scope. Track them under `Aliased` so the cycle guard doesn't
    // conflate them with outer-scope entries. Real recursion within the
    // aliased scope is still caught by the visited set; cross-scope
    // false-positives are prevented by the scope tag. The `depth`
    // counter (separate from `visited.len()`) enforces total nesting
    // regardless of scope, so a runaway alias chain still gets stopped.
    let descent_scope = if owned_td.is_some() {
        TypeWalkScope::Aliased
    } else {
        caller_scope
    };
    let effective_visited = visited;
    match td_ref {
        TypeDef::Defined(dvt) => match dvt {
            wasmcm_ir::DefValType::Prim(p) => {
                Ok(matches!(p, PrimValType::String | PrimValType::ErrorContext))
            }
            wasmcm_ir::DefValType::List(_) => Ok(true),
            wasmcm_ir::DefValType::Record(fields) => {
                for f in fields {
                    if type_needs_memory_guarded(
                        component,
                        &f.ty,
                        descent_scope,
                        depth + 1,
                        effective_visited,
                    )? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            wasmcm_ir::DefValType::Tuple(elements) => {
                for e in elements {
                    if type_needs_memory_guarded(
                        component,
                        e,
                        descent_scope,
                        depth + 1,
                        effective_visited,
                    )? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            wasmcm_ir::DefValType::Variant(cases) => {
                for c in cases {
                    if let Some(ct) = &c.ty {
                        if type_needs_memory_guarded(
                            component,
                            ct,
                            descent_scope,
                            depth + 1,
                            effective_visited,
                        )? {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            wasmcm_ir::DefValType::Option(inner) => type_needs_memory_guarded(
                component,
                inner,
                descent_scope,
                depth + 1,
                effective_visited,
            ),
            wasmcm_ir::DefValType::Result { ok, err } => {
                if let Some(o) = ok {
                    if type_needs_memory_guarded(
                        component,
                        o,
                        descent_scope,
                        depth + 1,
                        effective_visited,
                    )? {
                        return Ok(true);
                    }
                }
                if let Some(e) = err {
                    if type_needs_memory_guarded(
                        component,
                        e,
                        descent_scope,
                        depth + 1,
                        effective_visited,
                    )? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            // Flags / Enum / Own / Borrow / Stream / Future / Map /
            // FixedLengthList / ErrorContext arms either fit inside
            // flat slots or are outside M4 (surfaced later at first
            // touch); none of them independently forces the memory
            // convention here.
            _ => Ok(false),
        },
        _ => Ok(false),
    }
}
