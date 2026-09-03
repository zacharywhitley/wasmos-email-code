//! Plan executor — lift path (guest → host).
//!
//! Executes a compiled [`MarshalPlan`] against a flat `&[Value]`
//! result slice to reconstruct the [`ComponentValue`] the caller
//! expects. This is the R3 replacement for the interpreter's
//! [`crate::marshal::lift_flat_value`] on the plan-covered surface —
//! see the parent module docstring for coverage semantics.
//!
//! Extracted mechanically from `plan.rs` as part of the plan/ split;
//! boundary matches the source's `// --- Execution — lift.` section
//! header. Behaviour is byte-identical to the pre-split site.

use alloc::boxed::Box;
use alloc::vec::Vec;

use wasmcm_canonical::{coerce_lift, CanonError, ComponentValue, CoreFlatType};
use wasmcm_host_api::Value;

use crate::marshal::ResourceCtx;
use crate::RuntimeError;

use super::lower::{core_to_value, decode_scalar_at, require_mem_ctx, value_to_core};
use super::{LeafKind, MarshalPlan, MemfullCtx, PlanOp, VariantCasePlan, VariantShape};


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

pub(super) fn lift_step(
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
                return Ok(ComponentValue::Bytes(alloc::sync::Arc::from(alloc::vec::Vec::<u8>::new())));
            }
            let bytes = ctx
                .engine
                .memory_read(ctx.memory, u64::from(ptr), u64::from(count))
                .map_err(RuntimeError::Engine)?;
            return Ok(ComponentValue::Bytes(bytes.into()));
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
        // R4.N Phase 3 (2026-08-27) `list<string>` — read the outer
        // `[ptr, count]` header, then read `count * 8` bytes at
        // `ptr`, decode each pair into `(str_ptr, str_tagged)` i32,
        // and call `load_string_dyn` per element to reconstruct the
        // string payload. Symmetric with the `LeafKind::ListString`
        // lower path above; same 8-byte stride at align 4. Zero-count
        // fast path returns `List(Vec::new())` — canonical: a
        // zero-count list has an unused `ptr` slot (no memory read).
        LeafKind::ListString(encoding) => {
            let ctx = require_mem_ctx(mem_ctx, "list<string>")?;
            let (ptr, count) = lift_pair_i32(host_results, cursor)?;
            if count == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let header_bytes = count.checked_mul(8).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lift_leaf: list<string> header byte length overflows u32".into(),
                )
            })?;
            let header = ctx
                .engine
                .memory_read(ctx.memory, u64::from(ptr), u64::from(header_bytes))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let off = i.checked_mul(8).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<string> element offset overflows usize".into(),
                    )
                })?;
                let end = off.checked_add(8).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<string> element end offset overflows usize"
                            .into(),
                    )
                })?;
                let slice = header.get(off..end).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "plan lift_leaf: list<string> element {i} out of buffer \
                         length {}",
                        header.len()
                    ))
                })?;
                let mut a = [0u8; 4];
                a.copy_from_slice(&slice[0..4]);
                let str_ptr = u32::from_le_bytes(a);
                a.copy_from_slice(&slice[4..8]);
                let str_tagged = u32::from_le_bytes(a);
                let s = crate::marshal::load_string_dyn(
                    ctx.engine,
                    ctx.memory,
                    str_ptr,
                    str_tagged,
                    *encoding,
                )?;
                out.push(ComponentValue::Str(s));
            }
            return Ok(ComponentValue::List(out));
        }
        // R4.N Phase 5a (2026-08-27) `list<record<{scalar fields}>>`
        // — read outer `[ptr, count]`, then `count * elem_size` bytes
        // at ptr, decode each element per the pre-baked field plan
        // (offset + prim), emit as `ComponentValue::List` of
        // `ComponentValue::Record`.
        LeafKind::ListRecord {
            fields,
            elem_size,
            ..
        } => {
            let ctx = require_mem_ctx(mem_ctx, "list<record<{scalars}>>")?;
            let (ptr, count) = lift_pair_i32(host_results, cursor)?;
            if count == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let byte_len = count.checked_mul(*elem_size).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lift_leaf: list<record> byte length overflows u32".into(),
                )
            })?;
            let bytes = ctx
                .engine
                .memory_read(ctx.memory, u64::from(ptr), u64::from(byte_len))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let elem_off = i.checked_mul(*elem_size as usize).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<record> element offset overflows usize"
                            .into(),
                    )
                })?;
                let mut field_out: Vec<(alloc::string::String, ComponentValue)> =
                    Vec::with_capacity(fields.len());
                for f in fields.iter() {
                    let field_off = elem_off.checked_add(f.offset as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "plan lift_leaf: list<record> field offset overflows usize"
                                .into(),
                        )
                    })?;
                    let val = decode_scalar_at(f.prim, &bytes, field_off)?;
                    field_out.push((f.label.clone(), val));
                }
                out.push(ComponentValue::Record(field_out));
            }
            return Ok(ComponentValue::List(out));
        }
        // R4.N Phase 5b (2026-08-27) `list<tuple<{scalar elements}>>`
        // — positional sibling of ListRecord. Read outer `[ptr,
        // count]`, then `count * elem_size` bytes at ptr, decode each
        // element per the pre-baked element plan (offset + prim),
        // emit as `ComponentValue::List` of `ComponentValue::Tuple`.
        LeafKind::ListTuple {
            elements,
            elem_size,
            ..
        } => {
            let ctx = require_mem_ctx(mem_ctx, "list<tuple<{scalars}>>")?;
            let (ptr, count) = lift_pair_i32(host_results, cursor)?;
            if count == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let byte_len = count.checked_mul(*elem_size).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lift_leaf: list<tuple> byte length overflows u32".into(),
                )
            })?;
            let bytes = ctx
                .engine
                .memory_read(ctx.memory, u64::from(ptr), u64::from(byte_len))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let elem_off = i.checked_mul(*elem_size as usize).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<tuple> element offset overflows usize".into(),
                    )
                })?;
                let mut tup_out: Vec<ComponentValue> = Vec::with_capacity(elements.len());
                for el in elements.iter() {
                    let el_off = elem_off.checked_add(el.offset as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "plan lift_leaf: list<tuple> element offset overflows usize"
                                .into(),
                        )
                    })?;
                    let val = decode_scalar_at(el.prim, &bytes, el_off)?;
                    tup_out.push(val);
                }
                out.push(ComponentValue::Tuple(tup_out));
            }
            return Ok(ComponentValue::List(out));
        }
        // R4.N Phase 4 (2026-08-27) `list<list<T>>` — read outer
        // `[ptr, count]`, then `count * 8` bytes at ptr; for each
        // 8-byte pair `[inner_ptr, inner_second]` reconstruct the
        // inner list via the inner leaf's decoder. Phase 4a inner
        // scope: {ListU8, ListScalar, ListString}. Zero-count fast
        // path returns `List(Vec::new())`.
        LeafKind::ListList { inner } => {
            let ctx = require_mem_ctx(mem_ctx, "list<list<T>>")?;
            let (ptr, count) = lift_pair_i32(host_results, cursor)?;
            if count == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let header_bytes = count.checked_mul(8).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lift_leaf: list<list<T>> outer header overflows u32".into(),
                )
            })?;
            let header = ctx
                .engine
                .memory_read(ctx.memory, u64::from(ptr), u64::from(header_bytes))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let off = i.checked_mul(8).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<list<T>> element offset overflows usize"
                            .into(),
                    )
                })?;
                let end = off.checked_add(8).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan lift_leaf: list<list<T>> element end overflows usize".into(),
                    )
                })?;
                let slice = header.get(off..end).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "plan lift_leaf: list<list<T>> element {i} out of buffer \
                         length {}",
                        header.len()
                    ))
                })?;
                let mut a = [0u8; 4];
                a.copy_from_slice(&slice[0..4]);
                let inner_ptr = u32::from_le_bytes(a);
                a.copy_from_slice(&slice[4..8]);
                let inner_second = u32::from_le_bytes(a);
                out.push(decode_inner_list_from_memory(inner, inner_ptr, inner_second, &ctx)?);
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
        | LeafKind::ListBorrow { .. }
        | LeafKind::ListString(_)
        | LeafKind::ListList { .. }
        | LeafKind::ListRecord { .. }
        | LeafKind::ListTuple { .. } => Err(RuntimeError::Unsupported(
            "plan lift_leaf: memfull leaf reached single-slot dispatch path — \
             the top-of-fn early return should have handled it"
                .into(),
        )),
    }
}

/// R4.N Phase 4 (2026-08-27): decode a single inner list element out
/// of guest memory given its `(inner_ptr, inner_second)` u32 pair.
/// Mirrors the lift-side logic of [`LeafKind::ListU8`] /
/// [`LeafKind::ListScalar`] / [`LeafKind::ListString`] — bit-identical
/// to what those top-level leaves would decode from the same
/// pair, only sourced from a nested position inside a
/// `list<list<T>>` outer buffer.
///
/// Phase 4a inner scope: {ListU8, ListScalar, ListString}. Plan
/// builder rejects other kinds at build time; the wildcard is an
/// invariant break.
fn decode_inner_list_from_memory(
    inner: &LeafKind,
    inner_ptr: u32,
    inner_second: u32,
    ctx: &super::MemfullCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    match inner {
        LeafKind::ListU8 => {
            if inner_second == 0 {
                return Ok(ComponentValue::Bytes(alloc::sync::Arc::from(alloc::vec::Vec::<u8>::new())));
            }
            let bytes = ctx
                .engine
                .memory_read(ctx.memory, u64::from(inner_ptr), u64::from(inner_second))
                .map_err(RuntimeError::Engine)?;
            Ok(ComponentValue::Bytes(bytes.into()))
        }
        LeafKind::ListScalar {
            elem_prim,
            elem_size,
            ..
        } => {
            if inner_second == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let byte_len = inner_second.checked_mul(*elem_size).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan decode_inner_list: list<T> byte length overflows u32".into(),
                )
            })?;
            let bytes = ctx
                .engine
                .memory_read(ctx.memory, u64::from(inner_ptr), u64::from(byte_len))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(inner_second as usize);
            for i in 0..inner_second as usize {
                let off = i.checked_mul(*elem_size as usize).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan decode_inner_list: list<T> element offset overflows usize"
                            .into(),
                    )
                })?;
                out.push(decode_scalar_at(*elem_prim, &bytes, off)?);
            }
            Ok(ComponentValue::List(out))
        }
        LeafKind::ListString(encoding) => {
            if inner_second == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let header_bytes = inner_second.checked_mul(8).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan decode_inner_list: list<string> header overflows u32".into(),
                )
            })?;
            let header = ctx
                .engine
                .memory_read(ctx.memory, u64::from(inner_ptr), u64::from(header_bytes))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(inner_second as usize);
            for i in 0..inner_second as usize {
                let off = i.checked_mul(8).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan decode_inner_list: list<string> element offset overflows"
                            .into(),
                    )
                })?;
                let end = off.checked_add(8).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan decode_inner_list: list<string> element end overflows".into(),
                    )
                })?;
                let slice = header.get(off..end).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "plan decode_inner_list: list<string> element {i} out of buffer \
                         length {}",
                        header.len()
                    ))
                })?;
                let mut a = [0u8; 4];
                a.copy_from_slice(&slice[0..4]);
                let str_ptr = u32::from_le_bytes(a);
                a.copy_from_slice(&slice[4..8]);
                let str_tagged = u32::from_le_bytes(a);
                let s = crate::marshal::load_string_dyn(
                    ctx.engine,
                    ctx.memory,
                    str_ptr,
                    str_tagged,
                    *encoding,
                )?;
                out.push(ComponentValue::Str(s));
            }
            Ok(ComponentValue::List(out))
        }
        // R4.N Phase 4b (2026-08-27): fully-recursive nesting —
        // when the inner leaf is itself a `ListList`, recurse into
        // this helper for each outer element to reconstruct its
        // own nested list value. Same recursion the sibling
        // `encode_inner_list_into_memory` does on the lower side.
        LeafKind::ListList { inner: deeper } => {
            if inner_second == 0 {
                return Ok(ComponentValue::List(Vec::new()));
            }
            let header_bytes = inner_second.checked_mul(8).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan decode_inner_list: list<list<T>> header overflows u32".into(),
                )
            })?;
            let header = ctx
                .engine
                .memory_read(ctx.memory, u64::from(inner_ptr), u64::from(header_bytes))
                .map_err(RuntimeError::Engine)?;
            let mut out = Vec::with_capacity(inner_second as usize);
            for i in 0..inner_second as usize {
                let off = i.checked_mul(8).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan decode_inner_list: list<list<T>> element offset overflows"
                            .into(),
                    )
                })?;
                let end = off.checked_add(8).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "plan decode_inner_list: list<list<T>> element end overflows"
                            .into(),
                    )
                })?;
                let slice = header.get(off..end).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "plan decode_inner_list: list<list<T>> element {i} out of buffer \
                         length {}",
                        header.len()
                    ))
                })?;
                let mut a = [0u8; 4];
                a.copy_from_slice(&slice[0..4]);
                let deeper_ptr = u32::from_le_bytes(a);
                a.copy_from_slice(&slice[4..8]);
                let deeper_second = u32::from_le_bytes(a);
                out.push(decode_inner_list_from_memory(
                    deeper,
                    deeper_ptr,
                    deeper_second,
                    ctx,
                )?);
            }
            Ok(ComponentValue::List(out))
        }
        other => Err(RuntimeError::Unsupported(alloc::format!(
            "plan decode_inner_list_from_memory: unsupported inner leaf {other:?} — \
             plan builder should have rejected at build time"
        ))),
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
