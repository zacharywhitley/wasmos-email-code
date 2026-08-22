//! Plan executor — R3-Lower reverse crossing (guest → host trampoline).
//!
//! Mirrors [`lower_via_plan`](super::lower::lower_via_plan) /
//! [`lift_via_plan`](super::lift::lift_via_plan) for the guest → host
//! callback trampoline direction. Exposes [`lift_params_via_plan`] /
//! [`lower_result_via_plan`] (+ their `_memfull` variants) which the
//! trampoline mint sites consult in place of the interpreter's
//! per-aggregate `marshal::lift_flat_component_value_memfree` /
//! `marshal::lower_flat_component_value_memfree` walk.
//!
//! Extracted mechanically from `plan.rs` as part of the plan/ split;
//! boundary matches the source's
//! `// --- R3-Lower — guest → host trampoline direction.` section
//! header. Behaviour is byte-identical to the pre-split site.

use alloc::vec::Vec;

use wasmcm_canonical::{CanonError, ComponentValue};
use wasmcm_host_api::Value;

use crate::marshal::ResourceCtx;
use crate::RuntimeError;

use super::lift::lift_step;
use super::lower::lower_one;
use super::{MarshalPlan, MemfullCtx};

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
