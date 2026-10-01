//! Memory-mode load / store (recursive; engine-mediated).
//!
//! Extracted from `marshal/mod.rs` per the marshal.rs split plan
//! (6/7). Cluster boundary matches the source's own `// ---
//! Memory-mode load / store` section header.
//!
//! Public `pub(crate)` entries:
//! - `store_value_at` — recursive writer: `ComponentValue` → guest
//!   memory bytes at a given pointer, following canonical alignment.
//! - `load_value_at` — recursive reader: guest memory bytes at a
//!   pointer → `ComponentValue`, following canonical alignment.
//!
//! Both drive the engine's `memory_read` / `memory_write` bulk APIs
//! rather than the canonical crate's `&mut [u8]` slice interface,
//! which wasmtime does not expose across a `Func::call`.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use wasmcm_canonical::{
    align_up, alignment, alignment_list, discriminant_size, flatten_list, size_of, size_of_flags,
    size_of_list, variant_payload_offset, CanonError, ComponentValue, CoreFlatType, CoreValue,
    FieldLayout, ResourceHandle, StringEncoding, UTF16_TAG,
};
use wasmcm_host_api::{FuncHandle, HostEngine, MemoryHandle, Value};
use wasmcm_ir::{Component, DefValType, PrimValType, TypeDef, TypeIdx, ValType, VariantCase};

use crate::{CanonResourceRegistry, RuntimeError};

use super::guards::{
    depth_error, recursion_error, resolve_local_or_outer, RefScope, RefVisited,
    FLATTEN_RECURSION_DEPTH_CAP,
};
use super::layout_local::{def_kind_str, label_of, size_of_vt_local};
use super::{
    align_of_vt, call_realloc, decode_string, encode_string, field_layout_vt, flatten_vt,
    record_field_layouts, resolve_def, resolve_labels, scalar_lower, size_of_vt,
    tuple_element_layouts, type_mismatch, unsupported_missing, unsupported_overflow,
    variant_case_flats, variant_case_index, variant_payload_layouts, ResourceCtx, WireKind,
};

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
        return store_prim_at(
            component, *p, value, engine, memory, offset, realloc, encoding,
        );
    }
    let dvt = resolve_def(component, vt)?;
    match dvt {
        DefValType::Prim(p) => store_prim_at(
            component, *p, value, engine, memory, offset, realloc, encoding,
        ),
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
            // Records lower into memory in DECLARATION order but the
            // supplied `(name, value)` pairs may arrive in any order
            // — walk declared fields, look up the matching value by
            // name, and lower at the declared offset.  Name-based
            // lookup landed 2026-09-18 for the browser:webgpu@0.9.0
            // `record limits` case where cognition's JS-side
            // `WIT_LIMITS_FIELDS` ordering diverged from the
            // composed guest's WIT declaration ordering (same 32
            // fields, different sequence).  Fast-path pre-check
            // avoids the O(n²) scan when both sides already agree.
            let positional_match =
                fields
                    .iter()
                    .zip(field_values.iter())
                    .all(|(declared, (val_name, _))| {
                        label_of(component, declared.name)
                            .map(|dn| dn == val_name.as_str())
                            .unwrap_or(false)
                    });
            let mut cursor = offset;
            if positional_match {
                for (declared, (_val_name, val)) in fields.iter().zip(field_values.iter()) {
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
                return Ok(());
            }
            for declared in fields.iter() {
                let decl_name = label_of(component, declared.name)?;
                let (_, val) = field_values
                    .iter()
                    .find(|(name, _)| name.as_str() == decl_name)
                    .ok_or(RuntimeError::Canonical(CanonError::TypeMismatch {
                        expected: "record field name matches type declaration",
                        found: "record field name mismatch",
                    }))?;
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
                    component, elem_ty, val, engine, memory, cursor, realloc, encoding, resources,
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
pub(super) fn store_variant_at(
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
pub(super) fn store_option_or_result_variant(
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
        .ok_or_else(|| RuntimeError::Canonical(CanonError::UnknownVariantCase(case.clone())))?;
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
pub(super) fn write_discriminant(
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
pub(super) fn store_prim_at(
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
                let val =
                    load_value_at(component, elem, engine, memory, cursor, encoding, resources)?;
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
        DefValType::Variant(cases) => load_variant_at(
            component, cases, engine, memory, offset, encoding, resources,
        ),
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
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let handle = resources.adopt_wire_handle_by_ty(*target, raw)?;
            Ok(ComponentValue::Own(handle))
        }
        DefValType::Borrow(target) => {
            let bytes = engine.memory_read(memory, u64::from(offset), 4)?;
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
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
pub(super) fn load_variant_at(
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
pub(super) fn load_option_or_result_variant_at(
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
pub(super) fn read_discriminant(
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

pub(super) fn load_prim_at(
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
pub(super) fn load_list(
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
        return Ok(ComponentValue::Bytes(bytes.into()));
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

pub(super) fn load_string(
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
