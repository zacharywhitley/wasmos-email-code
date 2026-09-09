//! Holdout 3 — aggregate signatures on canon-lower trampolines.
//!
//! Prior to this milestone, `synthesize_canon_lower_func` refused any
//! parameter or return whose type was not one of the twelve scalar
//! prims: strings, lists, records / tuples / variants / enums / flags
//! / own / borrow all bailed at synthesis time. That kept the scalar-
//! only fast path pinned by [`m4_carryover_gaps`] alive but forced
//! canon-lower targets like `wasmos:host/http.fetch(request) ->
//! result<response, error>` into the same refusal even though every
//! leaf inside the record was scalar or handle-shaped.
//!
//! This test pins the widened surface: canon-lower targets whose
//! signature is memory-free (every leaf a scalar / own / borrow /
//! enum / flags, and every aggregate transitively made of them) now
//! synthesise a callable [`FuncHandle`]. Calling that handle drives
//! the round-trip:
//!
//! - the guest's flat args are lifted into `ComponentValue`s via
//!   `marshal::lift_flat_component_value_memfree`,
//! - the host dispatcher observes the reified aggregate,
//! - the dispatcher's `ComponentValue` reply is lowered back to the
//!   flat wire via `marshal::lower_flat_component_value_memfree`.
//!
//! Shapes that still require guest memory access
//! (`string` / `list<T>`) remain refused; a separate probe covers
//! the diagnostic wording.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use wasmcm_adapter_mock::{MockEngine, ModuleDescriptor};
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

/// Instantiate a scratch mock module and return its memory + realloc
/// handles. Mirror of the helper in
/// `tests/holdout3_memory_mode.rs`; kept local so the two suites do
/// not couple.
fn scratch_memory_and_realloc(
    rt: &mut Runtime<MockEngine>,
) -> (wasmcm_host_api::MemoryHandle, wasmcm_host_api::FuncHandle) {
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
// Round-trip #1 — record param + scalar return.
//
// Interface: `probe { compute(record { count: u32, flag: bool }) ->
// u64 }`. The record's flat form is `[i32, i32]` (four bytes each,
// no memory pointer), so it stays memory-free.
// -----------------------------------------------------------------------------

#[test]
fn aggregate_record_param_scalar_return_roundtrips() {
    let (component, provider) = build_record_param_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let dispatch: HostCallbackDispatch = Arc::new(|_func_idx, args| {
        // Assert the lifted record shape matches the declared type.
        assert_eq!(args.len(), 1, "compute takes exactly one arg");
        let ComponentValue::Record(fields) = &args[0] else {
            panic!("expected Record arg, got {:?}", args[0]);
        };
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].0, "count");
        assert_eq!(fields[1].0, "flag");
        let count = match fields[0].1 {
            ComponentValue::U32(x) => x,
            ref other => panic!("expected U32 count, got {other:?}"),
        };
        let flag = match fields[1].1 {
            ComponentValue::Bool(b) => b,
            ref other => panic!("expected Bool flag, got {other:?}"),
        };
        let out = if flag {
            u64::from(count).saturating_mul(2)
        } else {
            u64::from(count)
        };
        Ok(vec![ComponentValue::U64(out)])
    });
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider.clone(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch,
            memory: None,
        },
    );

    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "holdout-3: canon-lower with a record{u32,bool} -> u64 signature must \
             instantiate now that scalar_kind_of's aggregate-refusal is lifted",
        );

    // Probe the synthesised trampoline via the mock adapter: the
    // inline-exports arm above exposed the canon-lowered core func
    // under the name "compute-lowered". Retrieve the handle from the
    // runtime instance's diary and invoke it end-to-end.
    let handle = inst
        .inline_core_func_handle_for_probe("compute-lowered")
        .expect("compute-lowered must be bound on the inline core instance");
    // Lower args: count=21 (i32 flat), flag=true (i32 flat).
    let out = rt
        .engine_mut()
        .call(handle, &[Value::I32(21), Value::I32(1)])
        .expect("holdout-3: end-to-end trampoline call must succeed");
    assert_eq!(out, vec![Value::I64(42)]);
}

// -----------------------------------------------------------------------------
// Round-trip #2 — scalar param + result<u32, u32> return.
//
// `result<T, E>` is despecialized into a variant `{ ok(T), err(E) }`,
// whose flat form on this shape is `[i32 discriminant, i32 payload]`
// — 2 slots exceeds `MAX_FLAT_RESULTS = 1`, so per the canonical-ABI
// `flatten_functype(opts, ft, 'lower')` spill rule the results move
// off the flat wire onto a synthetic `i32` retptr appended to
// params.  The trampoline body writes the discriminant + payload
// into guest memory at that address, and the return list is empty.
// Pins the lower-side variant path through the retptr protocol
// (M7 wall #1).
// -----------------------------------------------------------------------------

#[test]
fn aggregate_result_return_roundtrips_ok_arm() {
    let (component, provider) = build_result_return_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);
    let dispatch: HostCallbackDispatch = Arc::new(|_func_idx, args| {
        assert_eq!(args.len(), 1);
        let n = match args[0] {
            ComponentValue::U32(x) => x,
            ref other => panic!("expected U32 arg, got {other:?}"),
        };
        // Return Ok(n * 3) when n < 100, else Err(n).
        if n < 100 {
            Ok(vec![ComponentValue::Result(Ok(Some(Box::new(
                ComponentValue::U32(n.saturating_mul(3)),
            ))))])
        } else {
            Ok(vec![ComponentValue::Result(Err(Some(Box::new(
                ComponentValue::U32(n),
            ))))])
        }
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
            "holdout-3: canon-lower with u32 -> result<u32, u32> must \
             instantiate cleanly with HostCallbackMemory supplied (spec-mode \
             retptr protocol per M7 wall #1)",
        );
    let handle = inst
        .inline_core_func_handle_for_probe("run-lowered")
        .expect("run-lowered must be bound");

    // Layout of result<u32, u32>: 1-byte discriminant + 3 bytes pad +
    // 4-byte payload = 8 bytes total, align 4. Reserve two disjoint
    // retptr slots so the ok- / err-arm calls don't clobber each
    // other.
    let ok_retptr: u32 = 1024;
    let err_retptr: u32 = 1032;

    // ok arm — n=10 => Ok(30). At retptr: discrim byte = 0, payload = 30.
    let out_ok = rt
        .engine_mut()
        .call(handle, &[Value::I32(10), Value::I32(ok_retptr as i32)])
        .expect("call ok arm");
    assert!(
        out_ok.is_empty(),
        "results-spill: core return must be empty"
    );
    let discrim_ok = rt
        .engine_mut()
        .memory_read_u8(memory, u64::from(ok_retptr))
        .unwrap();
    let payload_ok = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(ok_retptr + 4))
        .unwrap();
    assert_eq!(discrim_ok, 0, "ok discriminant");
    assert_eq!(payload_ok, 30, "ok payload");

    // err arm — n=200 => Err(200). At retptr: discrim byte = 1, payload = 200.
    let out_err = rt
        .engine_mut()
        .call(handle, &[Value::I32(200), Value::I32(err_retptr as i32)])
        .expect("call err arm");
    assert!(
        out_err.is_empty(),
        "results-spill: core return must be empty"
    );
    let discrim_err = rt
        .engine_mut()
        .memory_read_u8(memory, u64::from(err_retptr))
        .unwrap();
    let payload_err = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(err_retptr + 4))
        .unwrap();
    assert_eq!(discrim_err, 1, "err discriminant");
    assert_eq!(payload_err, 200, "err payload");
}

// -----------------------------------------------------------------------------
// Refusal probe — `string` still lands at synthesis time with the
// widened diagnostic pointing at the memory-mode follow-up.
// -----------------------------------------------------------------------------

#[test]
fn string_param_still_refused_with_memory_mode_diagnostic() {
    let (component, provider) = build_string_param_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let dispatch: HostCallbackDispatch =
        Arc::new(|_func_idx, _args| Ok(vec![ComponentValue::U64(0)]));
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider.clone(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 1,
            dispatch,
            memory: None,
        },
    );
    let err = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect_err(
            "holdout-3 memory-mode follow-up: `string` param still refuses at \
             synthesis time until engine access is threaded into the trampoline",
        );
    let msg = err.to_string();
    assert!(
        msg.contains("string") || msg.contains("String") || msg.contains("memory-mode"),
        "diagnostic should name string / memory-mode; got: {msg}"
    );
}

// -----------------------------------------------------------------------------
// Component builders.
// -----------------------------------------------------------------------------

fn build_record_param_component() -> (Component, String) {
    let mut c = Component::empty(0);
    let name_count = c.strings.intern("count");
    let name_flag = c.strings.intern("flag");

    // Type 0: record { count: u32, flag: bool }
    let record_ty = TypeDef::Defined(DefValType::Record(Box::new([
        RecordField {
            name: name_count,
            ty: ValType::Prim(PrimValType::U32),
        },
        RecordField {
            name: name_flag,
            ty: ValType::Prim(PrimValType::Bool),
        },
    ])));
    c.types.push(record_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: func (record) -> u64
    let arg_name = c.strings.intern("payload");
    let func_ty = TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Prim(PrimValType::U64)),
        is_async: false,
    });
    c.types.push(func_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    // Type 2: interface { compute: (record) -> u64 }
    let compute_name = c.strings.intern("compute");
    let iface_ty = TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Record(Box::new([
                RecordField {
                    name: name_count,
                    ty: ValType::Prim(PrimValType::U32),
                },
                RecordField {
                    name: name_flag,
                    ty: ValType::Prim(PrimValType::Bool),
                },
            ]))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(arg_name, ValType::Ref(TypeIdx(0)))]),
                result: Some(ValType::Prim(PrimValType::U64)),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: compute_name,
                ty: ComponentTypeExtern::Func(TypeIdx(1)),
            },
        ]),
    });
    c.types.push(iface_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    let provider = "test:host/probe".to_string();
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
        name: compute_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let lowered_name = c.strings.intern("compute-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}

fn build_result_return_component() -> (Component, String) {
    let mut c = Component::empty(0);

    // Type 0: func (u32) -> result<u32, u32>
    let arg_name = c.strings.intern("n");
    let func_ty = TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Prim(PrimValType::U32))]),
        result: Some(ValType::Ref(TypeIdx(1))),
        is_async: false,
    });
    c.types.push(func_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: result<u32, u32>
    let result_ty = TypeDef::Defined(DefValType::Result {
        ok: Some(Box::new(ValType::Prim(PrimValType::U32))),
        err: Some(Box::new(ValType::Prim(PrimValType::U32))),
    });
    c.types.push(result_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    // Type 2: interface { run: (u32) -> result<u32, u32> }
    let run_name = c.strings.intern("run");
    let iface_ty = TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Result {
                ok: Some(Box::new(ValType::Prim(PrimValType::U32))),
                err: Some(Box::new(ValType::Prim(PrimValType::U32))),
            }))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(arg_name, ValType::Prim(PrimValType::U32))]),
                result: Some(ValType::Ref(TypeIdx(0))),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: run_name,
                ty: ComponentTypeExtern::Func(TypeIdx(1)),
            },
        ]),
    });
    c.types.push(iface_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    let provider = "test:host/runner".to_string();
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
        name: run_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let lowered_name = c.strings.intern("run-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}

fn build_string_param_component() -> (Component, String) {
    let mut c = Component::empty(0);

    // Type 0: func (string) -> u64
    let arg_name = c.strings.intern("s");
    let func_ty = TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Prim(PrimValType::String))]),
        result: Some(ValType::Prim(PrimValType::U64)),
        is_async: false,
    });
    c.types.push(func_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: interface { echo: (string) -> u64 }
    let echo_name = c.strings.intern("echo");
    let iface_ty = TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(arg_name, ValType::Prim(PrimValType::String))]),
                result: Some(ValType::Prim(PrimValType::U64)),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: echo_name,
                ty: ComponentTypeExtern::Func(TypeIdx(0)),
            },
        ]),
    });
    c.types.push(iface_ty);
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    let provider = "test:host/stringy".to_string();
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
        name: echo_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let lowered_name = c.strings.intern("echo-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}
