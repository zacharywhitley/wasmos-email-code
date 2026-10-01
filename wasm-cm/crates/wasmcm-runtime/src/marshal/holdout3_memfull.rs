//! Holdout 3 memory-mode: `&dyn HostEngine`-flavoured mirrors of the
//! memory-mode load / store walkers, plus the widened memfull flat
//! lift / lower entry points for the canon-lower trampoline.
//!
//! Public `pub(crate)` entries:
//! - `call_realloc_dyn`
//! - `load_string_dyn`
//! - `load_value_at_dyn`
//! - `store_value_at_dyn`
//! - `lift_flat_component_value_memfull`
//! - `lower_flat_component_value_memfull`

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use wasmcm_canonical::{
    align_up, discriminant_size, size_of_flags, variant_payload_offset, CanonError, ComponentValue,
    CoreFlatType, CoreValue, FieldLayout, StringEncoding, UTF16_TAG,
};
use wasmcm_host_api::{FuncHandle, HostEngine, MemoryHandle, Value};
use wasmcm_ir::{Component, DefValType, PrimValType, TypeDef, ValType, VariantCase};

use crate::RuntimeError;

use super::guards::resolve_local_or_outer;
use super::holdout3_memfree::flatten_vt_local;
use super::layout_local::{
    align_of_vt_local, def_kind_str, label_of, resolve_resource_id_local, size_of_vt_local,
    variant_case_flats_local, variant_payload_layouts_local,
};
use super::{
    decode_string, encode_string, handle_slot_i32, pair_i32, resolve_labels, scalar_lower,
    type_mismatch, unsupported_overflow, variant_case_index, ResourceCtx, WireKind,
};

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
    let out = engine.call(realloc, &args).map_err(RuntimeError::Engine)?;
    match out.as_slice() {
        [Value::I32(p)] =>
        {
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
    let td = resolve_local_or_outer(
        component,
        local_types,
        match vt {
            ValType::Ref(idx) => *idx,
            ValType::Prim(_) => unreachable!("Prim handled above"),
        },
    )?;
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
                    engine,
                    component,
                    local_types,
                    &f.ty,
                    memory,
                    cursor,
                    encoding,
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
                    engine,
                    component,
                    local_types,
                    elem,
                    memory,
                    cursor,
                    encoding,
                    resources,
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
                engine,
                component,
                local_types,
                elem_ty,
                memory,
                ptr,
                count,
                encoding,
                resources,
            )
        }
        DefValType::Variant(cases) => load_variant_at_dyn(
            engine,
            component,
            local_types,
            cases,
            memory,
            offset,
            encoding,
            resources,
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
pub(super) fn load_prim_at_dyn(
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
pub(super) fn load_list_dyn(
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
        return Ok(ComponentValue::Bytes(bytes.into()));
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
            engine,
            component,
            local_types,
            elem_ty,
            memory,
            addr,
            encoding,
            resources,
        )?);
    }
    Ok(ComponentValue::List(out))
}

/// `&dyn HostEngine` mirror of [`load_variant_at`].  Structurally
/// identical: read discriminant, dispatch to case payload's
/// `load_value_at_dyn` at the union-style offset.
#[allow(clippy::too_many_arguments)]
pub(super) fn load_variant_at_dyn(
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
    let payload_off = offset.saturating_add(variant_payload_offset(&payload_layouts));
    let payload = match &case.ty {
        None => None,
        Some(payload_ty) => Some(alloc::boxed::Box::new(load_value_at_dyn(
            engine,
            component,
            local_types,
            payload_ty,
            memory,
            payload_off,
            encoding,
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
pub(super) fn load_option_or_result_variant_at_dyn(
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
    let payload_off = offset.saturating_add(variant_payload_offset(&payload_layouts_owned));
    let payload = match payload_ty {
        None => None,
        Some(pt) => Some(alloc::boxed::Box::new(load_value_at_dyn(
            engine,
            component,
            local_types,
            pt,
            memory,
            payload_off,
            encoding,
            resources,
        )?)),
    };
    Ok(ComponentValue::Variant {
        case: label.to_string(),
        case_index: disc,
        payload,
    })
}

pub(super) fn read_discriminant_dyn(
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
    let td = resolve_local_or_outer(
        component,
        local_types,
        match vt {
            ValType::Ref(idx) => *idx,
            ValType::Prim(_) => unreachable!("Prim handled above"),
        },
    )?;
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
            // Records lower in DECLARATION order but callers may
            // supply pairs in any order — walk declared fields and
            // look up matching value by name (2026-09-18 landing).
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
                    let field_align = align_of_vt_local(component, local_types, &declared.ty)?;
                    let field_size = size_of_vt_local(component, local_types, &declared.ty)?;
                    cursor = align_up(cursor, field_align);
                    store_value_at_dyn(
                        engine,
                        component,
                        local_types,
                        &declared.ty,
                        val,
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
                let field_align = align_of_vt_local(component, local_types, &declared.ty)?;
                let field_size = size_of_vt_local(component, local_types, &declared.ty)?;
                cursor = align_up(cursor, field_align);
                store_value_at_dyn(
                    engine,
                    component,
                    local_types,
                    &declared.ty,
                    val,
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
                let elem_align = align_of_vt_local(component, local_types, elem_ty)?;
                let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
                cursor = align_up(cursor, elem_align);
                store_value_at_dyn(
                    engine,
                    component,
                    local_types,
                    elem_ty,
                    val,
                    memory,
                    cursor,
                    realloc,
                    encoding,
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
                let elem_align = align_of_vt_local(component, local_types, elem_ty)?;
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
                            engine,
                            component,
                            local_types,
                            elem_ty,
                            item,
                            memory,
                            addr,
                            realloc,
                            encoding,
                            resources,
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
            engine,
            component,
            local_types,
            cases,
            value,
            memory,
            offset,
            realloc,
            encoding,
            resources,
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
pub(super) fn store_variant_at_dyn(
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
            engine,
            component,
            local_types,
            payload_ty,
            payload_val,
            memory,
            payload_off,
            realloc,
            encoding,
            resources,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn store_option_or_result_variant_dyn(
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
            engine,
            component,
            local_types,
            pt,
            payload_val,
            memory,
            payload_off,
            realloc,
            encoding,
            resources,
        )?;
    }
    Ok(())
}

pub(super) fn write_discriminant_dyn(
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
pub(super) fn store_prim_at_dyn(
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
                // Task #38: mirror the Wall-18 list<u8> fix above — wasi-preview1's
                // with_one_import_alloc expects exactly one cabi_realloc per import
                // even for an empty string payload. Skipping the call trips the
                // adapter's assert_eq!(data.as_ptr(), ptr) at ~line 1257.
                call_realloc_dyn(engine, realloc, align, 0)?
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
    let td = resolve_local_or_outer(
        component,
        local_types,
        match vt {
            ValType::Ref(idx) => *idx,
            ValType::Prim(_) => unreachable!("Prim handled above"),
        },
    )?;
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
                    engine,
                    memory,
                    encoding,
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
                let v = lift_flat_component_value_memfull(
                    engine,
                    memory,
                    encoding,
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
        DefValType::List(elem_ty) => {
            let (ptr, count) = pair_i32(slice)?;
            load_list_dyn(
                engine,
                component,
                local_types,
                elem_ty,
                memory,
                ptr,
                count,
                encoding,
                resources,
            )
        }
        DefValType::Variant(cases) => lift_flat_variant_memfull(
            engine,
            memory,
            encoding,
            component,
            local_types,
            cases,
            slice,
            resources,
        ),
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
                        engine,
                        memory,
                        encoding,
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
            let cases_for_lift: [(&str, Option<&[CoreFlatType]>); 2] =
                [("ok", ok_flat.as_deref()), ("err", err_flat.as_deref())];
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
                        engine,
                        memory,
                        encoding,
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
pub(super) fn lift_flat_variant_memfull(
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
    let borrowed: Vec<Option<&[CoreFlatType]>> = case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lift: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let smuggled: core::cell::RefCell<Option<RuntimeError>> = core::cell::RefCell::new(None);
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
                engine,
                memory,
                encoding,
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
    let td = resolve_local_or_outer(
        component,
        local_types,
        match vt {
            ValType::Ref(idx) => *idx,
            ValType::Prim(_) => unreachable!("Prim handled above"),
        },
    )?;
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
            PrimValType::String => lower_flat_component_value_memfull(
                engine,
                memory,
                realloc,
                encoding,
                component,
                local_types,
                &ValType::Prim(PrimValType::String),
                value,
                resources,
            ),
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
                    engine,
                    memory,
                    realloc,
                    encoding,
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
                let mut sub = lower_flat_component_value_memfull(
                    engine,
                    memory,
                    realloc,
                    encoding,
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
        DefValType::List(elem_ty) => {
            // ADR-018 Option B: `Bytes` fast path (memfull dyn walker).
            if let ComponentValue::Bytes(bytes) = value {
                if !matches!(&**elem_ty, ValType::Prim(PrimValType::U8)) {
                    return Err(type_mismatch("list", value));
                }
                let elem_align = align_of_vt_local(component, local_types, elem_ty)?;
                #[allow(clippy::cast_possible_truncation)]
                let count = bytes.len() as u32;
                let ptr = if count == 0 {
                    0
                } else {
                    let ptr = call_realloc_dyn(engine, realloc, elem_align, count)?;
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
                            engine,
                            component,
                            local_types,
                            elem_ty,
                            item,
                            memory,
                            addr,
                            realloc,
                            encoding,
                            resources,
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
            engine,
            memory,
            realloc,
            encoding,
            component,
            local_types,
            cases,
            value,
            resources,
        ),
        DefValType::Option(inner) => {
            let some_flat = flatten_vt_local(component, local_types, inner)?;
            let mut sub_err: Option<RuntimeError> = None;
            let out = wasmcm_canonical::flat_lower_option(&some_flat, value, |pv| {
                match lower_flat_component_value_memfull(
                    engine,
                    memory,
                    realloc,
                    encoding,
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
                }
            });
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
            let out =
                wasmcm_canonical::flat_lower_variant(&cases_for_lower, &variant, |case_idx, pv| {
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
                        engine,
                        memory,
                        realloc,
                        encoding,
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
                });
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
pub(super) fn lower_flat_variant_memfull(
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
    let borrowed: Vec<Option<&[CoreFlatType]>> = case_flats.iter().map(|o| o.as_deref()).collect();
    let cases_for_lower: Vec<(&str, Option<&[CoreFlatType]>)> = labels
        .iter()
        .zip(borrowed.iter())
        .map(|(l, f)| (l.as_str(), *f))
        .collect();

    let mut sub_err: Option<RuntimeError> = None;
    let out = wasmcm_canonical::flat_lower_variant(&cases_for_lower, value, |case_idx, pv| {
        let payload_ty = cases[case_idx]
            .ty
            .as_ref()
            .expect("callback only fires when case has payload");
        match lower_flat_component_value_memfull(
            engine,
            memory,
            realloc,
            encoding,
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
    });
    if let Some(e) = sub_err {
        return Err(e);
    }
    Ok(out?)
}
