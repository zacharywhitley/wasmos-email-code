//! Component-`ValType` → core-Wasm flat-form lowering.
//!
//! Extracted from `lib.rs` as part of the M10 R4 file-split refactor
//! — no behavioural change. The recursive walker consults the
//! caller-supplied [`TypeResolver`] to unwrap `ValType::Ref` shapes,
//! then delegates each leaf to the canonical-ABI flattening
//! primitives in `wasmcm_canonical`.

use alloc::vec;
use alloc::vec::Vec;

use wasm_encoder::ValType as WasmValType;
use wasmcm_canonical::{
    flatten, flatten_enum, flatten_flags, flatten_list, flatten_record, flatten_tuple,
    flatten_variant, CoreFlatType,
};
use wasmcm_ir::{DefValType, FuncType, PrimValType, ValType};

use crate::error::GenError;
use crate::resolver::TypeResolver;

/// Flat form of the input func type — flat params and flat results.
pub(crate) struct FlatShape {
    pub(crate) params: Vec<WasmValType>,
    pub(crate) results: Vec<WasmValType>,
}

pub(crate) fn flatten_shape(
    func_ty: &FuncType,
    resolver: &dyn TypeResolver,
) -> Result<FlatShape, GenError> {
    let mut flat_params_core: Vec<CoreFlatType> = Vec::new();
    for (_, ty) in &func_ty.params {
        let flat = flatten_val_type(ty, resolver)?;
        flat_params_core.extend(flat);
    }
    let flat_results_core: Vec<CoreFlatType> = match &func_ty.result {
        None => Vec::new(),
        Some(ty) => flatten_val_type(ty, resolver)?,
    };
    Ok(FlatShape {
        params: flat_params_core
            .iter()
            .copied()
            .map(to_wasm_valtype)
            .collect(),
        results: flat_results_core
            .iter()
            .copied()
            .map(to_wasm_valtype)
            .collect(),
    })
}

/// Recursively flatten a [`ValType`] through the caller-supplied
/// resolver, returning either the flat core-type sequence or a typed
/// error (memory-mode required, deferred family, unresolved ref).
pub(crate) fn flatten_val_type(
    ty: &ValType,
    resolver: &dyn TypeResolver,
) -> Result<Vec<CoreFlatType>, GenError> {
    match ty {
        ValType::Prim(p) => flatten_prim(*p),
        ValType::Ref(idx) => {
            let def = resolver
                .resolve(*idx)
                .ok_or(GenError::UnresolvedTypeRef { index: idx.0 })?;
            flatten_def_val_type(def, resolver)
        }
    }
}

/// Flatten a scalar / string / error-context primitive.
///
/// `string` flattens to `[i32, i32]` — the (ptr, tagged-code-units)
/// header. In canon-lift trampoline mode (this crate today) the
/// header flows straight through to the core target, which reads its
/// own linear memory using the ptr it receives; no memory-mode
/// marshalling by the adapter itself is required. Fused
/// lift-then-lower — where the adapter would have to *copy* the
/// payload from a source component's memory into a target
/// component's memory via `realloc` — lands in the R2 round; see the
/// module docstring.
///
/// `error-context` stays deferred because it is a whole value family
/// (handle table + host callbacks), not just a marshalling shape.
fn flatten_prim(p: PrimValType) -> Result<Vec<CoreFlatType>, GenError> {
    match p {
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
        | PrimValType::String => Ok(flatten(&p)),
        PrimValType::ErrorContext => Err(GenError::UnsupportedAggregate {
            reason: "error-context is a deferred value family",
        }),
    }
}

/// Flatten a `defvaltype` — the recursive workhorse.
fn flatten_def_val_type(
    def: &DefValType,
    resolver: &dyn TypeResolver,
) -> Result<Vec<CoreFlatType>, GenError> {
    match def {
        DefValType::Prim(p) => flatten_prim(*p),
        DefValType::Record(fields) => {
            // Compute each field's flat sequence, then concatenate.
            // Ownership of the temporary Vecs is kept until the fold
            // is done so `flatten_record` can borrow each slice.
            let per_field: Vec<Vec<CoreFlatType>> = fields
                .iter()
                .map(|f| flatten_val_type(&f.ty, resolver))
                .collect::<Result<_, _>>()?;
            Ok(flatten_record(per_field.iter().map(Vec::as_slice)))
        }
        DefValType::Tuple(elements) => {
            let per_element: Vec<Vec<CoreFlatType>> = elements
                .iter()
                .map(|t| flatten_val_type(t, resolver))
                .collect::<Result<_, _>>()?;
            Ok(flatten_tuple(per_element.iter().map(Vec::as_slice)))
        }
        DefValType::List(_) => {
            // `list<T>` flat form is always `[i32, i32]` — the (ptr,
            // count) header of the out-of-line element buffer. The
            // element type does not appear on the flat wire (per
            // `flatten_list()` in wasmcm-canonical). In canon-lift
            // trampoline mode, this header passes straight through to
            // the core target, which reads element data from its own
            // linear memory. Fused lift-then-lower — where the
            // adapter would copy the element buffer between two
            // component memories — is deferred to the R2 round.
            //
            // TODO(M10): when fused-mode emission lands, dispatch on
            // an adapter-mode flag to either preserve this flat
            // passthrough or emit a `realloc` + element-loop copy.
            Ok(flatten_list())
        }
        DefValType::Flags(labels) => {
            let n = u32::try_from(labels.len()).map_err(|_| GenError::UnsupportedFeature {
                reason: "flags label count exceeds u32",
            })?;
            Ok(flatten_flags(n))
        }
        DefValType::Enum(_cases) => {
            // Per §Flattening an enum's flat form is always `[i32]`
            // regardless of case count — the discriminant is
            // sign-extended into a full i32 on the flat wire even
            // when its in-memory representation is one or two bytes.
            Ok(flatten_enum(0))
        }
        // M10 R3.1: the flat-passthrough body handles variant /
        // option / result correctly at the wire level — both sides
        // of the adapter agree on the *joined* form (see
        // `wasmcm_canonical::layout::flatten_variant` /
        // `join_types`), so the passthrough is bit-optimal and the
        // adapter itself needs no per-case dispatch or reinterpret
        // ops. The join-slot coercion (`f32.reinterpret_i32` /
        // masks) happens inside
        // `wasmcm_canonical::coerce_lift` / `coerce_lower`, and R3.1
        // wires those into the runtime's marshal plan
        // (`wasmcm-runtime/src/plan.rs`, `PlanOp::Variant`) so the
        // covered arms short-circuit past the interpreter walker on
        // both the lower and lift paths. See ADR-007 §Deferred: the
        // adapter-side emission variant of R3.1 (per-case unpacking
        // to case-specific flat targets) is only meaningful for the
        // R4 fused-mode surface where the source and target
        // components use *different* joined forms; that variant
        // stays deferred with R4.
        DefValType::Variant(cases) => flatten_variant_cases(
            cases.iter().map(|c| c.ty.as_ref()),
            resolver,
        ),
        DefValType::Option(inner) => {
            // Despecializes to variant { none, some(T) }.
            let some_flat = flatten_val_type(inner, resolver)?;
            let per_case: [Option<&[CoreFlatType]>; 2] = [None, Some(&some_flat)];
            Ok(flatten_variant(&per_case))
        }
        DefValType::Result { ok, err } => {
            let ok_flat = match ok {
                Some(t) => Some(flatten_val_type(t, resolver)?),
                None => None,
            };
            let err_flat = match err {
                Some(t) => Some(flatten_val_type(t, resolver)?),
                None => None,
            };
            let per_case: [Option<&[CoreFlatType]>; 2] = [
                ok_flat.as_deref(),
                err_flat.as_deref(),
            ];
            Ok(flatten_variant(&per_case))
        }
        // Resource handles are a single i32 slot — same as any other
        // handle-shaped scalar. `own` / `borrow` differ only in
        // ownership semantics, which the ABI enforces one layer up.
        DefValType::Own(_) | DefValType::Borrow(_) => Ok(vec![CoreFlatType::I32]),
        DefValType::Stream(_)
        | DefValType::Future(_)
        | DefValType::Map { .. }
        | DefValType::FixedLengthList { .. }
        | DefValType::ErrorContext => Err(GenError::UnsupportedAggregate {
            reason: "stream / future / map / fixed-length-list / error-context are deferred",
        }),
    }
}

/// Flatten a variant given its cases' payload val-types. Payload
/// resolution recurses through `resolver`. The intermediate storage
/// keeps each case's flat vec alive until `flatten_variant` has
/// consumed the slice.
fn flatten_variant_cases<'a, I>(
    cases: I,
    resolver: &dyn TypeResolver,
) -> Result<Vec<CoreFlatType>, GenError>
where
    I: IntoIterator<Item = Option<&'a ValType>>,
{
    // Materialise each case's payload flat vec upfront so we can hand
    // out borrows to `flatten_variant`.
    let per_case_owned: Vec<Option<Vec<CoreFlatType>>> = cases
        .into_iter()
        .map(|opt| match opt {
            None => Ok(None),
            Some(ty) => Ok(Some(flatten_val_type(ty, resolver)?)),
        })
        .collect::<Result<_, GenError>>()?;
    let borrows: Vec<Option<&[CoreFlatType]>> =
        per_case_owned.iter().map(|o| o.as_deref()).collect();
    Ok(flatten_variant(&borrows))
}

/// Bridge the canonical-ABI four-arm flat type vocabulary onto
/// wasm-encoder's [`WasmValType`]. Deliberately restricted to the
/// same four arms — the flat wire never carries reference or
/// vector types.
fn to_wasm_valtype(c: CoreFlatType) -> WasmValType {
    match c {
        CoreFlatType::I32 => WasmValType::I32,
        CoreFlatType::I64 => WasmValType::I64,
        CoreFlatType::F32 => WasmValType::F32,
        CoreFlatType::F64 => WasmValType::F64,
    }
}
