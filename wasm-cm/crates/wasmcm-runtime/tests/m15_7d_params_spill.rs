//! M15.7d — canon-lower `memfull` trampoline: `params_spilled`
//! landing.
//!
//! Canonical-ABI §Flattening: when the concatenation of a function's
//! per-param flat-type sequences exceeds `MAX_FLAT_PARAMS = 16`, the
//! wire signature collapses the whole param list into a single `i32`
//! address pointing at a heterogeneous tuple laid out in guest
//! memory. The memfull trampoline body must load each CM-level param
//! off that spill tuple at its canonical byte offset before firing
//! the [`HostCallbackDispatch`].
//!
//! Prior to M15.7d the memfull trampoline refused this shape at
//! synthesis time (mirror of the M7 wall #1 results-spill landing
//! which shipped first). This file covers the params-spill entry.
//!
//! The blocker surfaced against cognition's
//! `browser:webgpu/gpu@0.8.0` — the
//! `[method]adapter.request-device(self, desc: device-descriptor)`
//! signature classifies to 17 flats (borrow<adapter> + list<string>
//! + option<limits{11×u32 + 2×u64}>) → spills. The test below uses
//! a leaner shape (17 scalar params) that trips the same spill path.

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
    CoreInstance, ExternAttribute, ExternName, ExternType, FuncIdx, FuncType, Import,
    InstanceTypeBody, InstanceTypeDecl, PrimValType, SortIdx, SortTag, StringId, TypeDef, TypeIdx,
    ValType,
};
use wasmcm_runtime::{
    HostCallbackDispatch, HostCallbackMemory, HostProviderId, ImportedInstance, Runtime,
};

// -----------------------------------------------------------------------------
// Scratch memory + bump-allocator helper (mirror of the one in
// `holdout3_memory_mode.rs`). Duplicated here so this test file is
// self-contained.
// -----------------------------------------------------------------------------

fn scratch_memory_and_realloc(
    rt: &mut Runtime<MockEngine>,
) -> (wasmcm_host_api::MemoryHandle, wasmcm_host_api::FuncHandle) {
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

// -----------------------------------------------------------------------------
// Round-trip #1 — 17× u32 → u32.
//
// Canonical-ABI: 17 flats > MAX_FLAT_PARAMS (16) → params spill. The
// core wire signature becomes `[i32] -> [i32]`. Each param sits at
// offset `4*i` inside the guest-memory spill tuple (u32 has size 4,
// align 4).
// -----------------------------------------------------------------------------

#[test]
fn seventeen_u32_params_spill_and_sum() {
    let (component, provider) = build_seventeen_u32_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    // Dispatch verifies every param made it through in order and
    // returns their sum so the caller can byte-compare.
    let dispatch: HostCallbackDispatch = Arc::new(|_func_idx, args| {
        assert_eq!(args.len(), 17, "params-spill must decode all 17 params");
        let mut sum: u32 = 0;
        for (i, v) in args.iter().enumerate() {
            let x = match v {
                ComponentValue::U32(x) => *x,
                other => panic!("param #{i} must be U32, got {other:?}"),
            };
            assert_eq!(x, (i as u32) + 100, "param #{i} order preserved");
            sum = sum.wrapping_add(x);
        }
        Ok(vec![ComponentValue::U32(sum)])
    });

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider.clone(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch,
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
            "M15.7d: 17-u32 params-spill signature must synthesise + \
             instantiate — this is the exact gate M15.7c hit against \
             `browser:webgpu/gpu.[method]adapter.request-device` (17 flats)",
        );
    let handle = inst
        .inline_core_func_handle_for_probe("sum17-lowered")
        .expect("sum17-lowered must be bound");

    // Populate the params-spill tuple in guest memory. Layout: 17
    // consecutive u32 slots at offsets 0, 4, 8, ..., 64.
    let params_retptr: u32 = 1024;
    let mut expected_sum: u32 = 0;
    for i in 0..17u32 {
        let val = i + 100;
        expected_sum = expected_sum.wrapping_add(val);
        rt.engine_mut()
            .memory_write_u32(memory, u64::from(params_retptr + i * 4), val)
            .expect("write spill-tuple field");
    }

    // Wire: single i32 (the params retptr). Result rides direct-flat
    // (u32 → 1 slot ≤ MAX_FLAT_RESULTS = 1).
    let out = rt
        .engine_mut()
        .call(handle, &[Value::I32(params_retptr as i32)])
        .expect("M15.7d: params-spill trampoline call must succeed");

    assert_eq!(out.len(), 1, "result rides direct-flat (1 slot)");
    match out[0] {
        Value::I32(x) => assert_eq!(x as u32, expected_sum, "result flows through"),
        other => panic!("expected I32 sum, got {other:?}"),
    }
}

// -----------------------------------------------------------------------------
// Round-trip #2 — 17× u32 params → list<u8> result. Params spill
// (17 > MAX_FLAT_PARAMS = 16) AND results spill (list<u8> is
// 2 flats > MAX_FLAT_RESULTS = 1). Wire signature becomes
// `[params_retptr: i32, results_retptr: i32] -> []`. Exercises both
// retptr carve-off arms of the trampoline body simultaneously.
// -----------------------------------------------------------------------------

#[test]
fn seventeen_u32_params_and_list_result_both_spill() {
    let (component, provider) = build_seventeen_u32_to_list_u8_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    // Dispatch produces list<u8> = [param0 as u8, param1 as u8, ...].
    let dispatch: HostCallbackDispatch = Arc::new(|_func_idx, args| {
        assert_eq!(args.len(), 17);
        let mut bytes: Vec<ComponentValue> = Vec::with_capacity(17);
        for (i, v) in args.iter().enumerate() {
            let x = match v {
                ComponentValue::U32(x) => *x,
                other => panic!("param #{i} must be U32, got {other:?}"),
            };
            bytes.push(ComponentValue::U8(x as u8));
        }
        Ok(vec![ComponentValue::List(bytes)])
    });

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider.clone(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch,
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
            "M15.7d: 17-u32-to-list<u8> signature must synthesise + \
             instantiate — exercises both params-spill AND results-spill \
             retptr arms in the same call",
        );
    let handle = inst
        .inline_core_func_handle_for_probe("pack17-lowered")
        .expect("pack17-lowered must be bound");

    // Populate the params-spill tuple: 17 u32 slots at offsets 0..64.
    let params_retptr: u32 = 1024;
    for i in 0..17u32 {
        let val = i + 200;
        rt.engine_mut()
            .memory_write_u32(memory, u64::from(params_retptr + i * 4), val)
            .expect("write spill-tuple field");
    }
    // Reserve an 8-byte 4-aligned slot for the list<u8> result header
    // (ptr + count).
    let results_retptr: u32 = 2048;

    // Wire: [params_retptr, results_retptr] — both spill retptrs.
    let out = rt
        .engine_mut()
        .call(
            handle,
            &[
                Value::I32(params_retptr as i32),
                Value::I32(results_retptr as i32),
            ],
        )
        .expect("M15.7d: both-spill trampoline call must succeed");

    assert!(out.is_empty(), "results-spill: core return list is empty");
    let out_ptr = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(results_retptr))
        .unwrap();
    let out_len = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(results_retptr + 4))
        .unwrap();
    assert_eq!(out_len, 17, "list<u8> length flows through");
    let bytes = rt
        .engine_mut()
        .memory_read(memory, u64::from(out_ptr), u64::from(out_len))
        .expect("read list body");
    let expected: Vec<u8> = (0..17u8).map(|i| i.wrapping_add(200u8)).collect();
    assert_eq!(bytes, expected, "list<u8> body byte-identical");
}

fn build_seventeen_u32_to_list_u8_component() -> (Component, String) {
    use wasmcm_ir::DefValType;
    let mut c = Component::empty(0);
    let param_syms: Vec<StringId> = (0..17)
        .map(|i| c.strings.intern(&format!("a{i}")))
        .collect();
    let pack17_name = c.strings.intern("pack17");
    let lowered_name = c.strings.intern("pack17-lowered");
    let provider = "test:host/pack17".to_string();

    // Type 0 (outer): list<u8>
    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Prim(
            PrimValType::U8,
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1 (outer): func (u32 x 17) -> list<u8>
    let params: Vec<(StringId, ValType)> = param_syms
        .iter()
        .copied()
        .map(|s| (s, ValType::Prim(PrimValType::U32)))
        .collect();
    c.types.push(TypeDef::Func(FuncType {
        params: params.clone().into_boxed_slice(),
        result: Some(ValType::Ref(TypeIdx(0))),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    // Type 2: interface { pack17: (u32 x 17) -> list<u8> }
    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::List(Box::new(
                ValType::Prim(PrimValType::U8),
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: params.into_boxed_slice(),
                result: Some(ValType::Ref(TypeIdx(0))),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: pack17_name,
                ty: ComponentTypeExtern::Func(TypeIdx(1)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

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
        name: pack17_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}

fn build_seventeen_u32_component() -> (Component, String) {
    let mut c = Component::empty(0);

    // Intern one param name per slot ("a0".."a16"), plus func / iface
    // / export names.
    let param_syms: Vec<StringId> = (0..17)
        .map(|i| c.strings.intern(&format!("a{i}")))
        .collect();
    let sum17_name = c.strings.intern("sum17");
    let lowered_name = c.strings.intern("sum17-lowered");
    let provider = "test:host/sum17".to_string();

    // Type 0: func (u32 x 17) -> u32
    let params: Vec<(StringId, ValType)> = param_syms
        .iter()
        .copied()
        .map(|s| (s, ValType::Prim(PrimValType::U32)))
        .collect();
    c.types.push(TypeDef::Func(FuncType {
        params: params.clone().into_boxed_slice(),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: interface { sum17: (u32 x 17) -> u32 }
    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: params.into_boxed_slice(),
                result: Some(ValType::Prim(PrimValType::U32)),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: sum17_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    c.imports.push(Import {
        name: ExternName {
            name: provider.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(1)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

    c.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: sum17_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}
