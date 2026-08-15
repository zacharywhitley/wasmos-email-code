//! R4.N Phase 2b (2026-08-14) — plan-vs-fallback observability for
//! `list<borrow<T>>` on the memfull canon-lower trampoline.
//!
//! Companion to `r4n_list_own_plan_counter.rs` (Phase 2, the
//! ownership-transfer sibling). Phase 2b extends
//! `MarshalPlan::try_build_memfull_with_local` to accept
//! `list<borrow<T>>` under the G7 baked-ResourceId path — the
//! WebGPU `render-pipeline-descriptor.layouts:
//! list<borrow<bind-group-layout>>` shape and
//! `render-pass-encoder.execute-bundles(list<borrow<render-bundle>>)`
//! are the driving cases.
//!
//! # Shape pinned
//!
//! `func(handles: list<borrow<T>>) -> u32` — the smallest shape that
//! carries a plan-covered `LeafKind::ListBorrow { resource_id }` leaf.
//! The dispatch handler recomputes a checksum over the received
//! handles' raw bits and returns it as the scalar result.
//!
//! The resource type is declared inline inside the interface body
//! (`InstanceTypeDecl::Type(TypeDef::Resource(Defined(dr)))`) so the
//! trampoline mint's `resolve_interface_func_slot` populates
//! `local_types[0]` with the resource. The plan builder's
//! `resolve_local_own_borrow_id` picks the id verbatim from the local
//! slot; the executor's `wire_of_by_id_pub(_, _, WireKind::Borrow)` /
//! `adopt_wire_handle_by_id_pub` pass-through raw handle bits (the id
//! is unknown to the outer's registry, so both paths route through the
//! "no local table" branch — byte-identical A/B on both counters).
//!
//! # Borrow-vs-Own semantic distinction
//!
//! The executor's `LeafKind::ListBorrow` arms differ from
//! `LeafKind::ListOwn` in exactly two places:
//!
//! 1. Lower calls `wire_of_by_id_pub(id, handle, WireKind::Borrow)`
//!    (Phase 2 passed `WireKind::Own`).
//! 2. Lift wraps each adopted handle as `ComponentValue::Borrow(h)`
//!    (Phase 2 wraps as `ComponentValue::Own(h)`).
//!
//! Neither path mints a fresh handle in a caller table and neither
//! releases on return — the borrow's lifetime is scoped to the
//! callback duration by construction (same discipline the scalar
//! `LeafKind::BorrowById` arm follows). This test proves round-trip
//! identity: every handle's raw bits are byte-identical on both
//! sides of the callback, and the caller-observed `ComponentValue`
//! shape is `Borrow(_)`, not `Own(_)`.
//!
//! # Correctness gate
//!
//! Every dispatch handler asserts the received handles' raw bits
//! match the fixture, and returns a `sum(raw_i) mod 2^32` checksum
//! as the scalar result. A byte-flip anywhere in the R4.N Phase 2b
//! wiring (per-element `wire_of_by_id_pub` Borrow branch,
//! `memory_write`, `memory_read`, per-element
//! `adopt_wire_handle_by_id_pub`, `count` slot) surfaces immediately
//! as a wrong scalar checksum.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::{ComponentValue, ResourceHandle, StringEncoding};
use wasmcm_host_api::engine::HostEngine;
use wasmcm_host_api::value::{FuncType as CoreFuncType, MemoryType, ValType as CoreValType, Value};
use wasmcm_host_api::TrapCode;
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentTypeExtern, CoreFuncIdx, CoreInlineExport,
    CoreInstance, CoreValType as IrCoreValType, DefValType, DefinedResource, ExternAttribute,
    ExternName, ExternType, FuncIdx, FuncType, Import, InstanceTypeBody, InstanceTypeDecl,
    PrimValType, ResourceId, ResourceType, SortIdx, SortTag, TypeDef, TypeIdx, ValType,
};
use wasmcm_runtime::{
    HostCallbackDispatch, HostCallbackMemory, HostProviderId, ImportedInstance, Runtime,
};

// -----------------------------------------------------------------------------
// Scratch memory + bump allocator — same shape as the earlier R4 /
// R4.N Phase 1 / Phase 2 counter tests; duplicated for self-containment.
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

/// Build `func(handles: list<borrow<T>>) -> u32` component. The
/// interface body declares the resource type inline at local slot 0
/// so the trampoline mint's `resolve_interface_func_slot` populates
/// `local_types[0]` — the plan builder's `resolve_local_own_borrow_id`
/// then bakes the resource id at build time (G7 Phase 2 path,
/// producing `LeafKind::ListBorrow { resource_id }`).
///
/// The resource is declared ONLY inside the interface body — NOT at
/// an outer `TypeDef::Resource` slot. This is the same "no local
/// table" pass-through discipline the Phase 2 sibling test uses:
/// both `wire_of_by_id_pub` and `adopt_wire_handle_by_id_pub` hit
/// the pass-through arm and round-trip raw handle bits
/// byte-identically. The fallback dyn walker does the same
/// pass-through on the same id under `WireKind::Borrow`, so both
/// configs return identical bytes.
///
/// Outer type space:
/// - Type 0: the interface (containing everything else inline).
fn build_list_borrow_component(provider: &str) -> (Component, String) {
    let mut c = Component::empty(0);
    let name_h = c.strings.intern("handles");
    let func_name = c.strings.intern("consume-handles");

    // The interface-body-local resource id. Non-imported scope
    // (component_scope != u32::MAX) so the executor's defined-arm
    // branches fire; slot 0 keeps the id compact.
    let resource_id = ResourceId::new(0, 0);

    // -----------------------------------------------------------------
    // Interface body. Slot indices below correspond to `local_types[i]`
    // built by `resolve_interface_func_slot`:
    //   local[0] = Resource(Defined(id=(0,0)))     — the resource type
    //   local[1] = Defined(Borrow(TypeIdx(0)))     — borrow<resource>
    //   local[2] = Defined(List(Ref(TypeIdx(1))))  — list<borrow<resource>>
    //   local[3] = Func(...)                       — the func type
    //
    // The `Export { name, ty: Func(TypeIdx(3)) }` decl references
    // local slot 3.
    // -----------------------------------------------------------------

    c.types.push(TypeDef::Instance(InstanceTypeBody {
        decls: Box::from([
            // local[0]: the resource type — id lives entirely inside
            // the interface body (no outer types_by_idx slot).
            InstanceTypeDecl::Type(Box::new(TypeDef::Resource(ResourceType::Defined(
                DefinedResource {
                    id: resource_id,
                    rep: IrCoreValType::I32,
                    dtor: None,
                },
            )))),
            // local[1]: borrow<TypeIdx(0)>.
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::Borrow(TypeIdx(0))))),
            // local[2]: list<borrow<T>> — references local[1] via Ref(TypeIdx(1)).
            InstanceTypeDecl::Type(Box::new(TypeDef::Defined(DefValType::List(Box::new(
                ValType::Ref(TypeIdx(1)),
            ))))),
            // local[3]: the func type — params reference local[2].
            InstanceTypeDecl::Type(Box::new(TypeDef::Func(FuncType {
                params: Box::from([(name_h, ValType::Ref(TypeIdx(2)))]),
                result: Some(ValType::Prim(PrimValType::U32)),
                is_async: false,
            }))),
            InstanceTypeDecl::Export {
                name: func_name,
                ty: ComponentTypeExtern::Func(TypeIdx(3)),
            },
        ]),
    }));
    c.types_by_idx.push(ResolvedRef::new(Origin::Definition(0)));

    let provider_owned = provider.to_string();
    c.imports.push(Import {
        name: ExternName {
            name: provider_owned.clone().into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(TypeIdx(0)),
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

    let lowered = c.strings.intern("consume-handles-lowered");
    c.core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: lowered,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    c.core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    (c, provider_owned)
}

/// Sum raw handle bits into a u32 (wrapping) — deterministic checksum
/// the dispatch handler recomputes.
fn sum_handles(raws: &[u32]) -> u32 {
    raws.iter().copied().fold(0u32, u32::wrapping_add)
}

/// R4.N Phase 2b params-side, plan-on: `list<borrow<T>>` handles
/// round-trip through the plan fast path
/// (`LeafKind::ListBorrow { resource_id }`). The dispatch handler
/// asserts every element is a `ComponentValue::Borrow` with raw bits
/// matching the fixture, then returns a checksum. Any byte-flip in
/// the per-element `wire_of_by_id_pub` (Borrow branch) /
/// `memory_write` / `memory_read` /
/// `adopt_wire_handle_by_id_pub` chain surfaces as a wrong scalar
/// checksum; a Borrow→Own confusion surfaces as a panic in the
/// dispatch handler's `Borrow(h)` match arm.
#[test]
fn r4n_list_borrow_plan_used_counter_bumps() {
    let raw_handles: [u32; 4] = [0xAAAA_1111, 0xBBBB_2222, 0xCCCC_3333, 0xDDDD_4444];
    let expected_sum = sum_handles(&raw_handles);

    let (component, provider) = build_list_borrow_component("test:host/list-borrow");

    let expected_raws = raw_handles.to_vec();
    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        assert_eq!(args.len(), 1);
        let list = match &args[0] {
            ComponentValue::List(l) => l.as_slice(),
            other => panic!("expected List<borrow> payload, got {other:?}"),
        };
        assert_eq!(list.len(), expected_raws.len(), "handle count matches");
        let mut observed_sum: u32 = 0;
        for (i, e) in list.iter().enumerate() {
            let handle = match e {
                ComponentValue::Borrow(h) => *h,
                other => panic!(
                    "list element {i} is not Borrow (Phase 2b MUST wrap as Borrow, \
                     not Own): {other:?}"
                ),
            };
            assert_eq!(
                handle.as_u32(),
                expected_raws[i],
                "handle {i} bits must round-trip byte-identical"
            );
            observed_sum = observed_sum.wrapping_add(handle.as_u32());
        }
        Ok(vec![ComponentValue::U32(observed_sum)])
    });

    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);
    assert!(rt.marshal_plan_enabled());
    assert_eq!(rt.trampoline_plan_used_count(), 0);
    assert_eq!(rt.trampoline_plan_fallback_count(), 0);

    // Stage the handle array in guest memory as [i32-LE; count] at a
    // fixed address — same convention the Phase 2 list<own<T>> test
    // uses for its handle-buffer payload.
    let handles_addr: u32 = 4096;
    let mut buf = Vec::with_capacity(raw_handles.len() * 4);
    for &raw in &raw_handles {
        buf.extend_from_slice(&raw.to_le_bytes());
    }
    rt.engine_mut()
        .memory_write(memory, u64::from(handles_addr), &buf)
        .expect("write fixture handles");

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
        .expect("instantiate must succeed for R4.N Phase 2b list<borrow<T>> shape");
    let handle = inst
        .inline_core_func_handle_for_probe("consume-handles-lowered")
        .expect("consume-handles-lowered must be bound");

    #[allow(clippy::cast_possible_wrap)]
    let out = rt
        .engine_mut()
        .call(
            handle,
            &[
                Value::I32(handles_addr as i32),
                Value::I32(raw_handles.len() as i32),
            ],
        )
        .expect("R4.N Phase 2b list<borrow<T>> call succeeds");
    assert_eq!(out.len(), 1, "single scalar result");
    match out[0] {
        Value::I32(x) => {
            #[allow(clippy::cast_sign_loss)]
            {
                assert_eq!(
                    x as u32, expected_sum,
                    "checksum matches fixture handles"
                );
            }
        }
        other => panic!("expected I32 checksum, got {other:?}"),
    }

    assert_eq!(
        rt.trampoline_plan_used_count(),
        1,
        "R4.N Phase 2b list<borrow<T>> params-side hit must bump used counter"
    );
    assert_eq!(
        rt.trampoline_plan_fallback_count(),
        0,
        "fallback counter stays zero when R4.N Phase 2b plan fired"
    );

    // Silence unused-import warning for a symbol only referenced in
    // debug assertions elsewhere in the test hierarchy.
    let _ = ResourceHandle::new(0);
}

/// A/B knob smoke test — disabling `marshal_plan_enabled` at mint time
/// forces the `list<borrow<T>>` params side onto the interpreter
/// fallback (`load_value_at_dyn` → `load_list_dyn` per-element
/// `Borrow` adopt). Byte-identical result; only the counter
/// distribution differs.
///
/// Pins the exact same G13 discipline
/// `r4n_list_own_plan_counter.rs` pins for its sibling shape.
#[test]
fn r4n_list_borrow_plan_disabled_bumps_fallback_counter() {
    let raw_handles: [u32; 3] = [0x0000_0001, 0x0000_0002, 0x0000_0003];
    let expected_sum = sum_handles(&raw_handles);

    let (component, provider) = build_list_borrow_component("test:host/list-borrow-disabled");

    let expected_raws = raw_handles.to_vec();
    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        assert_eq!(args.len(), 1);
        let list = match &args[0] {
            ComponentValue::List(l) => l.as_slice(),
            other => panic!("expected List<borrow> payload, got {other:?}"),
        };
        assert_eq!(list.len(), expected_raws.len());
        let mut observed_sum: u32 = 0;
        for (i, e) in list.iter().enumerate() {
            let handle = match e {
                ComponentValue::Borrow(h) => *h,
                other => panic!("list element {i} is not Borrow (fallback path): {other:?}"),
            };
            assert_eq!(handle.as_u32(), expected_raws[i]);
            observed_sum = observed_sum.wrapping_add(handle.as_u32());
        }
        Ok(vec![ComponentValue::U32(observed_sum)])
    });

    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    rt.set_marshal_plan_enabled(false);
    assert!(!rt.marshal_plan_enabled());
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);

    let handles_addr: u32 = 4096;
    let mut buf = Vec::with_capacity(raw_handles.len() * 4);
    for &raw in &raw_handles {
        buf.extend_from_slice(&raw.to_le_bytes());
    }
    rt.engine_mut()
        .memory_write(memory, u64::from(handles_addr), &buf)
        .expect("write fixture handles");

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
        .inline_core_func_handle_for_probe("consume-handles-lowered")
        .expect("handle bound");

    #[allow(clippy::cast_possible_wrap)]
    let out = rt
        .engine_mut()
        .call(
            handle,
            &[
                Value::I32(handles_addr as i32),
                Value::I32(raw_handles.len() as i32),
            ],
        )
        .expect("call ok");
    match out[0] {
        Value::I32(x) => {
            #[allow(clippy::cast_sign_loss)]
            {
                assert_eq!(
                    x as u32, expected_sum,
                    "fallback checksum matches plan-on result"
                );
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

/// Empty-list edge case: `list<borrow<T>>` with count=0 should NOT
/// touch guest memory (both paths short-circuit) and should still
/// bump the `used` counter under plan-on. Regression-guards the
/// zero-count early return in both `LeafKind::ListBorrow` arms.
#[test]
fn r4n_list_borrow_empty_list_bumps_used_counter() {
    let (component, provider) = build_list_borrow_component("test:host/list-borrow-empty");

    let dispatch: HostCallbackDispatch = Arc::new(move |_func_idx, args| {
        assert_eq!(args.len(), 1);
        let list = match &args[0] {
            ComponentValue::List(l) => l.as_slice(),
            other => panic!("expected List<borrow> payload, got {other:?}"),
        };
        assert!(list.is_empty(), "empty list must lift to empty List");
        Ok(vec![ComponentValue::U32(0)])
    });

    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let (memory, realloc) = scratch_memory_and_realloc(&mut rt);
    assert!(rt.marshal_plan_enabled());
    let _ = memory;
    let _ = realloc;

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
        .expect("instantiate ok on empty list case");
    let handle = inst
        .inline_core_func_handle_for_probe("consume-handles-lowered")
        .expect("handle bound");

    // ptr=0, count=0 — canonical: unused ptr for zero-count list.
    let out = rt
        .engine_mut()
        .call(handle, &[Value::I32(0), Value::I32(0)])
        .expect("empty list<borrow<T>> call succeeds");
    match out[0] {
        Value::I32(x) => assert_eq!(x, 0),
        other => panic!("expected I32, got {other:?}"),
    }
    assert_eq!(
        rt.trampoline_plan_used_count(),
        1,
        "empty list<borrow<T>> params-side hit still bumps used counter"
    );
    assert_eq!(rt.trampoline_plan_fallback_count(), 0);
}
