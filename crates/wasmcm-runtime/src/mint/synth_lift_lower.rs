//! `Runtime::synthesize_lift_to_lower_adapter` — canon-lift
//! synthesis, interleaved between the mint variants in the original
//! file order because canon-lower shim generation reaches for it
//! mid-mint.
//!
//! Mechanically extracted from `mint/mod.rs` per the sibling-extract
//! second-pass pattern already applied to `runtime_instance/` and
//! `exports/`. No logic changes from the pre-split shape.
//!
//! The full extracted-from module doc lives in `mint/mod.rs`.

use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::{ComponentValue, CoreValue};
use wasmcm_host_api::{FuncHandle, HostEngine, Value};
use wasmcm_ir::{Component, DefValType, TypeDef, TypeIdx, ValType};

use crate::{
    marshal, HostCallbackMemory, InstanceResources, LowerCoreSignature, OuterCtx,
    ResolvedCanonOpts, Runtime, RuntimeError, ValShape,
};

impl<E: HostEngine> Runtime<E> {
    /// Widened counterpart to
    /// [`Self::mint_host_callback_handle_with_local`] — used when the
    /// signature classifies at least one param / result to
    /// [`ValShape::MemoryMode`] (`string`, `list<T>`, or nested
    /// aggregate), or when the canon-lower spill rules move params /
    /// results onto a retptr into guest memory.  Threads engine +
    /// memory + realloc through the widened [`HostFuncCallbackExt`]
    /// surface so the closure body can dereference `(ptr, len)`
    /// pairs / retptr addresses against guest memory + drive
    /// `cabi_realloc` for outbound lowers.
    ///
    /// M7 wall #1: when `results_spilled` is true, the incoming
    /// `core_ty` already lists a trailing `i32` retptr on `params`
    /// (per `flatten_functype(opts, ft, 'lower')` in
    /// `CanonicalABI.md`). The trampoline body reads that pointer off
    /// the last flat slot and, after the host dispatch returns the
    /// CM-level [`ComponentValue`], calls
    /// [`marshal::store_value_at_dyn`] to write it into guest memory
    /// at that address; the core return list is empty. When
    /// `params_spilled` is true (all params collapse to a single
    /// `[i32]` retptr into a tuple in guest memory), the current
    /// walker refuses cleanly — that case has not tripped in any live
    /// probe yet.
    /// Wall 7 (lift-to-lower adapter): synthesize a bridge trampoline
    /// for a canon-lower whose target is a wac-composed shim's
    /// re-exported handle carrying the LIFT-shape core signature —
    /// the wall-6 shape check flags the divergence and delegates
    /// here.
    ///
    /// # Adapter model
    ///
    /// The `wit-bindgen 0.36+` shim-component pattern satisfies its
    /// `import-func-<name>` import from the outer component's own
    /// `canon lift core_func ty (memory M realloc R string-encoding E)`
    /// — the underlying core func lives in the OUTER's core instance
    /// and reads/writes its memory-mode params + results through the
    /// OUTER's (memory M, realloc R, string-encoding E) canon-opt
    /// bag. The shim re-exports that raw handle unchanged; when a
    /// downstream component canon-lowers the same interface func
    /// (with its own guest-side memory / realloc / encoding opts)
    /// the two directions' flat forms diverge whenever the CM
    /// signature spills through the retptr rule:
    ///
    ///   LIFT  : `flatten_functype(outer_opts, ty, 'lift')`
    ///           — results-spill = single i32 RETURN (retptr into
    ///           OUTER's memory).
    ///   LOWER : `flatten_functype(guest_opts, ty, 'lower')`
    ///           — results-spill = trailing i32 PARAM (retptr into
    ///           GUEST's memory).
    ///
    /// The adapter's wire is the LOWER shape (that's what the caller
    /// hands over to `synthesize_canon_lower_func`'s consumer). At
    /// call time the trampoline body:
    ///   1. Carves the LOWER's trailing retptr (guest side) off the
    ///      wire when results are spilled.
    ///   2. Passes the scalar / non-memory-mode / non-spilled param
    ///      slots through unchanged to the shim's raw handle. (The
    ///      lift-shape wire for the same subset is byte-identical to
    ///      the lower-shape wire — memory-mode / spilled-param
    ///      shapes reach across different memories and are refused
    ///      up front; see the coverage table below.)
    ///   3. Invokes the shim's raw handle via `engine.call`. The
    ///      return values are the LIFT-shape flat form: either the
    ///      direct scalar / aggregate flat values (when results
    ///      don't spill on the lift side) or a single i32 retptr
    ///      into OUTER's memory (when they do).
    ///   4. Materialises the CM result:
    ///      - non-spilled: consumes the lift-shape flat return
    ///        directly.
    ///      - spilled: `load_value_at_dyn(engine, outer_opts.memory,
    ///        retptr_outer, outer_opts.string_encoding)` walks the
    ///        canonical-ABI layout in OUTER's memory into a
    ///        [`ComponentValue`].
    ///   5. Stores the CM result on the LOWER side:
    ///      - non-spilled: lowers to the lower-shape flat return.
    ///      - spilled: `store_value_at_dyn(engine, guest_opts.memory,
    ///        retptr_guest, guest_opts.realloc,
    ///        guest_opts.string_encoding)` writes the canonical-ABI
    ///        layout into GUEST's memory at the caller-supplied
    ///        retptr; the flat return is empty.
    ///
    /// # Coverage
    ///
    /// This landing implements the shape space required by the
    /// cognition inflect-adopt fixture's `wasi:cli/environment.get-
    /// environment: func() -> list<tuple<string, string>>` re-export
    /// and its wac-composed neighbours:
    ///
    /// | Params                              | Results                                | Handled? |
    /// | ----------------------------------- | -------------------------------------- | -------- |
    /// | none / scalar-only, not spilled     | memory-mode, results-spilled           | YES (fast path — LIFT wire byte-identical to LOWER wire; retptr bridge on the result side) |
    /// | memory-mode leaves, not spilled     | any (spilled or not)                   | YES (slow path — per-param `lift_flat_component_value_memfull(guest_opts)` + `lower_flat_component_value_memfull(outer_opts)`) |
    /// | any, not spilled                    | scalar / memfree-aggregate not spilled | YES (fast path — pure pass-through; wall-6 check would have already passed for this branch, but the trampoline is a byte-identical identity function) |
    /// | params-spilled                      | any                                    | REFUSED  |
    ///
    /// The refused params-spilled shape needs a per-param walker
    /// driven off a retptr into a tuple in memory (rather than off
    /// the flat wire) — the same primitives, but no live probe
    /// currently presses on it. Refuses cleanly at synth time with
    /// a shape-naming diagnostic rather than materialising an
    /// untested bridge body.
    ///
    /// # Errors
    ///
    /// Returns [`RuntimeError::Unsupported`] naming the specific
    /// shape that isn't covered so the caller can layer the wall-6
    /// diagnostic on top with actionable telemetry.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(crate) fn synthesize_lift_to_lower_adapter(
        &mut self,
        component: &Arc<Component>,
        // The CM func type declared by the interface — the "true"
        // shape both LIFT and LOWER flatten from. Read to snapshot
        // per-param `ValType`s that drive the memfull lift/lower
        // walker in the memory-mode-params path (each param's
        // ValType lets `lift_flat_component_value_memfull` /
        // `lower_flat_component_value_memfull` walk the canonical
        // aggregate tree the same way `resolve_interface_func_slot`
        // + `component_func_ty_to_core` did at synth time).
        func_ty: &wasmcm_ir::FuncType,
        // Interface-local type overrides (from
        // [`resolve_interface_func_slot`]) so `ValType::Ref(TypeIdx)`
        // payloads resolve against the interface body's own type
        // space rather than the enclosing component's.
        local_types: &[Option<TypeDef>],
        // Wall 12: per-local-slot outer [`TypeIdx`] preimage (from
        // [`resolve_interface_func_slot`]). Threaded into the
        // trampoline's [`marshal::ResourceCtx::local_to_outer_res`]
        // so `own` / `borrow` arms of the walker resolve
        // interface-local resource Refs to the outer's
        // `type_idx_to_id` mapping — in particular the abstract
        // `type (sub resource)` local slots (which land at `None`)
        // whose concrete outer counterpart lives at an
        // `Alias::InstanceExport { sort: Type, instance: <iface>, name }`
        // slot in the enclosing component's `types_by_idx`.
        local_to_outer_res: &[Option<TypeIdx>],
        // Guest-side canon opts (the current canon-lower's own
        // `(memory M) (realloc R) string-encoding=E`). Used to WRITE
        // the marshalled result into guest memory at the caller-
        // supplied retptr (and, in a future extension, to READ
        // memory-mode params off the guest side).
        guest_opts: HostCallbackMemory,
        // The shim's raw handle. Its core signature is the LIFT
        // flat form (per the wall-6 check that landed us here);
        // invoked via `engine.call` from inside the trampoline body.
        shim_handle: FuncHandle,
        // The LOWER shape we've already computed for the wall-6
        // check — reused so the trampoline's wire signature comes
        // straight off it (with `param_shapes` / `result_shape` /
        // spill flags telling the body how to carve args + emit
        // results).
        expected_sig: &LowerCoreSignature,
        // Outer canon-lift opts, threaded through the shim's
        // [`ImportedFuncBinding.local`] (see the Wall 11 landing).
        // Required whenever the adapter needs to touch OUTER memory
        // — either the LIFT-side results-spill retptr (READ from
        // OUTER memory at the shim's returned pointer) or the
        // memory-mode-params path (WRITE into OUTER memory via
        // realloc to place the marshalled arg where the shim's raw
        // handle expects it). `None` means the outer's fixture
        // didn't materialise resolvable canon opts (M4 Wall-5
        // shape) — in every case where the adapter is actually
        // needed (spilled result OR memory-mode params), this
        // refuses cleanly at synth time.
        outer_opts: Option<ResolvedCanonOpts>,
        resources: &InstanceResources,
    ) -> Result<FuncHandle, RuntimeError> {
        // Coverage check: bail out early on shapes the walker
        // doesn't yet materialise. Each refusal names the specific
        // shape so the wall-6 layered diagnostic passes actionable
        // telemetry through.
        if expected_sig.params_spilled {
            return Err(RuntimeError::Unsupported(
                "params flat sequence exceeds MAX_FLAT_PARAMS — the LOWER-side \
                 retptr points into GUEST memory but the LIFT-side retptr the \
                 shim's raw handle expects points into OUTER memory; \
                 marshalling the params-tuple across the two memories needs a \
                 full load-then-store walker driven off the CM types — same \
                 primitives as the results path this walker implements, but \
                 not yet wired (no live probe currently presses on the \
                 spilled-params shape at a wac-composed shim boundary)"
                    .into(),
            ));
        }
        // Whether any memory-mode leaf shows up in the params. The
        // memfull lift/lower walker handles scalar params too (falls
        // through to `flat_lift` / `scalar_lower`); this flag drives
        // the extra OUTER-side realloc requirement + selects the fast-
        // path pass-through when it's false (byte-identical LIFT and
        // LOWER flat wire, no per-param marshalling needed).
        let any_memmode_param = expected_sig
            .param_shapes
            .iter()
            .any(|s| matches!(s, ValShape::MemoryMode { .. }));
        // OUTER opts are required whenever we need to touch OUTER
        // memory — the LIFT results-spill path (read from OUTER memory
        // at the shim's returned retptr) OR the memory-mode-params
        // path (write into OUTER memory via `realloc` to place each
        // memory-mode arg where the shim's raw handle expects it).
        let need_outer_read = expected_sig.results_spilled;
        let need_outer_write = any_memmode_param;
        let outer_ctx: Option<OuterCtx> = if need_outer_read || need_outer_write {
            let Some(outer_opts) = outer_opts else {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "the LIFT side requires OUTER memory (results_spilled={rs}, \
                     any_memmode_param={mp}), but the shim's \
                     `ImportedFuncBinding.local` did not carry resolvable \
                     canon opts (M4 Wall-5 shape / concurrent Wall 11 \
                     opts-threading didn't populate the arm) — the adapter \
                     needs OUTER's memory + string-encoding (+ realloc when \
                     memory-mode params are present) to marshal across. \
                     \
                     NOTE (2026-09-06): a naive fallback to `guest_opts.memory` \
                     was tried in a 4-core-module wac-composed bundle and \
                     tripped a runtime `out-of-range discriminant` trap at \
                     the retptr — different core modules in a composition \
                     have different memories, so the shim's outer memory is \
                     NOT guest_opts.memory in general. The genuine fix is to \
                     have wac-graph / wit-component propagate the composed \
                     shim's own canon opts through to `bind_export.rs`'s \
                     `LocalBinding` so this arm gets `Some(opts)`.",
                    rs = need_outer_read,
                    mp = need_outer_write,
                )));
            };
            let Some(mem) = outer_opts.memory else {
                return Err(RuntimeError::Unsupported(
                    "OUTER canon-lift opts declare no `(memory M)` opt but the \
                     adapter needs to touch OUTER memory (result retptr and/or \
                     memory-mode params) — cannot marshal the canonical-ABI \
                     layout without a memory handle"
                        .into(),
                ));
            };
            let realloc_for_params = if need_outer_write {
                let Some(r) = outer_opts.realloc else {
                    return Err(RuntimeError::Unsupported(
                        "OUTER canon-lift opts declare no `(realloc R)` opt but \
                         the adapter needs to allocate space in OUTER memory \
                         for memory-mode params (each string / list needs a \
                         realloc-provided base pointer) — refusing cleanly \
                         until wit-bindgen or the shim's outer supplies the \
                         realloc opt (typically the outer's core module \
                         exports `cabi_realloc` for interfaces with \
                         memory-mode params, so a missing opt indicates a \
                         bind-time gap rather than a real shape restriction)"
                            .into(),
                    ));
                };
                r
            } else {
                // Zero handle sentinel — never dereferenced when
                // `need_outer_write` is false. Matches the M7 wall #5
                // memory-only sentinel pattern used elsewhere in the
                // crate.
                wasmcm_host_api::FuncHandle::new(0, 0)
            };
            Some(OuterCtx {
                memory: mem,
                realloc: realloc_for_params,
                string_encoding: outer_opts.string_encoding,
                has_realloc: need_outer_write,
            })
        } else {
            None
        };
        // Snapshot everything the trampoline needs at 'static
        // lifetime. The wire signature is the pre-computed LOWER
        // shape (`expected_sig.core_ty`) — the adapter's core func
        // is what the consumer's canon-lower will bind to via
        // `ExternBinding::CoreFunc`.
        let core_ty = expected_sig.core_ty.clone();
        let param_shapes = expected_sig.param_shapes.clone();
        let result_shape = expected_sig.result_shape.clone();
        let params_spilled = expected_sig.params_spilled;
        let results_spilled = expected_sig.results_spilled;
        // Precompute per-param flat-slot counts so the trampoline
        // body can carve wire args without re-walking the shape list.
        let param_flat_lens: Vec<usize> = param_shapes
            .iter()
            .map(|s| match s {
                ValShape::Scalar(_) => 1,
                ValShape::Aggregate { flat, .. } | ValShape::MemoryMode { flat, .. } => {
                    flat.len()
                }
            })
            .collect();
        let sum_param_flat: usize = param_flat_lens.iter().sum();
        let expected_arg_count: usize = sum_param_flat + usize::from(results_spilled);
        let result_flat_len: usize = if results_spilled {
            0
        } else {
            match &result_shape {
                None => 0,
                Some(ValShape::Scalar(_)) => 1,
                Some(ValShape::Aggregate { flat, .. })
                | Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
            }
        };
        // Determine the LIFT-shape wire the shim's raw handle
        // expects. LIFT returns either the flat sequence directly
        // (non-spilled) or a single i32 retptr (spilled). Params on
        // the LIFT side are the same flat sequence as LOWER (both
        // sides flatten from the same CM type); the per-slot INTERP-
        // ETATION differs only for memory-mode leaves (LIFT expects
        // `(ptr, len)` into OUTER memory; LOWER hands over `(ptr,
        // len)` into GUEST memory) — the memory-mode-params path
        // below marshals across those interpretations.
        let shim_expects_retptr_return = results_spilled;
        // Zip param_shapes with their `ValType`s so the memfull
        // walker can drive both directions off the CM type. The
        // outer's canon-lift declared the func with these ValTypes
        // — we snapshot them once at synth time; the trampoline body
        // reaches for them by index.
        let param_vts: Vec<ValType> =
            func_ty.params.iter().map(|(_, vt)| vt.clone()).collect();
        // §16.9.3 (M16 wasi:nn wac-plug crossing fix, output-return
        // direction — scalar-borrow FAST-path translation): for each
        // param whose ValType resolves to `DefValType::Borrow(T)`,
        // record the arg-slot offset. The FAST scalar-only path
        // below passes each param's flat slots through byte-
        // identically to the shim's raw core func, which is the
        // wit-bindgen 0.44+ LIFT-shape signature. For a
        // `borrow<T>` param the shim's `TBorrow::lift(arg0 as usize)`
        // dereferences the wire DIRECTLY as `*mut _TensorRep<T>`;
        // the caller (importer) emitted a HANDLE, so we translate
        // it here to REP via the shared registry lookup before
        // handing off. Without this translation the shim reads a
        // default-initialised struct at a low wasm-memory address
        // (65537 for `<slot=1, gen=1>`).
        //
        // `own<T>` params are NOT recorded here — the M16.9.1
        // handle-on-wire dialect keeps `T::from_handle(HANDLE)` on
        // the receiving guest working, so the pass-through wire is
        // correct for OWN.
        let param_borrow_arg_slots: Vec<usize> = {
            let mut slots: Vec<usize> = Vec::new();
            let mut off = 0usize;
            let local_types_opt: Option<&[Option<TypeDef>]> = if local_types.is_empty() {
                None
            } else {
                Some(local_types)
            };
            for (idx, vt) in param_vts.iter().enumerate() {
                let flat_len = match &param_shapes.get(idx) {
                    Some(ValShape::Scalar(_)) => 1,
                    Some(ValShape::Aggregate { flat, .. })
                    | Some(ValShape::MemoryMode { flat, .. }) => flat.len(),
                    None => 0,
                };
                if flat_len == 1 {
                    if let ValType::Ref(ref_ty) = vt {
                        // Two-tier resolver so interface-local
                        // type-space refs (the wac-plug shape) chase
                        // through the `local_types` override before
                        // falling back to the outer component's
                        // types_by_idx / alias chains.
                        if let Ok(td) = marshal::resolve_local_or_outer_public(
                            component,
                            local_types_opt,
                            *ref_ty,
                        ) {
                            if let TypeDef::Defined(def) = td.as_ref() {
                                if matches!(def, DefValType::Borrow(_)) {
                                    slots.push(off);
                                }
                            }
                        }
                    }
                }
                off += flat_len;
            }
            slots
        };
        let param_borrow_arg_slots_captured = param_borrow_arg_slots;
        // Capture everything the trampoline needs at call time.
        let resources_captured = resources.clone();
        let component_captured: Arc<Component> = Arc::clone(component);
        let param_shapes_captured = param_shapes;
        let result_shape_captured = result_shape;
        let param_flat_lens_captured = param_flat_lens;
        let param_vts_captured = param_vts;
        let local_types_captured: Vec<Option<TypeDef>> = local_types.to_vec();
        let local_to_outer_res_captured: Vec<Option<TypeIdx>> = local_to_outer_res.to_vec();
        let guest_mem_captured = guest_opts;
        let outer_ctx_captured = outer_ctx;
        let shim_handle_captured = shim_handle;
        // Result type ValType (for the `store_value_at_dyn` /
        // `load_value_at_dyn` walk) — needed only when spilled.
        let result_vt_captured: Option<ValType> = match &result_shape_captured {
            Some(ValShape::Aggregate { vt, .. }) | Some(ValShape::MemoryMode { vt, .. }) => {
                Some(vt.clone())
            }
            _ => None,
        };
        let callback: wasmcm_host_api::HostFuncCallbackExt = alloc::sync::Arc::new(
            move |engine_dyn: &dyn wasmcm_host_api::HostEngine,
                  args: &[Value]|
                  -> Result<Vec<Value>, wasmcm_host_api::Error> {
                if args.len() != expected_arg_count {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter: expected \
                         {expected_arg_count} flat args, got {n}",
                        n = args.len(),
                    )));
                }
                let (param_args, result_retptr_guest) = if results_spilled {
                    let last = args.len() - 1;
                    let ptr = match args[last] {
                        Value::I32(p) => {
                            #[allow(clippy::cast_sign_loss)]
                            (p as u32)
                        }
                        other => {
                            return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: result retptr arg \
                                 #{last} must be I32, got {other:?}",
                            )));
                        }
                    };
                    (&args[..last], Some(ptr))
                } else {
                    (args, None)
                };
                let _ = params_spilled;
                let local_ref: Option<&[Option<TypeDef>]> = if local_types_captured.is_empty() {
                    None
                } else {
                    Some(&local_types_captured)
                };
                // Build the LIFT-side flat args. Two paths:
                //   1. FAST: no memory-mode params → LIFT wire is
                //      byte-identical to LOWER wire; pass-through.
                //   2. SLOW: at least one memory-mode param → per-
                //      param `lift_flat_component_value_memfull` from
                //      GUEST memory into a CM value, then
                //      `lower_flat_component_value_memfull` back into
                //      OUTER memory (allocating new space via OUTER's
                //      realloc). Scalars fall through the memfull
                //      walker's scalar/flat_lift arms unchanged, so we
                //      can drive every param through the slow path
                //      once we're already paying for at least one
                //      memory-mode marshal.
                let lift_args: Vec<Value> = if !any_memmode_param {
                    // §16.9.3: scalar-only FAST path — pass-through
                    // is byte-identical except for `borrow<T>` args,
                    // whose wire must be translated from HANDLE
                    // (caller-emitted, wit-bindgen 0.44+ importer
                    // dialect) to REP (shim's `TBorrow::lift(REP)`
                    // dialect). See `param_borrow_arg_slots_captured`.
                    let mut out: Vec<Value> = param_args.to_vec();
                    if !param_borrow_arg_slots_captured.is_empty() {
                        // Wall 27: build the ctx unguarded — the
                        // cross-registry lookup takes the mutex
                        // briefly per translated arg.
                        let l2o_ref: Option<&[Option<TypeIdx>]> =
                            if local_to_outer_res_captured.is_empty() {
                                None
                            } else {
                                Some(&local_to_outer_res_captured)
                            };
                        let resources_ctx = marshal::ResourceCtx {
                            resources: &resources_captured,
                            local_to_outer_res: l2o_ref,
                        };
                        for &slot in &param_borrow_arg_slots_captured {
                            if let Some(Value::I32(raw)) = out.get(slot).copied() {
                                #[allow(clippy::cast_sign_loss)]
                                let handle = wasmcm_canonical::ResourceHandle::new(raw as u32);
                                if let Some(rep) = resources_ctx
                                    .rep_of_handle_across_registry_pub(handle)
                                {
                                    #[allow(
                                        clippy::cast_possible_truncation,
                                        clippy::cast_possible_wrap
                                    )]
                                    let rep_i32 = rep as u32 as i32;
                                    out[slot] = Value::I32(rep_i32);
                                }
                                // On miss the wire round-trips as
                                // HANDLE — the receiver's raw core
                                // func will trap with a distinctive
                                // resource-slot diagnostic, which is
                                // strictly better than the pre-fix
                                // silent default-struct read.
                            }
                        }
                    }
                    out
                } else {
                    let outer_ctx = outer_ctx_captured.ok_or_else(|| {
                        wasmcm_host_api::Error::Invalid(
                            "wasmcm lift-to-lower adapter: any_memmode_param=true \
                             but OUTER context was not captured — internal \
                             invariant violation (synth-time should have refused)"
                                .into(),
                        )
                    })?;
                    // Wall 27: build the ctx unguarded — leaf ops
                    // lock briefly via `with_registry`.
                    let l2o_ref: Option<&[Option<TypeIdx>]> =
                        if local_to_outer_res_captured.is_empty() {
                            None
                        } else {
                            Some(&local_to_outer_res_captured)
                        };
                    let mut resources_ctx = marshal::ResourceCtx {
                        resources: &resources_captured,
                        local_to_outer_res: l2o_ref,
                    };
                    let mut cm_params: Vec<ComponentValue> =
                        Vec::with_capacity(param_shapes_captured.len());
                    let mut off = 0usize;
                    for (idx, (shape, slot_count)) in param_shapes_captured
                        .iter()
                        .zip(param_flat_lens_captured.iter())
                        .enumerate()
                    {
                        let slice = &param_args[off..off + *slot_count];
                        let core_vals = marshal::from_host_values(slice).map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: from_host_values \
                                 for param#{idx} ({shape:?}): {e}"
                            ))
                        })?;
                        let vt = &param_vts_captured[idx];
                        let mut cursor = 0usize;
                        let cv = marshal::lift_flat_component_value_memfull(
                            engine_dyn,
                            guest_mem_captured.memory,
                            guest_mem_captured.string_encoding,
                            &component_captured,
                            local_ref,
                            vt,
                            &core_vals,
                            &mut cursor,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: lift param#{idx} \
                                 ({shape:?}) from GUEST memory: {e}"
                            ))
                        })?;
                        cm_params.push(cv);
                        off += *slot_count;
                    }
                    // Lower each CM param into OUTER memory, producing
                    // the LIFT-shape flat wire.
                    let mut out: Vec<CoreValue> = Vec::with_capacity(sum_param_flat);
                    for (idx, cv) in cm_params.iter().enumerate() {
                        let vt = &param_vts_captured[idx];
                        let mut slot = marshal::lower_flat_component_value_memfull(
                            engine_dyn,
                            outer_ctx.memory,
                            outer_ctx.realloc,
                            outer_ctx.string_encoding,
                            &component_captured,
                            local_ref,
                            vt,
                            cv,
                            &mut resources_ctx,
                        )
                        .map_err(|e| {
                            wasmcm_host_api::Error::Invalid(alloc::format!(
                                "wasmcm lift-to-lower adapter: lower param#{idx} \
                                 into OUTER memory: {e}"
                            ))
                        })?;
                        out.append(&mut slot);
                    }
                    marshal::to_host_values(out)
                };
                let lift_out = engine_dyn.call(shim_handle_captured, &lift_args).map_err(
                    |e| {
                        wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm lift-to-lower adapter: shim's raw handle \
                             (`engine.call`) trapped: {e:?}"
                        ))
                    },
                )?;
                // Non-spilled result path: pass the LIFT flat return
                // through as the LOWER flat return unchanged. The
                // outer wall-6 check already agreed on the byte-
                // identical shape for this branch — the trampoline is
                // an identity function for scalar / memfree-aggregate
                // returns.
                if !shim_expects_retptr_return {
                    if lift_out.len() != result_flat_len {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm lift-to-lower adapter (non-spilled): shim \
                             returned {n} flat values, LOWER wire declares \
                             {result_flat_len}",
                            n = lift_out.len(),
                        )));
                    }
                    return Ok(lift_out);
                }
                // Spilled result path: shim returned `[i32]`
                // (retptr_outer into OUTER memory). Read the CM value
                // from OUTER memory, then store it into GUEST memory
                // at the caller-supplied retptr_guest.
                if lift_out.len() != 1 {
                    return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter (results-spill): shim's \
                         raw handle returned {n} values, expected 1 (retptr)",
                        n = lift_out.len(),
                    )));
                }
                let retptr_outer = match lift_out[0] {
                    Value::I32(p) => {
                        #[allow(clippy::cast_sign_loss)]
                        (p as u32)
                    }
                    other => {
                        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
                            "wasmcm lift-to-lower adapter (results-spill): shim \
                             returned a non-I32 retptr: {other:?}",
                        )));
                    }
                };
                let retptr_guest = result_retptr_guest.ok_or_else(|| {
                    wasmcm_host_api::Error::Invalid(
                        "wasmcm lift-to-lower adapter: results_spilled=true \
                         but no LOWER-side retptr was carved off the wire — \
                         internal invariant violation"
                            .into(),
                    )
                })?;
                let outer_ctx = outer_ctx_captured.ok_or_else(|| {
                    wasmcm_host_api::Error::Invalid(
                        "wasmcm lift-to-lower adapter: results_spilled=true \
                         but OUTER context was not captured — internal \
                         invariant violation (synth-time should have refused)"
                            .into(),
                    )
                })?;
                let result_vt = result_vt_captured.clone().ok_or_else(|| {
                    wasmcm_host_api::Error::Invalid(
                        "wasmcm lift-to-lower adapter: results_spilled=true \
                         but result_shape did not carry a ValType — \
                         internal invariant violation"
                            .into(),
                    )
                })?;
                // Wall 27: build the ctx unguarded — leaf ops lock
                // briefly via `with_registry`.
                let l2o_ref: Option<&[Option<TypeIdx>]> =
                    if local_to_outer_res_captured.is_empty() {
                        None
                    } else {
                        Some(&local_to_outer_res_captured)
                    };
                let mut resources_ctx = marshal::ResourceCtx {
                    resources: &resources_captured,
                    local_to_outer_res: l2o_ref,
                };
                let lifted = marshal::load_value_at_dyn(
                    engine_dyn,
                    &component_captured,
                    local_ref,
                    &result_vt,
                    outer_ctx.memory,
                    retptr_outer,
                    outer_ctx.string_encoding,
                    &mut resources_ctx,
                )
                .map_err(|e| {
                    wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter: load_value_at_dyn from \
                         OUTER memory at retptr_outer={retptr_outer:#x}: {e}"
                    ))
                })?;
                marshal::store_value_at_dyn(
                    engine_dyn,
                    &component_captured,
                    local_ref,
                    &result_vt,
                    &lifted,
                    guest_mem_captured.memory,
                    retptr_guest,
                    guest_mem_captured.realloc,
                    guest_mem_captured.string_encoding,
                    &mut resources_ctx,
                )
                .map_err(|e| {
                    wasmcm_host_api::Error::Invalid(alloc::format!(
                        "wasmcm lift-to-lower adapter: store_value_at_dyn into \
                         GUEST memory at retptr_guest={retptr_guest:#x}: {e}"
                    ))
                })?;
                Ok(Vec::new())
            },
        );
        // Wall-27b: the lift-to-lower adapter's body invokes
        // `engine.call(local_ref, args)` to run the OUTER lift ref
        // (which can suspend when the outer host-call is Suspending-
        // flagged, e.g. wac-composed wasi:random going through a
        // polyfill component). Route via the SUSPENDING ext variant.
        let handle = self
            .engine
            .create_host_func_ext_suspending(core_ty, callback)
            .map_err(RuntimeError::Engine)?;
        Ok(handle)
    }
}
