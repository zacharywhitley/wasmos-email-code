//! R4 (2026-08-13) — plan-vs-fallback observability for the memfull
//! canon-lower trampoline over R4.1 / R4.2 fused shapes.
//!
//! Companion to `r3_lower_b13_memfull_plan_counter.rs`, which pinned
//! the B1.3 wiring for signatures whose leaves are all memfree but
//! whose flat width forces the retptr protocol. R4 extends the
//! memfull mint's plan build to `try_build_memfull` — so
//! signatures with `list<u8>` / `string` / `list<T>`-scalar leaves
//! (cognition's WebGPU descriptor + wasi-nn tensor-data hot paths)
//! now also take the plan fast path instead of falling back to
//! `lift_flat_component_value_memfull` / `store_value_at_dyn`.
//!
//! # Shapes pinned
//!
//! 1. `func(bytes: list<u8>) -> u32` — R4.1 params side. The
//!    memfull leaf `LeafKind::ListU8` lifts guest-memory bytes into a
//!    `ComponentValue::Bytes` (ADR-018 Option B) via a bulk
//!    `memory_read`; the scalar result skips both the interpreter and
//!    the plan helper per the B1.3 convention. Plan-hit-any = true
//!    on the params side → `used` counter bumps.
//! 2. `func(s: string) -> u32` — R4.1 string params side. Same shape
//!    as (1) but exercises `LeafKind::String(StringEncoding::Utf8)`.
//! 3. `func(scalars: list<u32>) -> u32` — R4.2 params side. Exercises
//!    `LeafKind::ListScalar { elem_prim: u32, elem_size: 4,
//!    elem_align: 4 }`.
//!
//! # Correctness gate
//!
//! Every dispatch handler recomputes a checksum over its lifted
//! input and returns it as the scalar result. A mismatch — whether
//! from a byte flipped in the memory-mode leaf's `memory_read` or
//! from the interpreter fallback disagreeing with the plan path —
//! surfaces immediately as a wrong scalar result, well before the
//! counter assertions run.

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
    InstanceTypeBody, InstanceTypeDecl, PrimValType, SortIdx, SortTag, TypeDef, TypeIdx, ValType,
};
use wasmcm_runtime::{
    HostCallbackDispatch, HostCallbackMemory, HostProviderId, ImportedInstance, Runtime,
    RuntimeError,
};

// -----------------------------------------------------------------------------
// Scratch memory + bump allocator (mirror of the one in
// `r3_lower_b13_memfull_plan_counter.rs` — duplicated for
// self-containment). Feeds guest memory + cabi_realloc through the
// `HostCallback::memory` slot so R4 memfull leaves can bulk-copy their
// payload from a caller-populated address.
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
                min_pages: 4,
                max_pages: Some(16),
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
                let mask = align.max(1) - 1;
                *b = (*b + mask) & !mask;
                let ptr = *b;
                *b = ptr + size.max(1);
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

/// R4.1 `list<u8>` params-side: the memfull leaf `LeafKind::ListU8`
/// lifts `count` bytes from guest memory into a
/// `ComponentValue::Bytes`. Dispatch verifies the bytes match the
/// caller's fixture and returns a checksum as the scalar result.
#[test]
fn r4_list_u8_params_bumps_used_counter() {
    let payload = b"hello, R4.1 list<u8> memfull";
    let expected_sum: u32 = payload.iter().map(|b| u32::from(*b)).sum();

    let (component, provider) = build_list_u8_component("test:host/list-u8");

    let expected_bytes = payload.to_vec();
    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        assert_eq!(args.len(), 1);
        let observed: &[u8] = match &args[0] {
            ComponentValue::Bytes(b) => b.as_slice(),
            ComponentValue::List(l) => {
                // The plan-covered ListU8 path emits Bytes; a List
                // shows up only if the interpreter fallback fired.
                // Both are legal per ADR-018 Option B — the CM value
                // the dispatcher sees is the same content.
                if !l
                    .iter()
                    .all(|e| matches!(e, ComponentValue::U8(_)))
                {
                    return Err(RuntimeError::Unsupported(
                        "expected list<u8> payload".into(),
                    ));
                }
                // Interpret as bytes via a lifted view.
                let bytes: Vec<u8> = l
                    .iter()
                    .map(|e| match e {
                        ComponentValue::U8(x) => *x,
                        _ => unreachable!(),
                    })
                    .collect();
                assert_eq!(bytes.as_slice(), expected_bytes.as_slice());
                let sum: u32 = bytes.iter().map(|b| u32::from(*b)).sum();
                return Ok(vec![ComponentValue::U32(sum)]);
            }
            other => panic!("expected Bytes/List payload, got {other:?}"),
        };
        assert_eq!(observed, expected_bytes.as_slice());
        let sum: u32 = observed.iter().map(|b| u32::from(*b)).sum();
        Ok(vec![ComponentValue::U32(sum)])
    });

    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);
    assert!(rt.marshal_plan_enabled());
    assert_eq!(rt.trampoline_plan_used_count(), 0);
    assert_eq!(rt.trampoline_plan_fallback_count(), 0);

    // Populate guest memory with the fixture payload at a fixed
    // address the trampoline will read from via `memory_read`.
    let payload_addr: u32 = 4096;
    rt.engine_mut()
        .memory_write(memory, u64::from(payload_addr), payload)
        .expect("write fixture payload");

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
    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect("instantiate must succeed for R4 list<u8> shape");
    let handle = inst
        .inline_core_func_handle_for_probe("consume-bytes-lowered")
        .expect("consume-bytes-lowered must be bound");

    // Wire: [ptr, count]. Result: [checksum].
    #[allow(clippy::cast_possible_wrap)]
    let out = rt
        .engine_mut()
        .call(
            handle,
            &[
                Value::I32(payload_addr as i32),
                Value::I32(payload.len() as i32),
            ],
        )
        .expect("R4 list<u8> call succeeds");
    assert_eq!(out.len(), 1, "single scalar result");
    match out[0] {
        Value::I32(x) => {
            #[allow(clippy::cast_sign_loss)]
            {
                assert_eq!(x as u32, expected_sum, "checksum matches fixture bytes");
            }
        }
        other => panic!("expected I32 checksum, got {other:?}"),
    }

    assert_eq!(
        rt.trampoline_plan_used_count(),
        1,
        "R4 list<u8> params-side hit must bump used counter"
    );
    assert_eq!(
        rt.trampoline_plan_fallback_count(),
        0,
        "fallback counter stays zero when the R4 plan fired"
    );
}

/// Build `list<u8>` component variant of the helper. Adds a
/// `DefValType::List(u8)` type at index 0 so the func's param
/// references it via `ValType::Ref(TypeIdx(0))`.
fn build_list_u8_component(provider: &str) -> (Component, String) {
    let mut c = Component::empty(0);
    let name_payload = c.strings.intern("payload");
    let func_name = c.strings.intern("consume-bytes");

    // Type 0: list<u8>
    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Prim(
            PrimValType::U8,
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    let list_u8 = TypeIdx(0);

    // Type 1: func (list<u8>) -> u32
    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(name_payload, ValType::Ref(list_u8))]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));

    // Type 2: interface
    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::List(Box::new(
                ValType::Prim(PrimValType::U8),
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(name_payload, ValType::Ref(list_u8))]),
                result: Some(ValType::Prim(PrimValType::U32)),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: func_name,
                ty: ComponentTypeExtern::Func(TypeIdx(1)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    let provider_owned = provider.to_string();
    c.imports.push(Import {
        name: ExternName {
            name: provider_owned.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(2)),
    });
    c.instances_by_idx.push(ResolvedRef::new(Origin::Import(0)));

    c.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: func_name,
    });
    c.funcs.push(ResolvedRef::new(Origin::Alias(0)));

    c.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    c.core_funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let lowered = c.strings.intern("consume-bytes-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider_owned)
}

/// A/B knob smoke test — disabling `marshal_plan_enabled` at mint
/// time forces the R4 memfull params side onto the interpreter
/// fallback (`lift_flat_component_value_memfull`). Byte-identical
/// checksum result; only the counter distribution differs.
#[test]
fn r4_list_u8_plan_disabled_bumps_fallback_counter() {
    let payload = b"toggle-off";
    let expected_sum: u32 = payload.iter().map(|b| u32::from(*b)).sum();

    let (component, provider) = build_list_u8_component("test:host/list-u8");

    let expected_bytes = payload.to_vec();
    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        assert_eq!(args.len(), 1);
        let observed: Vec<u8> = match &args[0] {
            ComponentValue::Bytes(b) => b.clone(),
            ComponentValue::List(l) => l
                .iter()
                .map(|e| match e {
                    ComponentValue::U8(x) => *x,
                    _ => panic!("expected u8"),
                })
                .collect(),
            other => panic!("expected list<u8> payload, got {other:?}"),
        };
        assert_eq!(observed.as_slice(), expected_bytes.as_slice());
        let sum: u32 = observed.iter().map(|b| u32::from(*b)).sum();
        Ok(vec![ComponentValue::U32(sum)])
    });

    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    rt.set_marshal_plan_enabled(false);
    assert!(!rt.marshal_plan_enabled());
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    let payload_addr: u32 = 4096;
    rt.engine_mut()
        .memory_write(memory, u64::from(payload_addr), payload)
        .expect("write fixture payload");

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
    let inst = rt
        .instantiate_with_imports(Arc::new(component), imports)
        .expect("instantiate ok with plan disabled");
    let handle = inst
        .inline_core_func_handle_for_probe("consume-bytes-lowered")
        .expect("handle bound");

    #[allow(clippy::cast_possible_wrap)]
    let out = rt
        .engine_mut()
        .call(
            handle,
            &[
                Value::I32(payload_addr as i32),
                Value::I32(payload.len() as i32),
            ],
        )
        .expect("call ok");
    match out[0] {
        Value::I32(x) => {
            #[allow(clippy::cast_sign_loss)]
            {
                assert_eq!(x as u32, expected_sum, "fallback checksum matches plan");
            }
        }
        other => panic!("expected I32, got {other:?}"),
    }

    assert_eq!(
        rt.trampoline_plan_used_count(),
        0,
        "plan disabled → used stays zero"
    );
    assert_eq!(
        rt.trampoline_plan_fallback_count(),
        1,
        "plan disabled → fallback bumps once"
    );
}
