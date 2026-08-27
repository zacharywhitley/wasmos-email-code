//! Plan executor — lower path (host → guest).
//!
//! Executes a compiled [`MarshalPlan`] against a slice of caller
//! [`ComponentValue`]s to produce the flat `Vec<Value>` sequence the
//! adapter or core func consumes. This is the R3 replacement for the
//! interpreter's [`crate::marshal::lower_flat_value`] on the plan-
//! covered surface — see the parent module docstring for coverage
//! semantics.
//!
//! Extracted mechanically from `plan.rs` as part of the plan/ split;
//! boundary matches the source's `// --- Execution — lower.` section
//! header. Behaviour is byte-identical to the pre-split site.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use wasmcm_canonical::{coerce_lower, CanonError, ComponentValue, CoreFlatType, CoreValue};
use wasmcm_host_api::Value;
use wasmcm_ir::PrimValType;

use crate::marshal::ResourceCtx;
use crate::RuntimeError;

use super::{LeafKind, MarshalPlan, MemfullCtx, PlanOp, VariantCasePlan, VariantShape};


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

pub(super) fn lower_one(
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
pub(super) fn value_to_core(v: Value) -> Result<CoreValue, RuntimeError> {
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

pub(super) const fn core_to_value(v: CoreValue) -> Value {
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
        // R4.N Phase 5a (2026-08-27) `list<record<{scalar fields}>>` —
        // per outer element, iterate the pre-baked field plan and
        // encode each scalar field at its baked offset within the
        // element's slot. Element records lay out contiguously in
        // the outer buffer at `elem_size` stride (tail padded to
        // `elem_align`). Plan builder rejects non-scalar fields at
        // build time; the encode side is a straight scalar loop.
        LeafKind::ListRecord {
            fields,
            elem_size,
            elem_align,
        } => {
            let ctx = require_mem_ctx(mem_ctx, "list<record<{scalars}>>")?;
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<record>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let byte_len = count.checked_mul(*elem_size).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lower_leaf: list<record> byte length overflows u32".into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut buf: Vec<u8> = alloc::vec![0u8; byte_len as usize];
                for (i, e) in elems.iter().enumerate() {
                    let ComponentValue::Record(field_values) = e else {
                        return Err(mismatch("list<record> element", e));
                    };
                    if field_values.len() != fields.len() {
                        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                            expected: "record with declared field count",
                            found: "record with mismatched field count",
                        }));
                    }
                    let elem_off = (i as u32) * *elem_size;
                    for (declared, (val_name, val)) in fields.iter().zip(field_values.iter()) {
                        if declared.label != *val_name {
                            return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                                expected: "record field name matches type declaration",
                                found: "record field name mismatch",
                            }));
                        }
                        let field_off = (elem_off + declared.offset) as usize;
                        let field_size = wasmcm_canonical::size_of(&declared.prim) as usize;
                        let end = field_off + field_size;
                        let mut scratch: Vec<u8> = Vec::with_capacity(field_size);
                        encode_scalar_into(declared.prim, val, &mut scratch)?;
                        buf.get_mut(field_off..end)
                            .ok_or_else(|| {
                                RuntimeError::Unsupported(
                                    "plan lower_leaf: list<record> field slot out of buffer"
                                        .into(),
                                )
                            })?
                            .copy_from_slice(&scratch);
                    }
                }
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
        // R4.N Phase 5b (2026-08-27) `list<tuple<{scalar elements}>>`
        // — positional sibling of ListRecord. Per outer element,
        // iterate the pre-baked element plan and encode each scalar
        // at its baked offset within the element's slot. Element
        // tuples lay out contiguously in the outer buffer at
        // `elem_size` stride (tail padded to `elem_align`). Plan
        // builder rejects non-scalar elements at build time.
        LeafKind::ListTuple {
            elements,
            elem_size,
            elem_align,
        } => {
            let ctx = require_mem_ctx(mem_ctx, "list<tuple<{scalars}>>")?;
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<tuple>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let byte_len = count.checked_mul(*elem_size).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lower_leaf: list<tuple> byte length overflows u32".into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut buf: Vec<u8> = alloc::vec![0u8; byte_len as usize];
                for (i, e) in elems.iter().enumerate() {
                    let ComponentValue::Tuple(elem_values) = e else {
                        return Err(mismatch("list<tuple> element", e));
                    };
                    if elem_values.len() != elements.len() {
                        return Err(RuntimeError::Canonical(CanonError::TypeMismatch {
                            expected: "tuple with declared element count",
                            found: "tuple with mismatched element count",
                        }));
                    }
                    let elem_off = (i as u32) * *elem_size;
                    for (declared, val) in elements.iter().zip(elem_values.iter()) {
                        let field_off = (elem_off + declared.offset) as usize;
                        let field_size = wasmcm_canonical::size_of(&declared.prim) as usize;
                        let end = field_off + field_size;
                        let mut scratch: Vec<u8> = Vec::with_capacity(field_size);
                        encode_scalar_into(declared.prim, val, &mut scratch)?;
                        buf.get_mut(field_off..end)
                            .ok_or_else(|| {
                                RuntimeError::Unsupported(
                                    "plan lower_leaf: list<tuple> element slot out of buffer"
                                        .into(),
                                )
                            })?
                            .copy_from_slice(&scratch);
                    }
                }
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
        // R4.N Phase 4 (2026-08-27) `list<list<T>>` — per outer
        // element, invoke the INNER leaf's encoder to produce that
        // element's `(inner_ptr, inner_second)` u32 pair; write both
        // as little-endian into a running outer header buffer.
        // Then allocate the outer header (`count * 8` bytes at
        // align 4), memory-write it, emit `[outer_ptr, outer_count]`.
        //
        // Phase 4a scope: inner ∈ {ListU8, ListScalar, ListString}.
        // The plan builder rejects other inner kinds at build time,
        // so the exhaustive match below only handles those three.
        LeafKind::ListList { inner } => {
            let ctx = require_mem_ctx(mem_ctx, "list<list<T>>")?;
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<list<T>>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let header_bytes = count.checked_mul(8).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lower_leaf: list<list<T>> header byte length overflows u32"
                        .into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut header: Vec<u8> = Vec::with_capacity(header_bytes as usize);
                for e in elems {
                    let (inner_ptr, inner_second) =
                        encode_inner_list_into_memory(inner, e, &ctx)?;
                    header.extend_from_slice(&inner_ptr.to_le_bytes());
                    header.extend_from_slice(&inner_second.to_le_bytes());
                }
                debug_assert_eq!(
                    header.len() as u32,
                    header_bytes,
                    "list<list<T>> outer header byte length mismatches count * 8"
                );
                let p = crate::marshal::call_realloc_dyn(
                    ctx.engine,
                    ctx.realloc,
                    4,
                    header_bytes,
                )?;
                ctx.engine
                    .memory_write(ctx.memory, u64::from(p), &header)
                    .map_err(RuntimeError::Engine)?;
                p
            };
            #[allow(clippy::cast_possible_wrap)]
            {
                out.push(Value::I32(ptr as i32));
                out.push(Value::I32(count as i32));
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
        // R4.N Phase 3 (2026-08-27) `list<string>` — per-element
        // encode each string into its own payload via
        // `encode_string`, allocate + memory-write each payload,
        // append the resulting `[str_ptr, str_tagged]` i32 pair into
        // a running header buffer; then allocate the outer header
        // buffer (`count * 8` bytes at align 4), write it, emit the
        // outer `[ptr, count]`. Buffer layout is byte-identical to
        // what the interpreter's `store_value_at_dyn` walker would
        // produce for `list<string>`.
        LeafKind::ListString(encoding) => {
            let ctx = require_mem_ctx(mem_ctx, "list<string>")?;
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<string>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let header_bytes = count.checked_mul(8).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan lower_leaf: list<string> header byte length overflows u32".into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut header: Vec<u8> = Vec::with_capacity(header_bytes as usize);
                for e in elems {
                    let ComponentValue::Str(s) = e else {
                        return Err(mismatch("list<string> element", e));
                    };
                    let (payload, tagged, align) =
                        crate::marshal::encode_string(s, *encoding)?;
                    #[allow(clippy::cast_possible_truncation)]
                    let payload_len = payload.len() as u32;
                    let str_ptr = if payload_len == 0 {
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
                    header.extend_from_slice(&str_ptr.to_le_bytes());
                    header.extend_from_slice(&tagged.to_le_bytes());
                }
                debug_assert_eq!(
                    header.len() as u32,
                    header_bytes,
                    "list<string> header byte length mismatches count * 8"
                );
                let p = crate::marshal::call_realloc_dyn(
                    ctx.engine,
                    ctx.realloc,
                    4,
                    header_bytes,
                )?;
                ctx.engine
                    .memory_write(ctx.memory, u64::from(p), &header)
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

/// R4.N Phase 4 (2026-08-27): encode a single inner list element
/// into guest memory and return the `(inner_ptr, inner_second)` u32
/// pair its outer wire would carry. Mirrors the lower-side logic of
/// [`LeafKind::ListU8`] / [`LeafKind::ListScalar`] /
/// [`LeafKind::ListString`] — bit-identical, since a `list<list<T>>`
/// element's payload IS the exact same payload the top-level leaf
/// would produce, only written into a heap buffer rather than a flat
/// `Value` pair.
///
/// Phase 4a scope: `inner` MUST be one of the three variants above.
/// The plan builder rejects other kinds at build time so no `_ =>`
/// arm reaches production; the wildcard here is an invariant break.
fn encode_inner_list_into_memory(
    inner: &LeafKind,
    v: &ComponentValue,
    ctx: &MemfullCtx<'_>,
) -> Result<(u32, u32), RuntimeError> {
    match inner {
        LeafKind::ListU8 => {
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
            Ok((ptr, count))
        }
        LeafKind::ListScalar {
            elem_prim,
            elem_size,
            elem_align,
        } => {
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<T>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let byte_len = count.checked_mul(*elem_size).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan encode_inner_list: list<T> byte length overflows u32".into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut buf = Vec::with_capacity(byte_len as usize);
                for e in elems {
                    encode_scalar_into(*elem_prim, e, &mut buf)?;
                }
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
            Ok((ptr, count))
        }
        LeafKind::ListString(encoding) => {
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<string>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let header_bytes = count.checked_mul(8).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan encode_inner_list: list<string> header overflows u32".into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut header: Vec<u8> = Vec::with_capacity(header_bytes as usize);
                for e in elems {
                    let ComponentValue::Str(s) = e else {
                        return Err(mismatch("list<string> element", e));
                    };
                    let (payload, tagged, align) =
                        crate::marshal::encode_string(s, *encoding)?;
                    #[allow(clippy::cast_possible_truncation)]
                    let payload_len = payload.len() as u32;
                    let str_ptr = if payload_len == 0 {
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
                    header.extend_from_slice(&str_ptr.to_le_bytes());
                    header.extend_from_slice(&tagged.to_le_bytes());
                }
                let p = crate::marshal::call_realloc_dyn(
                    ctx.engine,
                    ctx.realloc,
                    4,
                    header_bytes,
                )?;
                ctx.engine
                    .memory_write(ctx.memory, u64::from(p), &header)
                    .map_err(RuntimeError::Engine)?;
                p
            };
            Ok((ptr, count))
        }
        // R4.N Phase 4b (2026-08-27): fully-recursive nesting —
        // when the inner leaf is itself a `ListList`, recurse into
        // this helper for each outer element to produce that
        // element's own `(ptr, count)` outer wire, then pack the
        // resulting pairs into the enclosing outer buffer. Same
        // recursion the plan builder does at compile time.
        LeafKind::ListList { inner: deeper } => {
            let elems = match v {
                ComponentValue::List(l) => l.as_slice(),
                other => return Err(mismatch("list<list<T>>", other)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let count = elems.len() as u32;
            let header_bytes = count.checked_mul(8).ok_or_else(|| {
                RuntimeError::Unsupported(
                    "plan encode_inner_list: list<list<T>> header overflows u32".into(),
                )
            })?;
            let ptr = if count == 0 {
                0
            } else {
                let mut header: Vec<u8> = Vec::with_capacity(header_bytes as usize);
                for e in elems {
                    let (inner_ptr, inner_second) =
                        encode_inner_list_into_memory(deeper, e, ctx)?;
                    header.extend_from_slice(&inner_ptr.to_le_bytes());
                    header.extend_from_slice(&inner_second.to_le_bytes());
                }
                let p = crate::marshal::call_realloc_dyn(
                    ctx.engine,
                    ctx.realloc,
                    4,
                    header_bytes,
                )?;
                ctx.engine
                    .memory_write(ctx.memory, u64::from(p), &header)
                    .map_err(RuntimeError::Engine)?;
                p
            };
            Ok((ptr, count))
        }
        other => Err(RuntimeError::Unsupported(alloc::format!(
            "plan encode_inner_list_into_memory: unsupported inner leaf {other:?} — \
             plan builder should have rejected at build time"
        ))),
    }
}

/// Extract a [`MemfullCtx`] from `mem_ctx` or surface a diagnostic
/// naming the offending shape when the caller neglected to route
/// through the memfull entry point.
pub(super) fn require_mem_ctx<'a>(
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
pub(super) fn decode_scalar_at(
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

pub(super) fn mismatch(expected: &'static str, found: &ComponentValue) -> RuntimeError {
    RuntimeError::Canonical(CanonError::TypeMismatch {
        expected,
        found: found.kind_str(),
    })
}
