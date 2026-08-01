//! Wall-11 gap-closure tests — the composed-sandwich blocker that
//! stood between {@link WasmcmFullSandwichTest.sandwichSketch}
//! and end-to-end success once Walls 10a/b/c landed.
//!
//! The wall's shape: after the outer's Origin::Alias projection of a
//! sibling provider's `wasi:clocks/monotonic-clock@0.2.3` export lands
//! as a [`RefImportSource::Instance`] in the consumer's instantiate-
//! arg map, the consumer's canon-lower target for `now` reaches
//! [`Runtime::synthesize_canon_lower_func`]'s `Instance`-backed arm.
//! Pre-Wall-11 that arm bailed with `"cross-component invocation for
//! this shape is not wired here"`. Wall 11 closes it in two coupled
//! pieces:
//!
//! 1. The outer's `(with "import-func-<name>" (func $canon-lifted))`
//!    arg-resolution produces a real [`RefImportSource::Func`]
//!    carrying the canon-lift target's FuncHandle (instead of the
//!    Wall 5 trapping HostCallback stub) — when the outer's core
//!    func is actually resolvable. When it isn't (the M4 Wall-5
//!    fixture's non-materialised CoreFuncIdx pattern), the stub
//!    HostCallback fallback remains intact.
//! 2. A shim-component's `Origin::Import`-sourced func re-export
//!    binds as `ExportBindingKind::ImportedFunc`, and the outer's
//!    canon-lower Instance-backed arm walks through the projected
//!    shim's exports to retrieve that handle for direct cross-
//!    component invocation.
//!
//! The full end-to-end proof against the composed
//! `sandwich.component.wasm` blob lives in `probe_sandwich.rs` —
//! that fixture drives every wire against a real wasmtime engine
//! and calls `elapsed(0)` through the full sandwich. This file
//! covers the wire arms with the MockEngine so a
//! `cargo test --workspace` run without the sibling wasi-rs
//! checkout still hits Wall 11's specific shape.

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::{
    ExternalType, FuncType as CoreFuncType, ImportKey, ValType as CoreValType, Value,
};
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentIdx, ComponentInstance,
    ComponentInstantiateArg, ComponentTypeExtern, CoreFuncIdx, CoreInlineExport, CoreInstance,
    CoreModule, Export, ExternAttribute, ExternName, ExternType, FuncIdx, FuncType, Import,
    InstanceIdx, InstanceTypeBody, InstanceTypeDecl, PrimValType, SortIdx, SortTag, TypeDef,
    TypeIdx, ValType,
};
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime};

/// A tiny mock module producing `f: () -> i64` returning a captured
/// constant. Registered under a distinctive byte prefix so multiple
/// tests can reuse it without hitting the mock's descriptor cache.
const RETURN_42_MODULE_BYTES: &[u8] = b"WALL11_RETURN_42_MODULE";

fn register_return_42_module(engine: &MockEngine) {
    use wasmcm_adapter_mock::module::{
        ExportDecl, ExportSpec, MockFnBody, MockFunc, ModuleDescriptor,
    };
    let ty = CoreFuncType {
        params: vec![],
        results: vec![CoreValType::I64],
    };
    let body: MockFnBody = Arc::new(|_ctx, _args| Ok(vec![Value::I64(42)]));
    let descriptor = ModuleDescriptor {
        imports: vec![],
        exports: vec![ExportDecl {
            name: "f".into(),
            spec: ExportSpec::Func(MockFunc { ty, body }),
        }],
        start: None,
    };
    engine.register_module(RETURN_42_MODULE_BYTES.to_vec(), descriptor);
}

/// Wall 11a wire: the outer's canon-lift-arg produces a real
/// [`RefImportSource::Func`] and the shim's Origin::Import re-export
/// binds as [`ExportBindingKind::ImportedFunc`]. Instantiation must
/// close with the shim-instance re-exported under the wire name and
/// with the shim's own `now` export bound via the ImportedFunc arm.
#[test]
fn wall_11_canon_lift_arg_binds_shim_origin_import_reexport() {
    let outer = build_shim_reexport_component();
    let engine = MockEngine::new();
    register_return_42_module(&engine);
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let inst = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect(
            "Wall 11: shim-component re-exporting an Origin::Import func \
             whose satisfier is a canon-lift-arg direct FuncHandle must \
             instantiate cleanly",
        );
    // The outer re-exports the shim instance under wire name — the
    // Wall 7b binding for the interface.
    let names: Vec<&str> = inst.export_names();
    assert!(
        names.contains(&"iface:test/clock@0.1.0"),
        "expected 'iface:test/clock@0.1.0' Instance-typed export, got {names:?}"
    );
}

fn build_shim_reexport_component() -> Component {
    // Outer world:
    //   - core-module #0 = RETURN_42_MODULE_BYTES (exports "f" () -> i64)
    //   - core-instance #0 = instantiate module 0
    //   - core-funcs[0] = alias core-inst-0."f"
    //   - canon[0] = Lift { core_func: 0, ty: 0 }
    //   - funcs[0] = Origin::Canon(0) — the canon-lifted func
    //   - components[0] = shim (imports "import-func-now", exports "now")
    //   - component_instances[0] = Instantiate shim with (with
    //                              "import-func-now" (func 0))
    //   - exports: "iface:test/clock@0.1.0" -> Instance of #0
    let mut outer = Component::empty(0);
    let func_ty = FuncType {
        params: Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::U64)),
        is_async: false,
    };
    outer.types.push(TypeDef::Func(func_ty.clone()));
    outer
        .types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer.core_modules.push(CoreModule {
        bytes: Arc::from(RETURN_42_MODULE_BYTES),
    });
    outer
        .core_modules_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    outer.core_instances.push(CoreInstance::Instantiate {
        module: wasmcm_ir::CoreModuleIdx(0),
        args: Box::from([] as [wasmcm_ir::CoreInstantiateArg; 0]),
    });
    outer
        .core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    let f_str = outer.strings.intern("f");
    outer.aliases.push(Alias::CoreInstanceExport {
        sort: SortTag::CoreFunc,
        instance: 0,
        name: f_str,
    });
    outer.core_funcs.push(ResolvedRef::new(Origin::Alias(0)));

    outer.canon.push(Canon::Lift {
        core_func: CoreFuncIdx(0),
        opts: CanonOpts::default(),
        ty: TypeIdx(0),
    });
    outer.funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let mut shim = Component::empty(0);
    shim.types.push(TypeDef::Func(func_ty.clone()));
    shim.types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    shim.imports.push(Import {
        name: ExternName {
            name: "import-func-now".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Func(TypeIdx(0)),
    });
    shim.funcs.push(ResolvedRef::new(Origin::Import(0)));
    shim.exports.push(Export {
        name: ExternName {
            name: "now".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Func(FuncIdx(0)),
        ascribed: Some(ExternType::Func(TypeIdx(0))),
    });
    outer.components.push(Arc::new(shim));
    outer
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([ComponentInstantiateArg {
                name: ExternName {
                    name: "import-func-now".into(),
                    attrs: Box::from([] as [ExternAttribute; 0]),
                },
                target: SortIdx::Func(FuncIdx(0)),
            }]),
        });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer.exports.push(Export {
        name: ExternName {
            name: "iface:test/clock@0.1.0".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Instance(InstanceIdx(0)),
        ascribed: None,
    });

    outer
}

/// Wall 11b wire: three-component composition — outer + provider +
/// consumer, aliased so the consumer's canon-lower on the imported
/// interface's `now` walks through the projected provider-shim's
/// exports to the underlying FuncHandle. Since the MockEngine's
/// `call` behaviour on a synthesised instance is descriptor-driven,
/// this test asserts the instantiation walk closes cleanly; the
/// end-to-end invocation receipt against real wasmtime lives in
/// `probe_sandwich.rs`.
#[test]
fn wall_11_composed_shape_reaches_canon_lower_instance_arm() {
    let outer = build_composed_sandwich_component();
    let engine = MockEngine::new();
    register_return_42_module(&engine);
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let _inst = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect(
            "Wall 11: composed sandwich (provider + consumer + shim) must \
             instantiate — canon-lower on the alias-projected shim resolves \
             to the underlying FuncHandle without a stub trap",
        );
}

#[allow(clippy::too_many_lines)]
fn build_composed_sandwich_component() -> Component {
    let now_ty = FuncType {
        params: Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::U64)),
        is_async: false,
    };
    let build_iface_type = |c: &mut Component| -> TypeIdx {
        let now_name = c.strings.intern("now");
        #[allow(clippy::cast_possible_truncation)]
        let func_type_idx = c.types.len() as u32;
        c.types.push(TypeDef::Func(now_ty.clone()));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(func_type_idx)));
        #[allow(clippy::cast_possible_truncation)]
        let iface_type_idx = c.types.len() as u32;
        c.types.push(TypeDef::Instance(InstanceTypeBody {
            decls: Box::from([InstanceTypeDecl::Export {
                name: now_name,
                ty: ComponentTypeExtern::Func(TypeIdx(func_type_idx)),
            }]),
        }));
        c.types_by_idx
            .push(ResolvedRef::new(Origin::Definition(iface_type_idx)));
        TypeIdx(iface_type_idx)
    };

    // Provider: canon-lifted core func + shim + Instance-typed re-export.
    let mut provider = Component::empty(0);
    let provider_iface_ty = build_iface_type(&mut provider);

    provider.core_modules.push(CoreModule {
        bytes: Arc::from(RETURN_42_MODULE_BYTES),
    });
    provider
        .core_modules_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    provider.core_instances.push(CoreInstance::Instantiate {
        module: wasmcm_ir::CoreModuleIdx(0),
        args: Box::from([] as [wasmcm_ir::CoreInstantiateArg; 0]),
    });
    provider
        .core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    let f_str = provider.strings.intern("f");
    provider.aliases.push(Alias::CoreInstanceExport {
        sort: SortTag::CoreFunc,
        instance: 0,
        name: f_str,
    });
    provider
        .core_funcs
        .push(ResolvedRef::new(Origin::Alias(0)));
    provider.canon.push(Canon::Lift {
        core_func: CoreFuncIdx(0),
        opts: CanonOpts::default(),
        ty: TypeIdx(0),
    });
    provider.funcs.push(ResolvedRef::new(Origin::Canon(0)));

    let mut shim = Component::empty(0);
    shim.types.push(TypeDef::Func(now_ty.clone()));
    shim.types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    shim.imports.push(Import {
        name: ExternName {
            name: "import-func-now".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Func(TypeIdx(0)),
    });
    shim.funcs.push(ResolvedRef::new(Origin::Import(0)));
    shim.exports.push(Export {
        name: ExternName {
            name: "now".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Func(FuncIdx(0)),
        ascribed: Some(ExternType::Func(TypeIdx(0))),
    });
    provider.components.push(Arc::new(shim));
    provider
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    provider
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([ComponentInstantiateArg {
                name: ExternName {
                    name: "import-func-now".into(),
                    attrs: Box::from([] as [ExternAttribute; 0]),
                },
                target: SortIdx::Func(FuncIdx(0)),
            }]),
        });
    provider
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    provider.exports.push(Export {
        name: ExternName {
            name: "iface:test/clock@0.1.0".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        target: SortIdx::Instance(InstanceIdx(0)),
        ascribed: Some(ExternType::Instance(provider_iface_ty)),
    });

    // Consumer: imports the interface + canon-lowers `now`. The
    // canon-lower's synthesized core-func is stashed in an inline
    // core-instance so `resolve_core_func_with_synth` triggers Wall 11
    // resolution end-to-end.
    let mut consumer = Component::empty(0);
    let consumer_iface_ty = build_iface_type(&mut consumer);
    let consumer_now = consumer.strings.intern("now");
    consumer.imports.push(Import {
        name: ExternName {
            name: "iface:test/clock@0.1.0".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Instance(consumer_iface_ty),
    });
    consumer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Import(0)));
    consumer.aliases.push(Alias::InstanceExport {
        sort: SortTag::Func,
        instance: 0,
        name: consumer_now,
    });
    consumer.funcs.push(ResolvedRef::new(Origin::Alias(0)));
    consumer.canon.push(Canon::Lower {
        func: FuncIdx(0),
        opts: CanonOpts::default(),
    });
    consumer
        .core_funcs
        .push(ResolvedRef::new(Origin::Canon(0)));
    let rename = consumer.strings.intern("wired-now");
    consumer
        .core_instances
        .push(CoreInstance::InlineExports(Box::from([CoreInlineExport {
            name: rename,
            target: SortIdx::CoreFunc(CoreFuncIdx(0)),
        }])));
    consumer
        .core_instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    // Outer: composes provider + consumer.
    let mut outer = Component::empty(0);
    outer.components.push(Arc::new(provider));
    outer
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    outer.components.push(Arc::new(consumer));
    outer
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(1)));

    outer
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([] as [ComponentInstantiateArg; 0]),
        });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    let iface_name = outer.strings.intern("iface:test/clock@0.1.0");
    outer.aliases.push(Alias::InstanceExport {
        sort: SortTag::Instance,
        instance: 0,
        name: iface_name,
    });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Alias(0)));

    outer
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(1),
            args: Box::from([ComponentInstantiateArg {
                name: ExternName {
                    name: "iface:test/clock@0.1.0".into(),
                    attrs: Box::from([] as [ExternAttribute; 0]),
                },
                target: SortIdx::Instance(InstanceIdx(1)),
            }]),
        });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(1)));

    outer
}

/// Wall 11 (call_export routing): end-to-end proof that a call
/// through the outer's projected Instance-typed export, into the
/// shim's `ImportedFunc` binding, now round-trips through the
/// canonical-ABI lower/call/lift pipeline (`call_export_core`) and
/// returns the underlying core func's value. Pre-fix this call
/// surfaced `"call_export routing through the scalar marshalling
/// pipeline is not wired for this shape today"`; post-fix it returns
/// `U64(42)` — the mock module's `f() -> i64` constant lifted via
/// the outer canon-lift's declared func type.
///
/// This is the Task #94 charter: driving `callExport` at the
/// wasmos-browser / wasmos-embedder Node harness through a
/// wit-bindgen 0.36-shaped shim component's re-exports must reach
/// the underlying handle via marshalling, not Unsupported-out at
/// the ImportedFunc arm.
#[test]
fn wall_11_call_export_routes_through_imported_func_binding() {
    let outer = build_shim_reexport_component();
    let engine = MockEngine::new();
    register_return_42_module(&engine);
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let mut inst = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect(
            "Wall 11 fixture must instantiate — precondition for the \
             call_export routing test below",
        );
    // The projected export name — outer exports the shim under
    // 'iface:test/clock@0.1.0'; project_instance_export splits on
    // '#' to reach the shim's own 'now' export (an ImportedFunc
    // binding after Wall 11a landed). Pre-Wall-11-call-routing this
    // call surfaced Unsupported at the ImportedFunc arm of
    // `call_export_core`; post-fix it drives the full lower/call/lift
    // pipeline against the outer canon-lift's core func handle.
    let projected = "iface:test/clock@0.1.0#now";
    let out = inst
        .call_export(rt.engine_mut(), projected, &[])
        .expect(
        "Wall 11 (call_export routing): projected call must reach the \
         underlying canon-lift handle via the ImportedFunc's synthesised \
         LocalBinding view — regressed to Unsupported pre-fix",
    );
    assert_eq!(
        out.as_slice(),
        &[ComponentValue::U64(42)],
        "Wall 11 (call_export routing): expected the outer canon-lift's \
         lifted result — the mock's f() -> i64 constant, lifted to u64 \
         per the outer's declared func-type",
    );
}

/// Wall 11 negative-cover: the pre-Wall-11 Wall 5 stub HostCallback
/// fallback path stays intact for canon-lift args whose target
/// core-func is unresolvable. Guards against Wall 11's canon-lift-arg
/// upgrade accidentally ripping out the fixture-shape wire the M4
/// carryover tests rely on.
#[test]
fn wall_11_leaves_stub_hostcallback_fallback_intact_for_unresolvable_canon() {
    let outer = build_stub_canon_arg_outer();
    let engine = MockEngine::new();
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let _inst = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect(
            "Wall 11: canon-lift-arg with an unresolvable core-func target \
             must still fall back to the Wall 5 stub HostCallback so the \
             fixture-shape wire stays intact for tests that never invoke",
        );
    // Reference the imports/host wiring so the wall's dispatcher/
    // provider-id types stay used from this test (documents the wire
    // shape a real caller supplies).
    let dispatch: HostCallbackDispatch =
        Arc::new(|_idx, _args: &[ComponentValue]| Ok(vec![]));
    let _ = (HostProviderId(0), dispatch);
    // Reference imported types used in the fixture to silence unused
    // warnings if the fallback branch above evolves.
    let _ = (ImportKey {
        module: String::new(),
        name: String::new(),
    }, ExternalType::Func(CoreFuncType {
        params: vec![],
        results: vec![],
    }));
}

fn build_stub_canon_arg_outer() -> Component {
    let mut outer = Component::empty(0);
    let ft = TypeDef::Func(FuncType {
        params: Box::from([] as [(wasmcm_ir::StringId, ValType); 0]),
        result: Some(ValType::Prim(PrimValType::U64)),
        is_async: false,
    });
    outer.types.push(ft.clone());
    outer
        .types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    let mut nested = Component::empty(0);
    nested.types.push(ft);
    nested
        .types_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));
    nested.imports.push(Import {
        name: ExternName {
            name: "import-func-now".into(),
            attrs: Box::from([] as [ExternAttribute; 0]),
        },
        ty: ExternType::Func(TypeIdx(0)),
    });
    nested.funcs.push(ResolvedRef::new(Origin::Import(0)));
    outer.components.push(Arc::new(nested));
    outer
        .components_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer.canon.push(Canon::Lift {
        core_func: CoreFuncIdx(0),
        opts: CanonOpts::default(),
        ty: TypeIdx(0),
    });
    outer.funcs.push(ResolvedRef::new(Origin::Canon(0)));
    outer
        .component_instances
        .push(ComponentInstance::Instantiate {
            component: ComponentIdx(0),
            args: Box::from([ComponentInstantiateArg {
                name: ExternName {
                    name: "import-func-now".into(),
                    attrs: Box::from([] as [ExternAttribute; 0]),
                },
                target: SortIdx::Func(FuncIdx(0)),
            }]),
        });
    outer
        .instances_by_idx
        .push(ResolvedRef::new(Origin::Definition(0)));

    outer
}
