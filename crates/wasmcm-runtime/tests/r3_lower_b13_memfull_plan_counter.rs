//! R3-Lower B1.3 (ADR-009 Phase 2) — plan-vs-fallback observability
//! for the `memfull` canon-lower trampoline.
//!
//! Companion to `r3_lower_b12_plan_counter.rs`, which pins the same
//! wiring for the `with_local` mint (scalar / memfree-aggregate flat
//! wire). B1.3 extends the plan fast path into the memfull mint —
//! trampolines that route to the retptr protocol because one side of
//! the canonical wire exceeds `MAX_FLAT_PARAMS` / `MAX_FLAT_RESULTS`.
//! `MarshalPlan::try_build` refuses memory-mode leaves (`string` /
//! `list<T>` / `stream` / `future`), so a memfull trampoline whose
//! plan build returned `Some` was necessarily entered on spill grounds
//! alone — every leaf is memfree, but the flat width forced the
//! retptr detour. B1.3 wires per-side plan dispatch inside that
//! trampoline: `lift_params_via_plan` on the params side when the
//! params fit flat, `lower_result_via_plan` on the results side when
//! the result fits flat. Whichever side spilled retains the
//! interpreter path (`load_value_at_dyn` for params-retptr,
//! `store_value_at_dyn` for results-retptr) — the plan helpers speak
//! only the flat wire.
//!
//! The counters this suite reads
//! ([`Runtime::trampoline_plan_used_count`] +
//! [`Runtime::trampoline_plan_fallback_count`]) are SHARED with the
//! with_local mint's B1.2 wiring: a single per-call bump under the
//! rule `used++` iff at least one of the two plan helpers ran for
//! that invocation, `fallback++` otherwise. Together the two counters
//! account for every canon-lower trampoline invocation the runtime
//! services (both mint flavors).
//!
//! # Two shapes pinned
//!
//! 1. `func(x: u32) -> record { a: u32, b: u32 }` — params fit flat
//!    (1 slot); result flattens to 2 i32s > `MAX_FLAT_RESULTS = 1`
//!    → `results_spilled`. Routes to memfull because of the spill.
//!    Plan builds (every leaf is `u32`). At call time the params-
//!    side plan fires (`lift_params_via_plan` drives the single
//!    flat arg), the results-side falls back to `store_value_at_dyn`
//!    (the retptr protocol). `plan_hit_any = true` for the params
//!    hit → the `used` counter bumps.
//!
//! 2. `set_marshal_plan_enabled(false)` on the same shape — plan
//!    build is skipped at mint time; the interpreter fallback carries
//!    the params side too; the fallback counter bumps. Proves the
//!    toggle is honored end-to-end for the memfull mint and gives
//!    bench harnesses an A/B knob analogous to B1.2's.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::{ComponentValue, StringEncoding};
use wasmcm_host_api::engine::HostEngine;
use wasmcm_host_api::value::{FuncType as CoreFuncType, MemoryType, ValType as CoreValType, Value};
use wasmcm_host_api::TrapCode;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentTypeExtern, CoreFuncIdx, CoreInlineExport,
    CoreInstance, DefValType, ExternAttribute, ExternName, ExternType, FuncIdx, FuncType, Import,
    InstanceTypeBody, InstanceTypeDecl, PrimValType, RecordField, SortIdx, SortTag, TypeDef,
    TypeIdx, ValType,
};
use wasmcm_runtime::{
    HostCallbackDispatch, HostCallbackMemory, HostProviderId, ImportedInstance, Runtime,
};

// -----------------------------------------------------------------------------
// Scratch memory + bump allocator (mirror of the one in
// `m15_7d_params_spill.rs` — duplicated for self-containment). The
// memfull trampoline needs a guest memory + realloc handle plumbed
// through the `HostCallback::memory` slot so `store_value_at_dyn` can
// write the record result at the caller-supplied retptr.
// -----------------------------------------------------------------------------

fn scratch_memory_and_realloc(
    rt: &mut Runtime<MockEngine>,
) -> (
    wasmcm_host_api::MemoryHandle,
    wasmcm_host_api::FuncHandle,
) {
    use wasmcm_adapter_mock::ModuleDescriptor;
    let bump: Arc<Mutex<u32>> = Arc::new(Mutex::new(16));
    let bump_cb = Arc::clone(&bump);
    let descriptor = ModuleDescriptor::builder()
        .export_memory(
            "memory",
            MemoryType {
                is64: false,
                shared: false,
                min_pages: 1,
                max_pages: Some(4),
            },
        )
        .export_func(
            "cabi_realloc",
            CoreFuncType {
                params: vec![
                    CoreValType::I32,
                    CoreValType::I32,
                    CoreValType::I32,
                    CoreValType::I32,
                ],
                results: vec![CoreValType::I32],
            },
            move |_ctx, args| {
                let size = match args[3] {
                    Value::I32(v) => v as u32,
                    _ => return Err(TrapCode::Other("realloc: bad size arg".into())),
                };
                let align = match args[2] {
                    Value::I32(v) => v as u32,
                    _ => return Err(TrapCode::Other("realloc: bad align arg".into())),
                };
                let mut b = bump_cb.lock().unwrap();
                let mask = align - 1;
                *b = (*b + mask) & !mask;
                let ptr = *b;
                *b = ptr + size;
                Ok(vec![Value::I32(ptr as i32)])
            },
        )
        .build();
    rt.engine_mut()
        .register_module(b"scratch.wasm".to_vec(), descriptor);
    let module = rt.engine_mut().compile(b"scratch.wasm").unwrap();
    let inst = rt.engine_mut().instantiate(module, &[]).unwrap();
    let mem = rt
        .engine_mut()
        .instance_export_memory(inst, "memory")
        .unwrap()
        .unwrap();
    let realloc = rt
        .engine_mut()
        .instance_export_func(inst, "cabi_realloc")
        .unwrap()
        .unwrap();
    (mem, realloc)
}

/// Build a component whose sole component-level import is a host
/// interface `{ split: func(x: u32) -> record { a: u32, b: u32 } }`.
/// The record result flattens to `[i32, i32]` — 2 flat slots strictly
/// greater than `MAX_FLAT_RESULTS = 1`, so the canonical spill rule
/// carves an `i32` results-retptr onto the params side and drops the
/// results list to empty. Params ride direct-flat (single `u32` → 1
/// slot ≤ `MAX_FLAT_PARAMS = 16`).
///
/// Every leaf is `u32` (memfree scalar), so `MarshalPlan::try_build`
/// returns `Some`. The B1.3 wire fires `lift_params_via_plan` on the
/// non-spilled params side, and `store_value_at_dyn` on the spilled
/// results side. That params-side plan hit bumps `plan_hit_any` to
/// true, so the invocation's counter accounting lands on `used`.
fn build_split_component() -> (Component, String) {
    let mut c = Component::empty(0);
    let name_a = c.strings.intern("a");
    let name_b = c.strings.intern("b");
    let name_x = c.strings.intern("x");

    // Type 0: record { a: u32, b: u32 }
    c.types.push(TypeDef::Defined(DefValType::Record(Box::new([
        RecordField {
            name: name_a,
            ty: ValType::Prim(PrimValType::U32),
        },
        RecordField {
            name: name_b,
            ty: ValType::Prim(PrimValType::U32),
        },
    ]))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: func (u32) -> record{a:u32,b:u32}
    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(name_x, ValType::Prim(PrimValType::U32))]),
        result: Some(ValType::Ref(TypeIdx(0))),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    // Type 2: interface { split: (u32) -> record{a,b} }
    let split_name = c.strings.intern("split");
    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Record(Box::new(
                [
                    RecordField {
                        name: name_a,
                        ty: ValType::Prim(PrimValType::U32),
                    },
                    RecordField {
                        name: name_b,
                        ty: ValType::Prim(PrimValType::U32),
                    },
                ],
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(name_x, ValType::Prim(PrimValType::U32))]),
                result: Some(ValType::Ref(TypeIdx(0))),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: split_name,
                ty: ComponentTypeExtern::Func(TypeIdx(1)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    let provider = "test:host/split".to_string();
    c.imports.push(Import {
        name: ExternName {
            name: provider.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(2)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

    c.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: split_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let lowered_name = c.strings.intern("split-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}

/// Dispatch handler for the split-shape trampoline. Verifies the
/// lifted `x` param and returns a record whose fields split it into
/// `(x, x.wrapping_mul(2))`. Byte-identical whether the params side
/// took the plan fast path or the interpreter fallback — the CM
/// value the dispatch sees is the same.
fn build_split_dispatch() -> HostCallbackDispatch {
    Arc::new(|_func_idx, args| {
        assert_eq!(args.len(), 1, "split takes exactly one arg");
        let x = match &args[0] {
            ComponentValue::U32(x) => *x,
            other => panic!("expected U32 param, got {other:?}"),
        };
        Ok(vec![ComponentValue::Record(vec![
            ("a".to_string(), ComponentValue::U32(x)),
            ("b".to_string(), ComponentValue::U32(x.wrapping_mul(2))),
        ])])
    })
}

/// Plan enabled (default) + R3-covered signature that routes to
/// memfull because the record result spills. Every invocation lifts
/// the single `u32` param through `lift_params_via_plan`, then writes
/// the record result to guest memory via `store_value_at_dyn`. The
/// per-call `plan_hit_any` flag ends true (params-side plan fired),
/// so the shared `used` counter bumps.
#[test]
fn memfull_plan_covered_signature_bumps_used_counter() {
    let (component, provider) = build_split_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);
    assert!(
        rt.marshal_plan_enabled(),
        "plan must be enabled by default"
    );
    assert_eq!(rt.trampoline_plan_used_count(), 0);
    assert_eq!(rt.trampoline_plan_fallback_count(), 0);

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider,
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch: build_split_dispatch(),
            memory: Some(HostCallbackMemory {
                memory,
                realloc,
                string_encoding: StringEncoding::Utf8,
            }),
        },
    );
    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "instantiate must succeed for R3-covered memfull shape \
             (record result spills → memfull; every leaf is u32 → plan Some)",
        );
    let handle = inst
        .inline_core_func_handle_for_probe("split-lowered")
        .expect("split-lowered must be bound on the inline core instance");

    // Wire: [x_arg, results_retptr]. Result is written into guest
    // memory at `results_retptr`; the core return list is empty.
    let results_retptr_a: u32 = 1024;
    let out1 = rt
        .engine_mut()
        .call(handle, &[Value::I32(21), Value::I32(results_retptr_a as i32)])
        .expect("first call succeeds");
    assert!(
        out1.is_empty(),
        "results-spill: core return list must be empty"
    );
    let a1 = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(results_retptr_a))
        .expect("read record.a");
    let b1 = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(results_retptr_a + 4))
        .expect("read record.b");
    assert_eq!(a1, 21, "record.a flows through from the plan lift");
    assert_eq!(b1, 42, "record.b = x * 2");

    // Second call with distinct input — proves the counter bumps
    // per invocation, not per instantiate.
    let results_retptr_b: u32 = 2048;
    let out2 = rt
        .engine_mut()
        .call(handle, &[Value::I32(7), Value::I32(results_retptr_b as i32)])
        .expect("second call succeeds");
    assert!(out2.is_empty(), "results-spill: core return list must be empty");
    let a2 = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(results_retptr_b))
        .expect("read record.a");
    let b2 = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(results_retptr_b + 4))
        .expect("read record.b");
    assert_eq!(a2, 7);
    assert_eq!(b2, 14);

    assert_eq!(
        rt.trampoline_plan_used_count(),
        2,
        "each memfull invocation with params-side plan hit must bump used — \
         see Runtime::mint_host_callback_handle_memfull B1.3 wiring"
    );
    assert_eq!(
        rt.trampoline_plan_fallback_count(),
        0,
        "fallback counter stays zero when the plan build succeeded and the \
         params-side plan helper actually ran"
    );
}

/// `set_marshal_plan_enabled(false)` at mint time forces the closure
/// to capture `None` for the plan, so the params side flows through
/// the per-shape interpreter walker
/// (`lift_flat_component_value_memfree`) instead of
/// `lift_params_via_plan`. Byte-identical result to the fast path (the
/// same dispatch value assertions hold — see out.a / out.b below);
/// only the counter distribution differs. Gives bench harnesses an
/// A/B knob for isolating the R3-Lower memfull contribution from the
/// rest of the retptr-protocol cost.
#[test]
fn memfull_plan_disabled_at_mint_time_bumps_fallback_counter() {
    let (component, provider) = build_split_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    rt.set_marshal_plan_enabled(false);
    assert!(!rt.marshal_plan_enabled());
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider,
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch: build_split_dispatch(),
            memory: Some(HostCallbackMemory {
                memory,
                realloc,
                string_encoding: StringEncoding::Utf8,
            }),
        },
    );
    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect("instantiate must succeed with plan disabled");
    let handle = inst
        .inline_core_func_handle_for_probe("split-lowered")
        .expect("split-lowered must be bound");

    let results_retptr: u32 = 1024;
    let out = rt
        .engine_mut()
        .call(handle, &[Value::I32(9), Value::I32(results_retptr as i32)])
        .expect("call succeeds");
    assert!(out.is_empty(), "results-spill: core return list is empty");
    let a = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(results_retptr))
        .expect("read record.a");
    let b = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(results_retptr + 4))
        .expect("read record.b");
    assert_eq!(a, 9, "fallback path must produce byte-identical record.a");
    assert_eq!(b, 18, "fallback path must produce byte-identical record.b");

    assert_eq!(
        rt.trampoline_plan_used_count(),
        0,
        "used counter stays zero when the plan was disabled at mint time"
    );
    assert_eq!(
        rt.trampoline_plan_fallback_count(),
        1,
        "fallback counter must bump when plan is disabled — both sides of \
         the memfull wire ran through the interpreter walker"
    );
}
