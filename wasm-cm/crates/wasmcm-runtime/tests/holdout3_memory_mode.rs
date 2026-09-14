//! Holdout 3 memory-mode follow-up — round-trip a canon-lower
//! trampoline over `string` / `list<T>` / aggregates containing
//! them.
//!
//! The prior holdout-3 landing widened synthesis to admit memory-
//! free aggregates only (records / tuples / variants / enums /
//! flags / own / borrow over scalar leaves).  Signatures that
//! transitively contained `string` or `list<T>` still refused
//! because the [`wasmcm_host_api::HostFuncCallback`] surface had no
//! engine handle to reach guest memory.  This follow-up widens the
//! trampoline via [`wasmcm_host_api::HostFuncCallbackExt`] — the
//! adapter passes `&dyn HostEngine` into the closure at dispatch
//! time so the callback body can `memory_read` / `memory_write` and
//! drive `cabi_realloc`.
//!
//! The tests below drive the widened path end-to-end using a shim
//! mock module that exports a memory + a bump allocator.  Each
//! trampoline is minted through
//! [`ImportedInstance::HostCallback`]'s new `memory` field which
//! carries the [`HostCallbackMemory`] pointing at those handles.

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
// Shared helpers — build a "scratch" mock module that exports a
// memory + a bump-allocator `realloc` so the tests can pretend to be
// a guest that stashes strings/lists at deterministic offsets.
// -----------------------------------------------------------------------------

/// Instantiate a scratch mock module and return its memory + realloc
/// handles.  The allocator is a plain bump — no free list — so tests
/// stay tiny; call-order == address-order.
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
                    CoreValType::I32, // old_ptr
                    CoreValType::I32, // old_size
                    CoreValType::I32, // align
                    CoreValType::I32, // size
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
                // Align current bump upward.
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
// Round-trip #1 — `list<u8> -> list<u8>` echo.
// -----------------------------------------------------------------------------

#[test]
fn list_u8_echo_roundtrip() {
    let (component, provider) = build_list_u8_echo_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    // Dispatch simply echoes the input list back. ADR-018 Option B:
    // the marshal load-list fast path emits `Bytes(Vec<u8>)` for
    // list<u8>; the legacy `List(Vec<U8>)` shape is still accepted for
    // producers that haven't switched.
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
            "holdout-3 memory-mode: `list<u8> -> list<u8>` must synthesise + \
             instantiate cleanly with HostCallbackMemory supplied",
        );
    let handle = inst
        .inline_core_func_handle_for_probe("echo-lowered")
        .expect("echo-lowered must be bound");

    // Set up input: write `[1, 2, 3, 4, 5]` to memory at ptr=1024, len=5.
    let payload: Vec<u8> = vec![1, 2, 3, 4, 5];
    let ptr: u32 = 1024;
    rt.engine_mut()
        .memory_write(memory, u64::from(ptr), &payload)
        .expect("write payload");

    // Reserve an 8-byte, 4-aligned retptr slot for the list result
    // header (ptr + count). Per the canonical-ABI
    // `flatten_functype(opts, ft, 'lower')` spill rule, the
    // `list<u8>` result (flat len 2 > MAX_FLAT_RESULTS = 1) is
    // reported through this synthetic retptr appended to the params
    // — not on the flat return list (M7 wall #1).
    let retptr: u32 = 1088;
    // Call trampoline with [in_ptr, in_len, retptr].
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
        .expect("holdout-3 memory-mode: list<u8> echo trampoline call must succeed");

    // Results-spill: core return list is empty; read the list header
    // from guest memory at retptr instead.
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
// Round-trip #2 — `record { name: string, values: list<u32> } ->
// string`.  Confirms nested string + list-of-scalar inside a record
// go through cleanly.
// -----------------------------------------------------------------------------

#[test]
fn record_with_string_and_list_roundtrips() {
    let (component, provider) = build_record_string_list_component();
    let engine = MockEngine::new();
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
        // Build a deterministic summary the test can byte-compare.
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
            "holdout-3 memory-mode: record {{ string, list<u32> }} -> string must \
             synthesise cleanly",
        );
    let handle = inst
        .inline_core_func_handle_for_probe("summarize-lowered")
        .expect("summarize-lowered must be bound");

    // Manually set up the input: name = "widget", values = [10, 20, 30].
    // Layout: write string bytes at ptr_str, then value list at ptr_list.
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

    // Flat wire for the record:
    //   name: [i32 ptr, i32 tagged]  (2 slots)
    //   values: [i32 ptr, i32 count] (2 slots)
    // Result is `string` — flat len 2 > MAX_FLAT_RESULTS = 1 → spill
    // rule appends a synthetic i32 retptr; the callee writes the
    // returned string's (ptr, tagged_len) header into guest memory
    // at that address (M7 wall #1).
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
        .expect("holdout-3 memory-mode: record roundtrip trampoline call must succeed");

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
// Synthesis-only probe — the wasmos:host/http.fetch shape.  Confirms
// the load-bearing signature from Holdout 3's original motivating
// case now synthesises cleanly (no execution — just proves the
// trampoline builds).
// -----------------------------------------------------------------------------

#[test]
fn wasmos_host_http_fetch_synthesizes() {
    let (component, provider) = build_wasmos_http_fetch_component();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    // Dispatch is unreachable — the test never invokes the trampoline.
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

    // The test proves the trampoline synthesises without returning
    // the "refused: signature contains string/list" diagnostic that
    // the prior landing surfaced.
    rt.instantiate_with_imports(Arc::new(component), imports)
        .expect(
            "holdout-3 memory-mode: wasmos:host/http.fetch signature must synthesise \
             cleanly now that ext-callback + HostCallbackMemory close the string/list gap",
        );
}

// -----------------------------------------------------------------------------
// Component builders.
// -----------------------------------------------------------------------------

fn build_list_u8_echo_component() -> (Component, String) {
    let mut c = Component::empty(0);

    // Type 0: list<u8>
    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Prim(
            PrimValType::U8,
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: func (list<u8>) -> list<u8>
    let arg_name = c.strings.intern("bytes");
    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Ref(TypeIdx(0)))]),
        result: Some(ValType::Ref(TypeIdx(0))),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    // Type 2: interface { echo: (list<u8>) -> list<u8> }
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

    // Type 0: list<u32>
    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Prim(
            PrimValType::U32,
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: record { name: string, values: list<u32> }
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

    // Type 2: func (record) -> string
    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(arg_name, ValType::Ref(TypeIdx(1)))]),
        result: Some(ValType::Prim(PrimValType::String)),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    // Type 3: interface { summarize: record -> string }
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

/// Build a component whose imported interface has one func with
/// the wasmos:host/http.fetch signature.  Synthesis-only test; the
/// signature is deliberately dense (record with strings, list of
/// tuples, list of bytes, result-with-record-payload) so the
/// trampoline exercises every memory-mode arm.
fn build_wasmos_http_fetch_component() -> (Component, String) {
    let mut c = Component::empty(0);
    let n_method = c.strings.intern("method");
    let n_url = c.strings.intern("url");
    let n_headers = c.strings.intern("headers");
    let n_body = c.strings.intern("body");
    let n_timeout = c.strings.intern("timeout-ns");
    let n_status = c.strings.intern("status");
    let n_arg = c.strings.intern("req");

    // Type 0: list<u8> (body / header-value)
    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Prim(
            PrimValType::U8,
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    // Type 1: tuple<string, list<u8>>
    c.types.push(TypeDef::Defined(DefValType::Tuple(Box::new([
        ValType::Prim(PrimValType::String),
        ValType::Ref(TypeIdx(0)),
    ]))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    // Type 2: list<tuple<string, list<u8>>>
    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Ref(
            TypeIdx(1),
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    // Type 3: request record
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

    // Type 4: response record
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

    // Type 5: result<response, string>
    c.types.push(TypeDef::Defined(DefValType::Result {
        ok: Some(Box::new(ValType::Ref(TypeIdx(4)))),
        err: Some(Box::new(ValType::Prim(PrimValType::String))),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(5)));

    // Type 6: func (request) -> result<response, string>
    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(n_arg, ValType::Ref(TypeIdx(3)))]),
        result: Some(ValType::Ref(TypeIdx(5))),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(6)));

    // Type 7: interface { fetch: request -> result }
    let fetch_name = c.strings.intern("fetch");
    // Rebuild the type space as interface-local decls so
    // resolve_interface_func_slot can walk them.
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
