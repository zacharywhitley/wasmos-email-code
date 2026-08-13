//! R4.N Phase 1 (2026-08-13) — plan-vs-fallback observability for
//! memfull leaves nested inside variant / option / result payloads.
//!
//! Companion to `r4_memfull_plan_counter.rs`, which pinned the R4.1
//! landing for `list<u8>` / `string` at the func's top level. R4.N
//! Phase 1 extends `MarshalPlan::try_build_memfull` to accept memfull
//! leaves nested inside `variant` / `option` / `result` payloads —
//! previously a documented R4.N holdout because the joined-flats
//! coercion path was believed to require flat-only leaves. Empirically
//! the executor path (`lower_variant` / `lift_variant`) already threads
//! `mem_ctx` into the per-case lower_one / lift_one, so the memfull
//! leaf just writes / reads (ptr, count) into the joined flat slots
//! and the standard coerce_lift / coerce_lower preserve them
//! bit-lossless on the same-discriminant round trip.
//!
//! # Shape pinned
//!
//! `func(v: option<list<u8>>) -> u32` — the smallest shape that
//! nests a memfull leaf inside a variant/option/result payload. The
//! `some` arm carries a `list<u8>`; the `none` arm carries no
//! payload. Both arms round-trip via the plan path when it fires.
//!
//! # Correctness gate
//!
//! Every dispatch handler recomputes a checksum over the lifted
//! bytes (or returns 0 for `none`) and returns it as the scalar
//! result. A byte-flip anywhere in the R4.N Phase 1 wiring
//! (variant-frame lower, memfull-leaf lower, wire coercion, wire
//! decoercion, memfull-leaf lift, variant-frame lift) surfaces
//! immediately as a wrong scalar checksum, well before the counter
//! assertions run.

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
// Scratch memory + bump allocator — same shape as
// `r4_memfull_plan_counter.rs`; duplicated for self-containment.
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

/// Build `func(v: option<list<u8>>) -> u32` component. Adds:
/// - Type 0: list<u8>
/// - Type 1: option<list<u8>>
/// - Type 2: the func
/// - Type 3: the interface wrapping the func
fn build_option_list_u8_component(provider: &str) -> (Component, String) {
    let mut c = Component::empty(0);
    let name_v = c.strings.intern("v");
    let func_name = c.strings.intern("consume-optional-bytes");

    // Type 0: list<u8>
    c.types
        .push(TypeDef::Defined(DefValType::List(Box::new(ValType::Prim(
            PrimValType::U8,
        )))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));
    let list_u8 = TypeIdx(0);

    // Type 1: option<list<u8>>
    c.types.push(TypeDef::Defined(DefValType::Option(Box::new(
        ValType::Ref(list_u8),
    ))));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(1)));
    let opt_list_u8 = TypeIdx(1);

    // Type 2: func (option<list<u8>>) -> u32
    c.types.push(TypeDef::Func(FuncType {
        params: Box::from([(name_v, ValType::Ref(opt_list_u8))]),
        result: Some(ValType::Prim(PrimValType::U32)),
        is_async: false,
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(2)));

    // Type 3: interface (list<u8>, option<list<u8>>, func).
    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::List(Box::new(
                ValType::Prim(PrimValType::U8),
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Option(Box::new(
                ValType::Ref(list_u8),
            ))))),
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(name_v, ValType::Ref(opt_list_u8))]),
                result: Some(ValType::Prim(PrimValType::U32)),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: func_name,
                ty: ComponentTypeExtern::Func(TypeIdx(2)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(3)));

    let provider_owned = provider.to_string();
    c.imports.push(Import {
        name: ExternName {
            name: provider_owned.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(3)),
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

    let lowered = c.strings.intern("consume-optional-bytes-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider_owned)
}

/// Sum bytes into a u32 — same convention as `r4_memfull_plan_counter.rs`
/// so the dispatcher signal cleanly separates arms.
fn sum_bytes(bytes: &[u8]) -> u32 {
    bytes.iter().map(|b| u32::from(*b)).sum()
}

/// Extract a `list<u8>` payload from a `ComponentValue`, tolerating
/// both `Bytes` (ADR-018 fast form) and `List<U8>` (interpreter
/// fallback shape).
fn payload_bytes(v: &ComponentValue) -> Vec<u8> {
    match v {
        ComponentValue::Bytes(b) => b.clone(),
        ComponentValue::List(l) => l
            .iter()
            .map(|e| match e {
                ComponentValue::U8(x) => *x,
                other => panic!("expected list<u8> element, got {other:?}"),
            })
            .collect(),
        other => panic!("expected Bytes/List, got {other:?}"),
    }
}

/// R4.N Phase 1 params-side, `some` arm: `option<list<u8>>` with
/// bytes populated. The variant frame despecialises `option` →
/// `variant { none, some(list<u8>) }`; the `some` case's memfull
/// leaf now lifts guest memory into `ComponentValue::Bytes` inside
/// the option, which the plan path re-wraps via
/// `variant_to_option`.
#[test]
fn r4n_option_list_u8_some_bumps_used_counter() {
    let payload = b"R4.N Phase 1 option<list<u8>> memfull round-trip";
    let expected_sum = sum_bytes(payload);

    let (component, provider) = build_option_list_u8_component("test:host/opt-list-u8");

    let expected_bytes = payload.to_vec();
    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        assert_eq!(args.len(), 1);
        match &args[0] {
            ComponentValue::Option(Some(inner)) => {
                let observed = payload_bytes(inner);
                assert_eq!(
                    observed.as_slice(),
                    expected_bytes.as_slice(),
                    "R4.N some(list<u8>) bytes must round-trip byte-for-byte"
                );
                Ok(vec![ComponentValue::U32(sum_bytes(&observed))])
            }
            ComponentValue::Option(None) => Err(RuntimeError::Unsupported(
                "expected some() arm on this test".into(),
            )),
            other => panic!("expected Option payload, got {other:?}"),
        }
    });

    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);
    assert!(rt.marshal_plan_enabled());
    assert_eq!(rt.trampoline_plan_used_count(), 0);
    assert_eq!(rt.trampoline_plan_fallback_count(), 0);

    // Stage the payload in guest memory at a fixed address.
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
        .expect("instantiate must succeed for R4.N option<list<u8>> shape");
    let handle = inst
        .inline_core_func_handle_for_probe("consume-optional-bytes-lowered")
        .expect("consume-optional-bytes-lowered must be bound");

    // Wire flat sequence for the params: (disc=1, ptr, count).
    // The `some` case's payload_flats = [I32 ptr, I32 count] join with
    // the (empty) none case to the joined flats [I32 disc, I32, I32].
    #[allow(clippy::cast_possible_wrap)]
    let out = rt
        .engine_mut()
        .call(
            handle,
            &[
                Value::I32(1),
                Value::I32(payload_addr as i32),
                Value::I32(payload.len() as i32),
            ],
        )
        .expect("R4.N some(list<u8>) call succeeds");
    assert_eq!(out.len(), 1, "single scalar result");
    match out[0] {
        Value::I32(x) => {
            #[allow(clippy::cast_sign_loss)]
            {
                assert_eq!(
                    x as u32, expected_sum,
                    "checksum matches fixture bytes on some() arm"
                );
            }
        }
        other => panic!("expected I32 checksum, got {other:?}"),
    }

    assert_eq!(
        rt.trampoline_plan_used_count(),
        1,
        "R4.N params-side hit must bump used counter"
    );
    assert_eq!(
        rt.trampoline_plan_fallback_count(),
        0,
        "fallback counter stays zero when R4.N Phase 1 plan fired"
    );
}

/// R4.N Phase 1 params-side, `none` arm: `option<list<u8>>` with
/// no payload. Same plan builds, same trampoline dispatches; the
/// executor selects the payload-less case and pads the joined
/// slots with zeros. Regression-guards the padding path.
#[test]
fn r4n_option_list_u8_none_bumps_used_counter() {
    let (component, provider) = build_option_list_u8_component("test:host/opt-list-u8-none");

    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        assert_eq!(args.len(), 1);
        match &args[0] {
            ComponentValue::Option(None) => Ok(vec![ComponentValue::U32(0)]),
            other => panic!("expected Option(None) on none arm, got {other:?}"),
        }
    });

    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);
    assert!(rt.marshal_plan_enabled());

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
        .expect("instantiate ok");
    let handle = inst
        .inline_core_func_handle_for_probe("consume-optional-bytes-lowered")
        .expect("handle bound");

    // Wire flat sequence for the params: (disc=0, pad0, pad1).
    let out = rt
        .engine_mut()
        .call(
            handle,
            &[Value::I32(0), Value::I32(0), Value::I32(0)],
        )
        .expect("R4.N none call succeeds");
    match out[0] {
        Value::I32(x) => assert_eq!(x, 0, "none arm returns zero"),
        other => panic!("expected I32, got {other:?}"),
    }
    assert_eq!(
        rt.trampoline_plan_used_count(),
        1,
        "R4.N none arm also routes through plan path"
    );
    assert_eq!(rt.trampoline_plan_fallback_count(), 0);
}

/// A/B knob smoke test — disabling `marshal_plan_enabled` at mint
/// time forces the option<list<u8>> params side onto the interpreter
/// fallback. Byte-identical checksum result; only the counter
/// distribution differs. Pins the exact same G13 discipline
/// `r4_memfull_plan_counter.rs`'s A/B test pins for the top-level
/// `list<u8>` shape.
#[test]
fn r4n_option_list_u8_plan_disabled_bumps_fallback_counter() {
    let payload = b"toggle-off nested";
    let expected_sum = sum_bytes(payload);

    let (component, provider) =
        build_option_list_u8_component("test:host/opt-list-u8-disabled");

    let expected_bytes = payload.to_vec();
    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        assert_eq!(args.len(), 1);
        match &args[0] {
            ComponentValue::Option(Some(inner)) => {
                let observed = payload_bytes(inner);
                assert_eq!(observed.as_slice(), expected_bytes.as_slice());
                Ok(vec![ComponentValue::U32(sum_bytes(&observed))])
            }
            other => panic!("expected Option payload, got {other:?}"),
        }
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
        .inline_core_func_handle_for_probe("consume-optional-bytes-lowered")
        .expect("handle bound");

    #[allow(clippy::cast_possible_wrap)]
    let out = rt
        .engine_mut()
        .call(
            handle,
            &[
                Value::I32(1),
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
