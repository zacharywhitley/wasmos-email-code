//! Canon-lower support helpers — small self-contained pieces the
//! `impl<E: HostEngine> Runtime<E>` mint / lower / lift synthesis
//! paths call into.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains:
//!   - `component_func_ty_to_core` + `LowerCoreSignature` — turn a
//!     component `FuncType` into an emitted core `FuncType` + per-
//!     param / result [`ValShape`] classification, with the
//!     canonical-ABI spill flags the trampoline needs
//!   - `any_shape_needs_memory` — quick memory-needed predicate
//!   - `resource_rep_core_ty` + `read_rep_arg` + `rep_value_to_core`
//!     — resource-`rep` bridging helpers
//!   - `read_handle_arg` / `read_handle_u32_arg` / `read_future_handle_arg`
//!     / `read_ptr_len_args` / `read_future_read_write_args`
//!     / `read_waitable_set_handle_arg` / `read_stream_handle_arg`
//!     / `read_waitable_set_mem_args` / `read_stream_read_write_args`
//!     / `read_waitable_join_args` — canon-lower argument parsers
//!     the resource / async trampolines share
//!   - `pack_stream_result` — packs an M12d stream-op result into
//!     an i32 (low 4 bits status, high 28 bits count)
//!   - `scalar_value_to_component` + `component_value_to_scalar`
//!     — scalar-only fast-path Value <-> ComponentValue bridging
//!
//! Every extracted top-level item is `pub(crate)` — the internal
//! call graph is unchanged from the pre-split shape.

use alloc::string::String;
use alloc::vec::Vec;

use wasmcm_canonical::{ComponentValue, ResourceHandle, MAX_FLAT_RESULTS};
use wasmcm_ir::{
    Component, DefValType, FuncType, PrimValType, ResourceType, TypeDef, TypeIdx, ValType,
};
use wasmcm_host_api::Value;

use crate::{
    marshal, resolve_type_def, val_shape_of, RuntimeError, ScalarKind, ValShape,
};

/// Build the wasmcm-host-api core [`wasmcm_host_api::FuncType`] for a
/// canon-lower target's CM func signature, alongside the per-param /
/// result [`ValShape`] classification the trampoline needs at call
/// time.
///
/// Holdout-3: widened past the scalar-only ceiling.  Params / results
/// whose transitive flat form is memory-free (records / tuples /
/// variants / options / results / enums / flags / own / borrow) also
/// flow through, with each aggregate contributing its full flat
/// sequence to the emitted [`wasmcm_host_api::FuncType`].  `string` /
/// `list<T>` / any aggregate holding one is classified as
/// [`ValShape::MemoryMode`] and rides the widened memfull trampoline.
///
/// M7 wall #1 (retptr protocol): the emitted core signature honours
/// the canonical-ABI `flatten_functype(opts, ft, 'lower')` spill rule.
/// When the concatenated result flat sequence exceeds
/// [`wasmcm_canonical::MAX_FLAT_RESULTS`] the results are moved out
/// of the return-value list and reported through a synthetic `i32`
/// retptr appended to the params, matching the shim shape wit-
/// component / wit-bindgen emit for a canon-lowered import whose
/// result does not fit into a single flat slot. The
/// [`LowerCoreSignature::results_spilled`] flag tells the trampoline
/// body to write the returned [`ComponentValue`] into guest memory
/// at the caller-supplied retptr rather than onto the flat wire.
///
/// The mirror rule for a params-side overflow (all params collapse
/// into a single `[i32]` retptr into a tuple in guest memory) is
/// classified with [`LowerCoreSignature::params_spilled`]; the
/// current memfull trampoline body refuses that shape with a clean
/// diagnostic — result-spill is the immediate M7 unblock.
pub(crate) fn component_func_ty_to_core(
    component: &Component,
    local_types: Option<&[Option<TypeDef>]>,
    ty: &wasmcm_ir::FuncType,
) -> Result<LowerCoreSignature, RuntimeError> {
    let mut params_flat = Vec::with_capacity(ty.params.len());
    let mut param_shapes = Vec::with_capacity(ty.params.len());
    for (_, vt) in &ty.params {
        let shape = val_shape_of(component, local_types, vt)?;
        match &shape {
            ValShape::Scalar(k) => params_flat.push(core_valtype_of(*k)),
            ValShape::Aggregate { flat, .. } | ValShape::MemoryMode { flat, .. } => {
                params_flat.extend_from_slice(flat);
            }
        }
        param_shapes.push(shape);
    }
    let (results_flat, result_shape) = match &ty.result {
        None => (Vec::new(), None),
        Some(vt) => {
            let shape = val_shape_of(component, local_types, vt)?;
            let flat: Vec<wasmcm_host_api::ValType> = match &shape {
                ValShape::Scalar(k) => alloc::vec![core_valtype_of(*k)],
                ValShape::Aggregate { flat, .. } | ValShape::MemoryMode { flat, .. } => {
                    flat.clone()
                }
            };
            (flat, Some(shape))
        }
    };
    // Canonical-ABI `flatten_functype(opts, ft, 'lower')` spill rules
    // (`CanonicalABI.md` §Flattening):
    //   if len(flat_params)  > MAX_FLAT_PARAMS:  flat_params  = [i32]
    //   if len(flat_results) > MAX_FLAT_RESULTS: flat_params += [i32]
    //                                            flat_results = []
    // Both retptrs are `i32` pointers into the caller's linear memory;
    // the memfull trampoline body dereferences them against
    // `HostCallbackMemory::memory` at call time.
    let params_spilled = params_flat.len() > wasmcm_canonical::MAX_FLAT_PARAMS;
    let results_spilled = results_flat.len() > MAX_FLAT_RESULTS;
    let (core_params, core_results) = {
        let mut cp: Vec<wasmcm_host_api::ValType> = if params_spilled {
            alloc::vec![wasmcm_host_api::ValType::I32]
        } else {
            params_flat
        };
        let cr: Vec<wasmcm_host_api::ValType> = if results_spilled {
            cp.push(wasmcm_host_api::ValType::I32);
            Vec::new()
        } else {
            results_flat
        };
        (cp, cr)
    };
    Ok(LowerCoreSignature {
        core_ty: wasmcm_host_api::FuncType {
            params: core_params,
            results: core_results,
        },
        param_shapes,
        result_shape,
        params_spilled,
        results_spilled,
    })
}

/// Return shape of [`component_func_ty_to_core`]. The `core_ty` is
/// what the engine sees on the wire (already retptr-adjusted per the
/// canon-lower spill rules); `param_shapes` / `result_shape` describe
/// the CM-level view the trampoline body needs to lift/lower against.
/// The `*_spilled` flags identify which retptr(s) are appended to
/// `core_ty.params`, so the trampoline can carve them off before
/// walking the per-param shape list.
pub(crate) struct LowerCoreSignature {
    pub(crate) core_ty: wasmcm_host_api::FuncType,
    pub(crate) param_shapes: Vec<ValShape>,
    pub(crate) result_shape: Option<ValShape>,
    pub(crate) params_spilled: bool,
    pub(crate) results_spilled: bool,
}

/// Does any [`ValShape`] in this iterator require guest memory
/// access?  Used at trampoline synthesis time to decide between the
/// classic [`HostFuncCallback`] path and the widened
/// [`HostFuncCallbackExt`] path that carries a `&dyn HostEngine`.
pub(crate) fn any_shape_needs_memory<'a>(shapes: impl IntoIterator<Item = &'a ValShape>) -> bool {
    shapes.into_iter().any(|s| matches!(s, ValShape::MemoryMode { .. }))
}

/// Resolve the core-Wasm value type a resource type's declared `rep`
/// flattens to. Consumed by the `canon resource.new` / `canon resource.rep`
/// trampoline synthesis to shape the callback's host-facing arg /
/// result vectors.
///
/// The CM spec's `resourcetype` grammar names the rep as a core valtype
/// (`i32` in every known component today, but we honour whatever the
/// component declared). `V128` / `FuncRef` / `ExternRef` reps have no
/// sensible `Value` mapping and refuse here at synthesis time.
pub(crate) fn resource_rep_core_ty(
    component: &Component,
    target: TypeIdx,
) -> Result<wasmcm_host_api::ValType, RuntimeError> {
    let rep = match resolve_type_def(component, target) {
        Some(TypeDef::Resource(ResourceType::Defined(dr))) => dr.rep,
        // Imported / abstract resources have no rep the runtime can see;
        // they should never appear as the target of a `canon
        // resource.new` (guest can only mint handles it defined). The
        // validator would catch this, but be defensive.
        _ => {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "canon-resource trampoline: type_idx={:?} does not resolve to a \
                 component-defined resource — imported / abstract resources have no \
                 declared rep and cannot back `canon resource.new`",
                target.0,
            )));
        }
    };
    match rep {
        wasmcm_ir::CoreValType::I32 => Ok(wasmcm_host_api::ValType::I32),
        wasmcm_ir::CoreValType::I64 => Ok(wasmcm_host_api::ValType::I64),
        wasmcm_ir::CoreValType::F32 => Ok(wasmcm_host_api::ValType::F32),
        wasmcm_ir::CoreValType::F64 => Ok(wasmcm_host_api::ValType::F64),
        other => Err(RuntimeError::Unsupported(alloc::format!(
            "canon-resource trampoline: type_idx={:?} declares rep {other:?} — only \
             I32/I64/F32/F64 reps are wired at this milestone",
            target.0,
        ))),
    }
}

/// Extract the single `rep`-typed [`Value`] arg from a resource-canon
/// trampoline's callback and normalise it to a `u64` for storage in the
/// [`ResourceTable`]. F32 / F64 reps are bit-cast to their integer
/// representation so the table stays type-erased.
pub(crate) fn read_rep_arg(args: &[Value], rep_ty: wasmcm_host_api::ValType) -> Result<u64, String> {
    match (args, rep_ty) {
        #[allow(clippy::cast_sign_loss)]
        ([Value::I32(x)], wasmcm_host_api::ValType::I32) => Ok(u64::from(*x as u32)),
        #[allow(clippy::cast_sign_loss)]
        ([Value::I64(x)], wasmcm_host_api::ValType::I64) => Ok(*x as u64),
        ([Value::F32(x)], wasmcm_host_api::ValType::F32) => Ok(u64::from(x.to_bits())),
        ([Value::F64(x)], wasmcm_host_api::ValType::F64) => Ok(x.to_bits()),
        _ => Err(alloc::format!(
            "canon-resource trampoline: expected one {rep_ty:?} arg, got {args:?}"
        )),
    }
}

/// Inverse of [`read_rep_arg`]: recover a [`Value`] result from the
/// `u64` stored in the resource table.
pub(crate) fn rep_value_to_core(rep: u64, rep_ty: wasmcm_host_api::ValType) -> Value {
    match rep_ty {
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        wasmcm_host_api::ValType::I32 => Value::I32(rep as u32 as i32),
        #[allow(clippy::cast_possible_wrap)]
        wasmcm_host_api::ValType::I64 => Value::I64(rep as i64),
        #[allow(clippy::cast_possible_truncation)]
        wasmcm_host_api::ValType::F32 => Value::F32(f32::from_bits(rep as u32)),
        wasmcm_host_api::ValType::F64 => Value::F64(f64::from_bits(rep)),
        // The other core valtypes are refused up front by
        // `resource_rep_core_ty`; hitting them here means a synthesis-
        // time invariant was violated.
        _ => Value::I32(0),
    }
}

/// Extract the single `[handle: i32]` arg from a resource-canon
/// trampoline's callback and return it as a [`ResourceHandle`].
pub(crate) fn read_handle_arg(args: &[Value]) -> Result<ResourceHandle, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(ResourceHandle::new(*h as u32)),
        _ => Err(alloc::format!(
            "canon-resource trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// Extract a single `[handle: i32]` arg as a bare `u32` — used by the
/// M12a error-context canon trampolines whose handles are plain
/// integer slot indices rather than the generation-checked
/// [`ResourceHandle`] shape.
pub(crate) fn read_handle_u32_arg(args: &[Value]) -> Result<u32, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(*h as u32),
        _ => Err(alloc::format!(
            "canon error-context trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// M12b: extract the single `[handle: i32]` arg from a future-canon
/// trampoline. Returns the raw u32 the future table decodes (the
/// low bit selects readable vs writable end — see
/// [`FutureTable::unpack`]).
pub(crate) fn read_future_handle_arg(args: &[Value]) -> Result<u32, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(*h as u32),
        _ => Err(alloc::format!(
            "canon-future trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// Extract a `[ptr: i32, len: i32]` pair from a canon trampoline's
/// callback arg vector.  Used by the M12a error-context `new` /
/// `debug-message` trampolines whose signatures pack a (ptr, len) or
/// (handle, out_ptr) pair.
pub(crate) fn read_ptr_len_args(args: &[Value]) -> Result<(u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(a), Value::I32(b)] => Ok((*a as u32, *b as u32)),
        _ => Err(alloc::format!(
            "canon error-context trampoline: expected two i32 args, got {args:?}"
        )),
    }
}

/// M12b: extract `[handle: i32, address: i32]` args from a
/// future.read / future.write trampoline. The address is captured
/// for a documented tier-A trap; it does not participate in the
/// state-machine transition.
pub(crate) fn read_future_read_write_args(args: &[Value]) -> Result<(u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h), Value::I32(a)] => Ok((*h as u32, *a as u32)),
        _ => Err(alloc::format!(
            "canon-future trampoline: expected [handle:i32, address:i32], got {args:?}"
        )),
    }
}

/// M12e-alpha: extract a single `[set_handle: i32]` arg for
/// `waitable-set.drop`.
pub(crate) fn read_waitable_set_handle_arg(args: &[Value]) -> Result<u32, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(*h as u32),
        _ => Err(alloc::format!(
            "canon waitable-set trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// M12d: extract the single `[handle: i32]` arg from a stream-canon
/// trampoline. Returns the raw u32 the stream table decodes (low bit
/// selects readable vs writable end — see [`StreamTable::unpack`]).
pub(crate) fn read_stream_handle_arg(args: &[Value]) -> Result<u32, String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h)] => Ok(*h as u32),
        _ => Err(alloc::format!(
            "canon-stream trampoline: expected one i32 handle arg, got {args:?}"
        )),
    }
}

/// M12e-alpha: extract `[set: i32, address: i32]` args for
/// `waitable-set.poll` / `waitable-set.wait`. The address is where
/// the beta scheduler will write the 8-byte event payload — alpha
/// ignores it (poll always emits NONE, wait traps before writing).
pub(crate) fn read_waitable_set_mem_args(args: &[Value]) -> Result<(u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(s), Value::I32(a)] => Ok((*s as u32, *a as u32)),
        _ => Err(alloc::format!(
            "canon waitable-set trampoline: expected [set:i32, address:i32], got {args:?}"
        )),
    }
}

/// M12d: extract `[handle: i32, ptr: i32, len: i32]` args from a
/// stream.read / stream.write trampoline. The ptr + len are captured
/// for the documented tier-A behaviour (payload lift/lower against
/// guest memory is deferred); they do not participate in the
/// state-machine transition today.
pub(crate) fn read_stream_read_write_args(args: &[Value]) -> Result<(u32, u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(h), Value::I32(p), Value::I32(l)] => {
            Ok((*h as u32, *p as u32, *l as u32))
        }
        _ => Err(alloc::format!(
            "canon-stream trampoline: expected [handle:i32, ptr:i32, len:i32], got {args:?}"
        )),
    }
}

/// M12e-alpha: extract `[waitable: i32, set: i32]` args for
/// `waitable.join`.
pub(crate) fn read_waitable_join_args(args: &[Value]) -> Result<(u32, u32), String> {
    match args {
        #[allow(clippy::cast_sign_loss)]
        [Value::I32(w), Value::I32(s)] => Ok((*w as u32, *s as u32)),
        _ => Err(alloc::format!(
            "canon waitable.join trampoline: expected [waitable:i32, set:i32], got {args:?}"
        )),
    }
}

/// M12d: pack a `(count, status)` pair into the CM canonical-ABI
/// `{count, status}` bit-packed i32 word (`CanonicalABI.md`
/// §Streams). Layout: low 4 bits carry the status enum; high 28 bits
/// carry the item count. Chosen to match wasmtime's stream-return
/// packing so the wire behaviour is spec-adjacent even though tier A
/// only ever emits COMPLETED / CLOSED / BLOCKED. The 28-bit ceiling
/// (~268M items per op) is far above the tier-A default ring
/// capacity; a widened tier that reports > 2^28 items would need to
/// segment the return.
#[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
pub(crate) fn pack_stream_result(count: u32, status: u8) -> i32 {
    let masked_status = u32::from(status) & 0x0F;
    // Cap count at 28 bits to defend the packing invariant.
    let clamped_count = count.min((1u32 << 28) - 1);
    ((clamped_count << 4) | masked_status) as i32
}

/// Canonical-ABI status word returned by stream.read / stream.write /
/// stream.cancel-* per CM `CanonicalABI.md` §Streams. Tier A only
/// ever emits COMPLETED (cancel), CLOSED (drained-and-writer-dropped
/// read), and BLOCKED (writer-alive-empty-buffer read OR
/// buffer-full write).
#[allow(dead_code)]
pub(crate) mod stream_status {
    /// The op completed synchronously — items were transferred (or the
    /// cancellation observed). Tier-A cancel arms return this.
    pub(crate) const COMPLETED: u8 = 0;
    /// The far end has dropped and the buffer is fully drained — no
    /// further items will arrive. A tier-A guest-side stream.read on
    /// a drained-and-writer-dropped slot returns this.
    pub(crate) const CLOSED: u8 = 1;
    /// The op could not complete synchronously and would block — the
    /// buffer is empty (for a read) or full (for a write). Tier A
    /// emits this on the guest-side trampoline when there is no
    /// payload to observe and the far end is still alive; the CM spec
    /// has the scheduler unblock this, tier A has no scheduler.
    pub(crate) const BLOCKED: u8 = 2;
    /// The op was cancelled. Reserved for tier B (real cancellation
    /// paths); tier A cancel arms return COMPLETED.
    pub(crate) const CANCELLED: u8 = 3;
}

/// Which core-Wasm value type a Component-Model scalar arm flattens to
/// per `CanonicalABI.md` §Flattening. Used both by
/// [`component_func_ty_to_core`] and by the trampoline arms.
pub(crate) const fn core_valtype_of(k: ScalarKind) -> wasmcm_host_api::ValType {
    match k {
        ScalarKind::Bool
        | ScalarKind::S8
        | ScalarKind::U8
        | ScalarKind::S16
        | ScalarKind::U16
        | ScalarKind::S32
        | ScalarKind::U32
        | ScalarKind::Char => wasmcm_host_api::ValType::I32,
        ScalarKind::S64 | ScalarKind::U64 => wasmcm_host_api::ValType::I64,
        ScalarKind::F32 => wasmcm_host_api::ValType::F32,
        ScalarKind::F64 => wasmcm_host_api::ValType::F64,
    }
}

/// M12c: map a [`wasmcm_ir::ContextValType`] to the corresponding
/// host-api core [`wasmcm_host_api::ValType`].  The wire only admits
/// I32 / I64 for `context.get` / `context.set`.
pub(crate) const fn context_valtype_to_host(
    ty: wasmcm_ir::ContextValType,
) -> wasmcm_host_api::ValType {
    match ty {
        wasmcm_ir::ContextValType::I32 => wasmcm_host_api::ValType::I32,
        wasmcm_ir::ContextValType::I64 => wasmcm_host_api::ValType::I64,
    }
}

/// Lift a core-Wasm [`Value`] into a [`ComponentValue`] per the scalar
/// arm's canonical-ABI rules. Refuses on discriminant mismatch.
pub(crate) fn scalar_value_to_component(v: Value, k: ScalarKind) -> Result<ComponentValue, String> {
    match (v, k) {
        (Value::I32(x), ScalarKind::Bool) => Ok(ComponentValue::Bool(x != 0)),
        #[allow(clippy::cast_possible_truncation)]
        (Value::I32(x), ScalarKind::S8) => Ok(ComponentValue::S8(x as i8)),
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        (Value::I32(x), ScalarKind::U8) => Ok(ComponentValue::U8(x as u32 as u8)),
        #[allow(clippy::cast_possible_truncation)]
        (Value::I32(x), ScalarKind::S16) => Ok(ComponentValue::S16(x as i16)),
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        (Value::I32(x), ScalarKind::U16) => Ok(ComponentValue::U16(x as u32 as u16)),
        (Value::I32(x), ScalarKind::S32) => Ok(ComponentValue::S32(x)),
        #[allow(clippy::cast_sign_loss)]
        (Value::I32(x), ScalarKind::U32) => Ok(ComponentValue::U32(x as u32)),
        (Value::I32(x), ScalarKind::Char) => {
            #[allow(clippy::cast_sign_loss)]
            let raw = x as u32;
            char::from_u32(raw)
                .ok_or_else(|| {
                    alloc::format!(
                        "canon-lower trampoline: i32=0x{raw:08x} is not a valid Unicode \
                     scalar value"
                    )
                })
                .map(ComponentValue::Char)
        }
        (Value::I64(x), ScalarKind::S64) => Ok(ComponentValue::S64(x)),
        #[allow(clippy::cast_sign_loss)]
        (Value::I64(x), ScalarKind::U64) => Ok(ComponentValue::U64(x as u64)),
        (Value::F32(x), ScalarKind::F32) => Ok(ComponentValue::F32(x)),
        (Value::F64(x), ScalarKind::F64) => Ok(ComponentValue::F64(x)),
        (other, want) => Err(alloc::format!(
            "canon-lower trampoline: core value {other:?} does not match declared \
             scalar kind {want:?}"
        )),
    }
}

/// Lower a [`ComponentValue`] into a core-Wasm [`Value`] per the
/// scalar arm's canonical-ABI rules. Refuses on arm mismatch.
pub(crate) fn component_value_to_scalar(cv: &ComponentValue, k: ScalarKind) -> Result<Value, String> {
    match (cv, k) {
        (ComponentValue::Bool(b), ScalarKind::Bool) => Ok(Value::I32(i32::from(*b))),
        (ComponentValue::S8(x), ScalarKind::S8) => Ok(Value::I32(i32::from(*x))),
        (ComponentValue::U8(x), ScalarKind::U8) => Ok(Value::I32(i32::from(*x))),
        (ComponentValue::S16(x), ScalarKind::S16) => Ok(Value::I32(i32::from(*x))),
        (ComponentValue::U16(x), ScalarKind::U16) => Ok(Value::I32(i32::from(*x))),
        (ComponentValue::S32(x), ScalarKind::S32) => Ok(Value::I32(*x)),
        #[allow(clippy::cast_possible_wrap)]
        (ComponentValue::U32(x), ScalarKind::U32) => Ok(Value::I32(*x as i32)),
        (ComponentValue::S64(x), ScalarKind::S64) => Ok(Value::I64(*x)),
        #[allow(clippy::cast_possible_wrap)]
        (ComponentValue::U64(x), ScalarKind::U64) => Ok(Value::I64(*x as i64)),
        (ComponentValue::F32(x), ScalarKind::F32) => Ok(Value::F32(*x)),
        (ComponentValue::F64(x), ScalarKind::F64) => Ok(Value::F64(*x)),
        (ComponentValue::Char(c), ScalarKind::Char) =>
        {
            #[allow(clippy::cast_possible_wrap)]
            Ok(Value::I32(*c as u32 as i32))
        }
        (other, want) => Err(alloc::format!(
            "canon-lower trampoline: dispatcher returned {other:?} but the declared \
             scalar kind is {want:?}"
        )),
    }
}

/// M15.7g: sentinel base for "synthetic imported-scope SubResource
/// preimage" values threaded via
/// [`ResourceCtx::local_to_outer_res`](crate::marshal::ResourceCtx::local_to_outer_res).
///
/// The `local_to_outer` vec [`resolve_interface_func_slot`] returns is
/// `Vec<Option<TypeIdx>>` — an outer-scope [`TypeIdx`] preimage per
/// interface-local slot. Its historical population covers only slots
/// the outer transitively aliased (via `Alias::Outer` or
/// `Alias::InstanceExport { sort: Type, ... }`); an interface's
/// `type (sub resource)` export that the outer's Rust body never
/// touches stays `None`. M15.7f patched this at the read end
/// ([`crate::marshal::resolve_resource_id_local`]) with a last-resort
/// synthesized imported-scope [`ResourceId`], but the fix masked any
/// legitimately-invalid [`TypeIdx`] the walker reached.
///
/// M15.7g tightens the write end: after the outer-alias scan,
/// [`resolve_interface_func_slot`] does one more pass and, for each
/// still-`None` `Export(Type(SubResource))` slot `s`, writes a
/// sentinel [`TypeIdx`] value `SUBRES_SYNTH_BASE + s` into
/// `local_to_outer[s]`. The read end recognises the sentinel range,
/// decodes `slot = outer.0 - SUBRES_SYNTH_BASE`, and returns
/// `ResourceId::new(u32::MAX, slot)` — byte-identical to the M15.7f
/// fallback. The fallback keeps its shape but its actionable surface
/// shrinks to "an Own/Borrow arm reached a local slot the eager scan
/// did NOT cover", which strictly indicates a scan gap rather than
/// the-shape-M15.7f-anticipated.
///
/// Sentinel range: `[SUBRES_SYNTH_BASE, u32::MAX]`. Reserves the top
/// 64K u32 values (`0xFFFF_0000 ..= u32::MAX`). A legitimate outer
/// [`TypeIdx`] can never land here in practice — `types_by_idx` is
/// bounded by the parser's `u32` slot counter, and no concrete corpus
/// approaches even 2^20 slots. The base is deliberately conservative
/// (leaves 64K room) rather than a single sentinel so per-slot
/// decoding stays a subtraction rather than a table lookup.
pub(crate) const SUBRES_SYNTH_BASE: u32 = 0xFFFF_0000;
