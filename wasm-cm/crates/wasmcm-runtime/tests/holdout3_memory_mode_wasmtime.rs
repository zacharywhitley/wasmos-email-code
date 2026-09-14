//! Wasmtime-backed variants of the holdout-3 memory-mode round-trips.
//!
//! Mirrors `tests/holdout3_memory_mode.rs` but instantiates the
//! canon-lower trampolines against the [`WasmtimeCoreEngine`] adapter
//! rather than the [`MockEngine`].  The load-bearing acceptance is
//! that the widened
//! [`wasmcm_host_api::engine::HostEngine::create_host_func_ext`] path
//! now dispatches through wasmtime's `Caller`-based trampoline — the
//! same lift/lower helpers that pass on the mock also pass here, with
//! guest memory + `cabi_realloc` supplied by a real bump-allocator
//! wasm module compiled and instantiated inside the same wasmtime
//! store as the synthesized trampoline.
//!
//! The `wasmos:host/http.fetch` synthesis probe rounds this out: it is
//! Holdout 3's original motivating signature (record with strings, list
//! of tuples, list of bytes, `result<record, string>`) and it must
//! synthesise cleanly end-to-end via wasmtime — no
//! `UnsupportedFeature` fallback anywhere in the trampoline pipeline.

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::{ComponentValue, StringEncoding};
use wasmcm_host_api::engine::HostEngine;
use wasmcm_host_api::value::Value;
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
// Bump-allocator scratch module.
//
// A plain WAT module exporting a 1-page memory and a `cabi_realloc`
// that follows the canonical ABI convention (old_ptr, old_size, align,
// size) -> ptr.  Call-order == address-order, no free list.  Compiled
// through `wat::parse_str` so the test is self-documenting.
// -----------------------------------------------------------------------------

const BUMP_ALLOCATOR_WAT: &str = r#"
(module
  (memory (export "memory") 1 4)
  (global $bump (mut i32) (i32.const 16))
  (func (export "cabi_realloc")
        (param $old_ptr i32) (param $old_size i32)
        (param $align i32)   (param $size i32)
        (result i32)
    (local $ptr i32) (local $mask i32)
    (local.set $mask (i32.sub (local.get $align) (i32.const 1)))
    (local.set $ptr
      (i32.and
        (i32.add (global.get $bump) (local.get $mask))
        (i32.xor (local.get $mask) (i32.const -1))))
    (global.set $bump (i32.add (local.get $ptr) (local.get $size)))
    (local.get $ptr)))
"#;

/// Compile + instantiate the bump-allocator module inside `rt`'s
/// wasmtime engine and return its memory + realloc handles.
fn scratch_memory_and_realloc(
    rt: &mut Runtime<WasmtimeCoreEngine>,
) -> (wasmcm_host_api::MemoryHandle, wasmcm_host_api::FuncHandle) {
    let bytes = wat::parse_str(BUMP_ALLOCATOR_WAT).expect("valid bump-allocator WAT");
    let module = rt.engine_mut().compile(&bytes).expect("compile bump");
    let inst = rt
        .engine_mut()
        .instantiate(module, &[])
        .expect("instantiate bump");
    let mem = rt
        .engine_mut()
        .instance_export_memory(inst, "memory")
        .expect("memory export lookup")
        .expect("memory is a memory");
    let realloc = rt
        .engine_mut()
        .instance_export_func(inst, "cabi_realloc")
        .expect("cabi_realloc export lookup")
        .expect("cabi_realloc is a func");
    (mem, realloc)
}

// -----------------------------------------------------------------------------
// Round-trip #1 — `list<u8> -> list<u8>` echo.
// -----------------------------------------------------------------------------

#[test]
fn wasmtime_list_u8_echo_roundtrip() {
    let (component, provider) = build_list_u8_echo_component();
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    // ADR-018 Option B: accept `Bytes` from the marshal fast path and
    // the legacy `List(Vec<U8>)` shape.
    let dispatch: HostCallbackDispatch = Arc::new(|_func_idx, args| {
        assert_eq!(args.len(), 1);
        let echoed = match &args[0] {
            ComponentValue::Bytes(bytes) => ComponentValue::Bytes(bytes.clone()),
            ComponentValue::List(items) => {
                for item in items {
                    assert!(matches!(item, ComponentValue::U8(_)));
                }
                ComponentValue::List(items.clone())
            }
            other => panic!("expected List/Bytes arg, got {other:?}"),
        };
        Ok(vec![echoed])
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
            "wasmtime holdout-3 memory-mode: list<u8> echo trampoline must synthesise + \
             instantiate with the wasmtime-core adapter's create_host_func_ext",
        );
    let handle = inst
        .inline_core_func_handle_for_probe("echo-lowered")
        .expect("echo-lowered must be bound");

    // Seed input into the bump-allocator's memory at ptr=1024, len=5.
    let payload: Vec<u8> = vec![1, 2, 3, 4, 5];
    let ptr: u32 = 1024;
    rt.engine_mut()
        .memory_write(memory, u64::from(ptr), &payload)
        .expect("write payload");

    // Per the canonical-ABI spill rule the `list<u8>` result rides a
    // synthetic retptr appended to the params (M7 wall #1). Reserve
    // an 8-byte 4-aligned area for the list header.
    let retptr: u32 = 1088;
    let out = rt
        .engine_mut()
        .call(
            handle,
            &[
                Value::I32(ptr as i32),
                Value::I32(payload.len() as i32),
                Value::I32(retptr as i32),
            ],
        )
        .expect("list<u8> echo trampoline call must succeed on wasmtime");

    assert!(out.is_empty(), "results-spill: core return must be empty");
    let out_ptr = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(retptr))
        .unwrap();
    let out_len = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(retptr + 4))
        .unwrap();
    assert_eq!(out_len as usize, payload.len());
    let back = rt
        .engine_mut()
        .memory_read(memory, u64::from(out_ptr), u64::from(out_len))
        .expect("read back");
    assert_eq!(back, payload, "list<u8> round-trip must be byte-identical");
}

// -----------------------------------------------------------------------------
// Round-trip #2 — `record { name: string, values: list<u32> } -> string`.
// -----------------------------------------------------------------------------

#[test]
fn wasmtime_record_with_string_and_list_roundtrips() {
    let (component, provider) = build_record_string_list_component();
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    let dispatch: HostCallbackDispatch = Arc::new(|_func_idx, args| {
        assert_eq!(args.len(), 1);
        let ComponentValue::Record(fields) = &args[0] else {
            panic!("expected Record arg, got {:?}", args[0]);
        };
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].0, "name");
        assert_eq!(fields[1].0, "values");
        let name = match &fields[0].1 {
            ComponentValue::Str(s) => s.clone(),
            other => panic!("expected Str name, got {other:?}"),
        };
        let values = match &fields[1].1 {
            ComponentValue::List(xs) => xs
                .iter()
                .map(|v| match v {
                    ComponentValue::U32(x) => *x,
                    other => panic!("expected U32 in list, got {other:?}"),
                })
                .collect::<Vec<_>>(),
            other => panic!("expected List values, got {other:?}"),
        };
        let summary = format!(
            "{}:{}",
            name,
            values
                .iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        Ok(vec![ComponentValue::Str(summary)])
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
            "wasmtime holdout-3 memory-mode: record with string+list<u32> -> string must \
             synthesise cleanly via wasmtime-core create_host_func_ext",
        );
    let handle = inst
        .inline_core_func_handle_for_probe("summarize-lowered")
        .expect("summarize-lowered must be bound");

    let name_bytes = b"widget";
    let name_ptr: u32 = 1024;
    rt.engine_mut()
        .memory_write(memory, u64::from(name_ptr), name_bytes)
        .expect("write name");

    let values: [u32; 3] = [10, 20, 30];
    let list_ptr: u32 = 2048;
    for (i, v) in values.iter().enumerate() {
        rt.engine_mut()
            .memory_write_u32(memory, u64::from(list_ptr + (i as u32) * 4), *v)
            .expect("write list element");
    }

    // `string` result spills per M7 wall #1 — reserve an 8-byte
    // retptr slot for the (ptr, tagged_len) header.
    let retptr: u32 = 4096;
    let args = [
        Value::I32(name_ptr as i32),
        Value::I32(name_bytes.len() as i32),
        Value::I32(list_ptr as i32),
        Value::I32(values.len() as i32),
        Value::I32(retptr as i32),
    ];
    let out = rt
        .engine_mut()
        .call(handle, &args)
        .expect("record roundtrip trampoline call must succeed on wasmtime");

    assert!(out.is_empty(), "results-spill: core return must be empty");
    let out_ptr = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(retptr))
        .unwrap();
    let out_len = rt
        .engine_mut()
        .memory_read_u32(memory, u64::from(retptr + 4))
        .unwrap();
    let bytes = rt
        .engine_mut()
        .memory_read(memory, u64::from(out_ptr), u64::from(out_len))
        .expect("read back summary");
    let s = String::from_utf8(bytes).expect("summary is utf-8");
    assert_eq!(s, "widget:10,20,30");
}

// -----------------------------------------------------------------------------
// Synthesis probe — `wasmos:host/http.fetch` end-to-end via wasmtime.
// -----------------------------------------------------------------------------

#[test]
fn wasmtime_wasmos_host_http_fetch_synthesizes() {
    let (component, provider) = build_wasmos_http_fetch_component();
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    // The dispatch is not reachable — the test only proves synthesis
    // + instantiation succeed against the wasmtime backend.
    let dispatch: HostCallbackDispatch =
        Arc::new(|_, _| Err(wasmcm_runtime::RuntimeError::Unsupported("unused".into())));

    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        provider,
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

    rt.instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "wasmtime holdout-3 memory-mode: wasmos:host/http.fetch signature must \
             synthesise cleanly against the wasmtime-core adapter's \
             create_host_func_ext path (no UnsupportedFeature fallback)",
        );
}

// -----------------------------------------------------------------------------
// Component builders (duplicated from `tests/holdout3_memory_mode.rs`
// — the runtime crate doesn't export test helpers, and pulling in the
// other test file's contents cross-test would tie the two suites
// together in a way that hides regressions).
// -----------------------------------------------------------------------------

fn build_list_u8_echo_component() -> (Component, String) {
    let mut c = Component::empty(0);

    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Prim(
            PrimValType::U8,
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    let arg_name = c.strings.intern("bytes");
    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Ref(TypeIdx(0))),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    let echo_name = c.strings.intern("echo");
    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::List(Box::new(
                ValType::Prim(PrimValType::U8),
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(arg_name, ValType::Ref(TypeIdx(0)))]),
                result: Some(ValType::Ref(TypeIdx(0))),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: echo_name,
                ty: ComponentTypeExtern::Func(TypeIdx(1)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    let provider = "test:host/echo".to_string();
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

fn build_record_string_list_component() -> (Component, String) {
    let mut c = Component::empty(0);
    let name_name = c.strings.intern("name");
    let values_name = c.strings.intern("values");
    let arg_name = c.strings.intern("payload");

    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Prim(
            PrimValType::U32,
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    c.types.push(TypeDef::Defined(DefValType::Record(Box::new([
        RecordField {
            name: name_name,
            ty: ValType::Prim(PrimValType::String),
        },
        RecordField {
            name: values_name,
            ty: ValType::Ref(TypeIdx(0)),
        },
    ]))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Ref(TypeIdx(1)))]),
        result: Some(ValType::Prim(PrimValType::String)),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    let summarize_name = c.strings.intern("summarize");
    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::List(Box::new(
                ValType::Prim(PrimValType::U32),
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Record(Box::new([
                RecordField {
                    name: name_name,
                    ty: ValType::Prim(PrimValType::String),
                },
                RecordField {
                    name: values_name,
                    ty: ValType::Ref(TypeIdx(0)),
                },
            ]))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(arg_name, ValType::Ref(TypeIdx(1)))]),
                result: Some(ValType::Prim(PrimValType::String)),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: summarize_name,
                ty: ComponentTypeExtern::Func(TypeIdx(2)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(3)));

    let provider = "test:host/summarizer".to_string();
    c.imports.push(Import {
        name: ExternName {
            name: provider.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(3)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

    c.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: summarize_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let lowered_name = c.strings.intern("summarize-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}

fn build_wasmos_http_fetch_component() -> (Component, String) {
    let mut c = Component::empty(0);
    let n_method = c.strings.intern("method");
    let n_url = c.strings.intern("url");
    let n_headers = c.strings.intern("headers");
    let n_body = c.strings.intern("body");
    let n_timeout = c.strings.intern("timeout-ns");
    let n_status = c.strings.intern("status");
    let n_arg = c.strings.intern("req");

    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Prim(
            PrimValType::U8,
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    c.types.push(TypeDef::Defined(DefValType::Tuple(Box::new([
        ValType::Prim(PrimValType::String),
        ValType::Ref(TypeIdx(0)),
    ]))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Ref(
            TypeIdx(1),
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    c.types.push(TypeDef::Defined(DefValType::Record(Box::new([
        RecordField {
            name: n_method,
            ty: ValType::Prim(PrimValType::String),
        },
        RecordField {
            name: n_url,
            ty: ValType::Prim(PrimValType::String),
        },
        RecordField {
            name: n_headers,
            ty: ValType::Ref(TypeIdx(2)),
        },
        RecordField {
            name: n_body,
            ty: ValType::Ref(TypeIdx(0)),
        },
        RecordField {
            name: n_timeout,
            ty: ValType::Prim(PrimValType::U64),
        },
    ]))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(3)));

    c.types.push(TypeDef::Defined(DefValType::Record(Box::new([
        RecordField {
            name: n_status,
            ty: ValType::Prim(PrimValType::U16),
        },
        RecordField {
            name: n_headers,
            ty: ValType::Ref(TypeIdx(2)),
        },
        RecordField {
            name: n_body,
            ty: ValType::Ref(TypeIdx(0)),
        },
    ]))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(4)));

    c.types.push(TypeDef::Defined(DefValType::Result {
        ok: Some(Box::new(ValType::Ref(TypeIdx(4)))),
        err: Some(Box::new(ValType::Prim(PrimValType::String))),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(5)));

    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(n_arg, ValType::Ref(TypeIdx(3)))]),
        result: Some(ValType::Ref(TypeIdx(5))),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(6)));

    let fetch_name = c.strings.intern("fetch");
    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::List(Box::new(
                ValType::Prim(PrimValType::U8),
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Tuple(Box::new([
                ValType::Prim(PrimValType::String),
                ValType::Ref(TypeIdx(0)),
            ]))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::List(Box::new(
                ValType::Ref(TypeIdx(1)),
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Record(Box::new([
                RecordField {
                    name: n_method,
                    ty: ValType::Prim(PrimValType::String),
                },
                RecordField {
                    name: n_url,
                    ty: ValType::Prim(PrimValType::String),
                },
                RecordField {
                    name: n_headers,
                    ty: ValType::Ref(TypeIdx(2)),
                },
                RecordField {
                    name: n_body,
                    ty: ValType::Ref(TypeIdx(0)),
                },
                RecordField {
                    name: n_timeout,
                    ty: ValType::Prim(PrimValType::U64),
                },
            ]))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Record(Box::new([
                RecordField {
                    name: n_status,
                    ty: ValType::Prim(PrimValType::U16),
                },
                RecordField {
                    name: n_headers,
                    ty: ValType::Ref(TypeIdx(2)),
                },
                RecordField {
                    name: n_body,
                    ty: ValType::Ref(TypeIdx(0)),
                },
            ]))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Result {
                ok: Some(Box::new(ValType::Ref(TypeIdx(4)))),
                err: Some(Box::new(ValType::Prim(PrimValType::String))),
            }))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(n_arg, ValType::Ref(TypeIdx(3)))]),
                result: Some(ValType::Ref(TypeIdx(5))),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: fetch_name,
                ty: ComponentTypeExtern::Func(TypeIdx(6)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(7)));

    let provider = "wasmos:host/http".to_string();
    c.imports.push(Import {
        name: ExternName {
            name: provider.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(7)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

    c.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: fetch_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let lowered_name = c.strings.intern("fetch-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered_name,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider)
}
