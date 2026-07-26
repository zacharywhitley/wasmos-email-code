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
use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::engine::HostEngine;
use wasmcm_host_api::Value;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentTypeExtern, CoreFuncIdx, CoreInlineExport,
    CoreInstance, DefValType, ExternAttribute, ExternName, ExternType, FuncIdx, FuncType, Import,
    InstanceTypeBody, InstanceTypeDecl, PrimValType, RecordField, SortIdx, SortTag, TypeDef,
    TypeIdx, ValType,
};
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime};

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
// (a joined slot). Pins the lower-side variant path.
// -----------------------------------------------------------------------------

#[test]
fn aggregate_result_return_roundtrips_ok_arm() {
    let (component, provider) = build_result_return_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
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
        memory: None,
        },
    );
    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "holdout-3: canon-lower with u32 -> result<u32, u32> must \
             instantiate cleanly",
        );
    let handle = inst
        .inline_core_func_handle_for_probe("run-lowered")
        .expect("run-lowered must be bound");

    // ok arm — n=10 => Ok(30). Flat form is [i32 discrim=0, i32
    // payload=30].
    let out_ok = rt
        .engine_mut()
        .call(handle, &[Value::I32(10)])
        .expect("call ok arm");
    assert_eq!(out_ok, vec![Value::I32(0), Value::I32(30)]);

    // err arm — n=200 => Err(200). Flat form is [i32 discrim=1, i32
    // payload=200].
    let out_err = rt
        .engine_mut()
        .call(handle, &[Value::I32(200)])
        .expect("call err arm");
    assert_eq!(out_err, vec![Value::I32(1), Value::I32(200)]);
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
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Record(Box::new(
                [
                    RecordField {
                        name: name_count,
                        ty: ValType::Prim(PrimValType::U32),
                    },
                    RecordField {
                        name: name_flag,
                        ty: ValType::Prim(PrimValType::Bool),
                    },
                ],
            ))))),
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
