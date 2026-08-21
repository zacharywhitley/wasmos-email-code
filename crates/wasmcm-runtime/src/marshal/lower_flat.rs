//! Flat lowering — component value → core arg sequence.
//!
//! Extracted from `marshal/mod.rs` per the marshal.rs split plan
//! (4/7). Cluster boundary matches the source's own `// --- Flat
//! lowering` section header.
//!
//! Public `pub(crate)` entries:
//! - `lower_flat_value` — walk a `ComponentValue` and emit its flat
//!   `CoreValue` sequence for canon-lower on the outer-store side.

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
use wasmcm_host_api::{FuncHandle, HostEngine, MemoryHandle, Value};
use wasmcm_ir::{
    Component, DefValType, PrimValType, TypeDef, TypeIdx, ValType, VariantCase,
};

use crate::{CanonResourceRegistry, RuntimeError};

use super::{
    call_realloc,
    encode_string,
    align_of_vt,
    field_layout_vt,
    flatten_vt,
    record_field_layouts,
    resolve_def,
    size_of_vt,
    store_value_at,
    tuple_element_layouts,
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
// Flat lowering — component value → core arg sequence.
// -----------------------------------------------------------------------------

/// Convert a canonical [`CoreValue`] into a host-facing [`Value`]. The
/// canonical ABI's flat vocabulary is a four-arm subset of the seven-
/// arm core-Wasm value set, so this mapping is total.
pub(super) fn cv_to_host(cv: CoreValue) -> Value {
    match cv {
        CoreValue::I32(x) => Value::I32(x),
        CoreValue::I64(x) => Value::I64(x),
        CoreValue::F32(x) => Value::F32(x),
        CoreValue::F64(x) => Value::F64(x),
    }
}

pub(super) fn host_to_cv(v: Value) -> Result<CoreValue, RuntimeError> {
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
pub(super) fn lower_flat_variant(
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

pub(super) fn scalar_lower(vt: &ValType, value: &ComponentValue) -> Result<Vec<CoreValue>, RuntimeError> {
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

pub(super) fn lower_flat_string(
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

pub(super) fn resolve_labels(
    component: &Component,
    ids: &[wasmcm_ir::StringId],
) -> Result<Vec<String>, RuntimeError> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(label_of(component, *id)?.to_string());
    }
    Ok(out)
}

pub(super) fn type_mismatch(expected: &'static str, found: &ComponentValue) -> RuntimeError {
    RuntimeError::Canonical(CanonError::TypeMismatch {
        expected,
        found: found.kind_str(),
    })
}

pub(super) fn unsupported_missing(kind: &str, opt: &str) -> RuntimeError {
    RuntimeError::Unsupported(format!(
        "canon lift for a {kind} value requires {opt}, but the export's canon opts did not \
         supply one"
    ))
}

pub(super) fn unsupported_overflow(what: &str) -> RuntimeError {
    RuntimeError::Unsupported(format!("{what} overflowed u32"))
}
