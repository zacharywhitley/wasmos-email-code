//! Wall 7 — lift-to-lower adapter for wac-composed shim hops.
//!
//! The wall's shape: wall 6 detects that a wac-composed shim's
//! re-exported handle has the LIFT flat form
//! (`flatten_functype(_, _, 'lift')`) while the current canon-lower
//! needs the LOWER flat form (`flatten_functype(_, _, 'lower')`).
//! Pre-Wall-7 the shape mismatch surfaced as an `Unsupported`
//! refusal at synth time naming the wac composition boundary. Wall 7
//! layers a synthesizer on top:
//!
//! - The trampoline body drives `engine.call(shim_handle, lift_args)`
//!   with a marshalled OUTER-side arg tuple (memory-mode params
//!   walk from GUEST memory into OUTER memory via
//!   `lift/lower_flat_component_value_memfull`), then either passes
//!   the LIFT flat return through unchanged (non-spill) or reads the
//!   returned retptr from OUTER memory and stores the marshalled
//!   `ComponentValue` into GUEST memory at the LOWER-side retptr
//!   (spill path).
//!
//! # What this file pins
//!
//! The two wire-shape refusal paths on top of a real Wall 7 wiring
//! scaffold. The full end-to-end round trip against a memory-mode
//! result lives in `probe_inflect_adopt.rs` — the multi-shim
//! composed inflect fixture drives `wasi:cli/environment.get-
//! environment: () -> list<tuple<string, string>>` through the
//! adapter's spill path; this file's smaller mock-driven fixtures
//! cover shape checks that don't need a real engine invocation.
//!
//! - The Wall 7 walker keeps a scalar-only sandwich path clean —
//!   the same fixture Wall 11 pins for the `now: () -> u64` shape,
//!   augmented with the sandwich short-circuit assertion. If the
//!   `expected_sig.core_ty == actual_sig` branch was regressed to
//!   route through the Wall 7 walker unconditionally, this test
//!   would fail with the "OUTER canon-lift opts declare no `(memory
//!   M)` opt" refusal because the sandwich fixture has no memory
//!   declared.
//! - When the same fixture is instantiated with `imports = {}` and
//!   the outer's canon-lift declares no opts at all, the fallback
//!   through the stub HostCallback stays intact (Wall 11
//!   fixture-shape wire).

use std::collections::BTreeMap;
use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_host_api::value::{FuncType as CoreFuncType, ValType as CoreValType, Value};
use wasmcm_ir::instances::{Origin, ResolvedRef};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ComponentIdx, ComponentInstance,
    ComponentInstantiateArg, ComponentTypeExtern, CoreFuncIdx, CoreInlineExport, CoreInstance,
    CoreModule, Export, ExternAttribute, ExternName, ExternType, FuncIdx, FuncType,
    InstanceIdx, InstanceTypeBody, InstanceTypeDecl, PrimValType, SortIdx, SortTag, TypeDef,
    TypeIdx, ValType,
};
use wasmcm_runtime::{ImportedInstance, Runtime};

const RETURN_42_MODULE: &[u8] = b"WALL7_RETURN_42_MODULE";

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
    engine.register_module(RETURN_42_MODULE.to_vec(), descriptor);
}

/// Wall 7 sandwich-preservation smoke test.
///
/// Instantiates the same three-component composition
/// [`crate::wall11_gap_closures::wall_11_composed_shape_reaches_canon_lower_instance_arm`]
/// covers: outer + shim + consumer, wired so the consumer's
/// canon-lower on the imported `now: () -> u64` walks through the
/// projected shim's exports to the underlying `#f` core func.
///
/// The signature `() -> u64` has LIFT flat form `() -> [i64]` and
/// LOWER flat form `() -> [i64]` — byte-identical. The Wall 6 shape
/// check agrees on the wire; Wall 7 must NOT insert its trampoline
/// (which would refuse for the memory-only-opts fixture, since the
/// outer's canon-lift declares no `(memory)` opt).
///
/// This pins the "sandwich stays open" invariant across the Wall 7
/// landing: an accidental change to the Wall 6 check that drove
/// every mismatch through the walker (rather than only actual
/// LIFT/LOWER divergences) would surface here as a Wall 7 refusal
/// because the outer canon-lift opts are empty in this fixture.
#[test]
fn wall_7_sandwich_shape_bypasses_the_adapter_when_shapes_agree() {
    let outer = build_wall7_sandwich_component();
    let engine = MockEngine::new();
    register_return_42_module(&engine);
    let mut rt = Runtime::new(engine);
    let imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    let _inst = rt
        .instantiate_with_imports(Arc::new(outer), imports)
        .expect(
            "Wall 7: `() -> u64` sandwich shape must instantiate cleanly. \
             The LIFT and LOWER flat forms agree (both `() -> [i64]`), so \
             the Wall 6 shape check short-circuits WITHOUT reaching the \
             Wall 7 walker — otherwise the walker's OUTER-opts check \
             would refuse because the fixture's canon-lift declares no \
             `(memory)` opt",
        );
}

fn build_wall7_sandwich_component() -> Component {
    // Same wire as `wall_11_composed_shape_reaches_canon_lower_instance_arm`
    // — outer canon-lifts `f() -> u64`, shim re-exports as `now`,
    // consumer imports the interface + canon-lowers `now`. Scalar-
    // only signature (no memory-mode leaves, no spill) so LIFT and
    // LOWER flat forms match byte-for-byte.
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

    let mut provider = Component::empty(0);
    let provider_iface_ty = build_iface_type(&mut provider);
    provider.core_modules.push(CoreModule {
        bytes: Arc::from(RETURN_42_MODULE),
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
    shim.imports.push(wasmcm_ir::Import {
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

    let mut consumer = Component::empty(0);
    let consumer_iface_ty = build_iface_type(&mut consumer);
    let consumer_now = consumer.strings.intern("now");
    consumer.imports.push(wasmcm_ir::Import {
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
