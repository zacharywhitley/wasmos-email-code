//! Flat lifting — core result sequence → component value.
//!
//! Extracted from `marshal/mod.rs` per the marshal.rs split plan
//! (5/7). Cluster boundary matches the source's own `// --- Flat
//! lifting` section header.
//!
//! Public `pub(crate)` entries:
//! - `lift_flat_value` — walk a `CoreValue` sequence and rebuild a
//!   `ComponentValue` for canon-lift on the outer-store side.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use wasmcm_canonical::{
    align_up, alignment_list, discriminant_size, flatten_list, size_of_list,
    variant_payload_offset, CanonError, ComponentValue, CoreFlatType, CoreValue,
    ResourceHandle, StringEncoding,
};
use wasmcm_host_api::{HostEngine, MemoryHandle, Value};
use wasmcm_ir::{
    Component, DefValType, PrimValType, TypeDef, TypeIdx, ValType, VariantCase,
};

use crate::{CanonResourceRegistry, RuntimeError};

use super::{
    align_of_vt,
    cv_to_host,
    decode_string,
    field_layout_vt,
    flatten_vt,
    host_to_cv,
    load_list,
    load_string,
    load_value_at,
    record_field_layouts,
    resolve_def,
    resolve_labels,
    size_of_vt,
    tuple_element_layouts,
    type_mismatch,
    unsupported_missing,
    unsupported_overflow,
    variant_case_flats,
    variant_case_index,
    variant_payload_layouts,
    ResourceCtx,
    WireKind,
};
use super::holdout3::{
    depth_error, recursion_error, resolve_local_or_outer,
    FLATTEN_RECURSION_DEPTH_CAP, RefScope, RefVisited,
};
use super::layout_local::{def_kind_str, label_of, size_of_vt_local};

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
pub(super) fn handle_slot_i32(slice: &[CoreValue]) -> Result<u32, RuntimeError> {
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
pub(super) fn lift_flat_variant(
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

pub(super) fn lift_flat_string(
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

pub(super) fn pair_i32(slice: &[CoreValue]) -> Result<(u32, u32), RuntimeError> {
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
