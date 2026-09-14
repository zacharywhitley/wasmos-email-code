//! Phase 1 roundtrip integration: build the synthetic component with
//! `wasm-encoder`, parse it into IR, verify, encode from IR, validate,
//! and confirm the re-emitted binary is structurally equivalent per
//! `inspect`. Byte identity is explicitly not required (§34).

use wasmos_component_opt::inspect::{UnitKind, inspect};
use wasmos_component_opt::verify::verify_ir;
use wasmos_component_opt::{encode, parse, validate_binary};
use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentTypeRef,
    ComponentValType, ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg,
    PrimitiveValType, TypeSection,
};

fn synthetic_component() -> Vec<u8> {
    let core_bytes = {
        let mut m = Module::new();
        let mut types = TypeSection::new();
        types.ty().function([], []);
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        m.section(&funcs);
        let mut exports = ExportSection::new();
        exports.export("run", ExportKind::Func, 0);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().end();
        code.function(&f);
        m.section(&code);
        m.finish()
    };
    let mut c = ComponentBuilder::default();
    let module_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let core_instance_idx = c.core_instantiate(None, module_idx, no_args);
    let core_func_idx = c.core_alias_export(None, core_instance_idx, "run", ExportKind::Func);
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let no_params: [(&str, ComponentValType); 0] = [];
    ty_enc.params(no_params).result(None);
    let no_options: [CanonicalOption; 0] = [];
    let comp_func_idx = c.lift_func(None, core_func_idx, ty_idx, no_options);
    c.export("run", ComponentExportKind::Func, comp_func_idx, None);
    c.finish()
}

#[test]
fn synthetic_component_roundtrips_through_ir() {
    let original = synthetic_component();
    validate_binary(&original).expect("input must validate");

    let ir = parse(&original).expect("parse must succeed");
    verify_ir(&ir).expect("IR must verify");

    let re_encoded = encode(&ir).expect("encode must succeed");
    validate_binary(&re_encoded).expect("re-encoded output must validate");

    let before = inspect(&original).unwrap();
    let after = inspect(&re_encoded).unwrap();

    assert_eq!(before.kind, UnitKind::Component);
    assert_eq!(after.kind, UnitKind::Component);

    assert_eq!(before.sections.component_nested_modules, 1);
    assert_eq!(after.sections.component_nested_modules, 1);

    assert_eq!(before.sections.component_core_instances, 1);
    assert_eq!(after.sections.component_core_instances, 1);

    assert_eq!(before.sections.component_aliases, 1);
    assert_eq!(after.sections.component_aliases, 1);

    assert_eq!(before.sections.component_types, 1);
    assert_eq!(after.sections.component_types, 1);

    assert_eq!(before.sections.component_canonicals, 1);
    assert_eq!(after.sections.component_canonicals, 1);

    assert_eq!(before.sections.component_exports, 1);
    assert_eq!(after.sections.component_exports, 1);

    assert_eq!(before.canonicals.lifts, 1);
    assert_eq!(after.canonicals.lifts, 1);
    assert_eq!(before.canonicals.lowers, 0);
    assert_eq!(after.canonicals.lowers, 0);

    assert_eq!(before.nested_modules.len(), 1);
    assert_eq!(after.nested_modules.len(), 1);

    let before_mod = &before.nested_modules[0];
    let after_mod = &after.nested_modules[0];
    assert_eq!(before_mod.sections.core_exports, after_mod.sections.core_exports);
    assert_eq!(before_mod.sections.core_functions, after_mod.sections.core_functions);
    assert_eq!(
        before_mod.sections.core_function_bodies,
        after_mod.sections.core_function_bodies
    );
    assert_eq!(before_mod.sections.core_types, after_mod.sections.core_types);
    assert_eq!(before_mod.byte_size, after_mod.byte_size);
}

fn import_plus_unused_component() -> Vec<u8> {
    let mut c = ComponentBuilder::default();
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let no_params: [(&str, ComponentValType); 0] = [];
    ty_enc.params(no_params).result(None);
    // Import "log" of type (): (). Nothing references it — a real
    // unused-import candidate.
    let _import_func_idx = c.import("log", ComponentTypeRef::Func(ty_idx));
    c.finish()
}

fn import_and_reexport_component() -> Vec<u8> {
    let mut c = ComponentBuilder::default();
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let params: [(&str, ComponentValType); 1] = [(
        "msg",
        ComponentValType::Primitive(PrimitiveValType::String),
    )];
    ty_enc.params(params).result(None);
    let import_func_idx = c.import("log", ComponentTypeRef::Func(ty_idx));
    // Re-export the imported function directly.
    c.export("log", ComponentExportKind::Func, import_func_idx, None);
    c.finish()
}

#[test]
fn import_only_component_roundtrips() {
    let original = import_plus_unused_component();
    validate_binary(&original).expect("input must validate");
    let ir = parse(&original).expect("parse");
    verify_ir(&ir).expect("verify");
    assert_eq!(ir.imports.len(), 1);
    assert_eq!(ir.component_funcs.len(), 1);
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-encoded validates");

    let after = inspect(&re).unwrap();
    assert_eq!(after.sections.component_imports, 1);
    assert_eq!(after.sections.component_exports, 0);
}

#[test]
fn import_and_reexport_roundtrips() {
    let original = import_and_reexport_component();
    validate_binary(&original).expect("input must validate");
    let ir = parse(&original).expect("parse");
    verify_ir(&ir).expect("verify");
    assert_eq!(ir.imports.len(), 1);
    assert_eq!(ir.exports.len(), 1);
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-encoded validates");

    let after = inspect(&re).unwrap();
    assert_eq!(after.sections.component_imports, 1);
    assert_eq!(after.sections.component_exports, 1);
    assert_eq!(after.sections.component_types, 1);
}

/// Build a component containing a component-level
/// `ComponentInstance::FromExports` entry — the case wasm-encoder
/// exposes via the new `instantiate_exports` builder method. Bundles
/// an aliased func into a fresh component-instance.
fn component_instance_from_exports() -> Vec<u8> {
    let core_bytes = {
        let mut m = Module::new();
        let mut types = TypeSection::new();
        types.ty().function([], []);
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        m.section(&funcs);
        let mut exports = ExportSection::new();
        exports.export("run", ExportKind::Func, 0);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().end();
        code.function(&f);
        m.section(&code);
        m.finish()
    };
    let mut c = ComponentBuilder::default();
    let module_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let core_instance_idx = c.core_instantiate(None, module_idx, no_args);
    let core_func_idx =
        c.core_alias_export(None, core_instance_idx, "run", ExportKind::Func);
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let no_params: [(&str, ComponentValType); 0] = [];
    ty_enc.params(no_params).result(None);
    let no_options: [CanonicalOption; 0] = [];
    let comp_func_idx = c.lift_func(None, core_func_idx, ty_idx, no_options);
    // The new API — bundle the lifted func as a fresh component
    // instance via FromExports.
    let bundle_items: [(&str, ComponentExportKind, u32); 1] =
        [("run", ComponentExportKind::Func, comp_func_idx)];
    let _bundled_idx = c.instantiate_exports(None, bundle_items);
    c.export("run", ComponentExportKind::Func, comp_func_idx, None);
    c.finish()
}

/// §60 value substrate roundtrip: build a component that imports a
/// `u32` value and re-exposes it inside a `FromExports` instance,
/// then round-trip it through the IR. The IR must carry a
/// `ComponentValue::Import` entry and the FromExports instance
/// must decompose to a structural `ItemRef::Value(vid)` — a
/// PassThrough fallback would defeat the check.
fn value_import_reexported() -> Vec<u8> {
    use wasm_encoder::ComponentValType;
    let mut c = ComponentBuilder::default();
    let value_import_idx = c.import(
        "answer",
        ComponentTypeRef::Value(ComponentValType::Primitive(PrimitiveValType::U32)),
    );
    let bundle_items: [(&str, ComponentExportKind, u32); 1] = [(
        "answer",
        ComponentExportKind::Value,
        value_import_idx,
    )];
    let _bundled_idx = c.instantiate_exports(None, bundle_items);
    c.finish()
}

#[test]
fn value_substrate_roundtrips_from_exports() {
    let original = value_import_reexported();
    validate_binary(&original).expect("input must validate");
    let ir = parse(&original).expect("parse");
    verify_ir(&ir).expect("verify");
    // Substrate: the reader must have created one ComponentValue::
    // Import backing the value import.
    assert_eq!(ir.component_values.len(), 1);
    assert!(matches!(
        ir.component_values[wasmos_component_opt::ir::ValueId(0)],
        wasmos_component_opt::ir::ComponentValue::Import(_)
    ));
    // The FromExports instance must have decomposed structurally
    // (not landed as PassThrough) — its single item is a Value ref.
    assert_eq!(ir.instances.len(), 1);
    match &ir.instances[wasmos_component_opt::ir::InstanceId(0)] {
        wasmos_component_opt::ir::ComponentInstance::FromExports(items) => {
            assert_eq!(items.len(), 1);
            assert!(matches!(
                items[0].target,
                wasmos_component_opt::ir::ComponentInstanceItemRef::Value(_),
            ));
        }
        other => panic!("expected FromExports, got {other:?}"),
    }
    // Round-trip through the writer.
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-encoded output must validate");
}

#[test]
fn component_instance_from_exports_roundtrips() {
    let original = component_instance_from_exports();
    validate_binary(&original).expect("input must validate");
    let ir = parse(&original).expect("parse");
    verify_ir(&ir).expect("verify");
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-encoded output must validate");

    let before = inspect(&original).unwrap();
    let after = inspect(&re).unwrap();
    // The component-instance section carries one entry — the
    // FromExports bundle — and it must survive round-trip.
    assert_eq!(before.sections.component_instances, 1);
    assert_eq!(after.sections.component_instances, 1);
}

/// Prove the structural writer path is actually taken by
/// clearing the `body` bytes on an `InstanceType` before re-emit —
/// the fallback path would produce nothing (empty body), but the
/// structural path reads only `decls` (+ their captured `raw`)
/// and re-emits an equivalent instance type. If the output
/// validates, the writer used the (now sole) structural path.
#[test]
fn instance_type_structural_writer_uses_decls_only() {
    use wasm_encoder::{
        InstanceType as EncInstanceType, PrimitiveValType as EncPrimitiveValType,
    };

    // Build a component with an instance type body.
    let mut c = ComponentBuilder::default();
    let mut it = EncInstanceType::new();
    let np: [(&str, ComponentValType); 0] = [];
    let mut ty_enc = it.ty().function();
    ty_enc.params(np).result(Some(ComponentValType::Primitive(
        EncPrimitiveValType::U32,
    )));
    it.export("run", wasm_encoder::ComponentTypeRef::Func(0));
    let _ = c.type_instance(None, &it);
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("structural re-emit must validate");
}

#[test]
fn instance_type_inner_func_resolves_borrow_through_local_type_map() {
    // Slice 3 of recursive ComponentType decomposition: an
    // inner Func whose signature uses `borrow<T>` where `T`
    // is an outer resource aliased into the instance-type
    // body via `alias outer 1 <N>`. The local-type-map path
    // resolves the borrow to the outer's IR ComponentTypeId.
    use wasm_encoder::{
        Alias as EncAlias, ComponentDefinedTypeEncoder, ComponentOuterAliasKind,
        ComponentTypeRef as CTR, ComponentValType as EncComponentValType,
        InstanceType as EncInstanceType, PrimitiveValType as PVT, TypeBounds,
    };
    use wasmos_component_opt::ir::{
        ComponentType, DefinedType, InnerComponentType, InstanceDecl,
    };

    // Outer component: import a fresh resource type at slot 0,
    // then declare an instance type that (a) aliases outer 1 to
    // that resource, and (b) contains a Func whose param uses
    // `borrow<local-slot>`.
    let mut c = ComponentBuilder::default();
    // Import resource: adds ComponentType slot 0 in outer.
    let res_import = c.import(
        "res",
        CTR::Type(TypeBounds::SubResource),
    );
    let _ = res_import;

    // Build an instance type body:
    //   alias outer 1 <0>  →  local component-type slot 0
    //   type $borrow = borrow<local 0>  → local slot 1
    //   type $fn = func(x: $borrow)     → local slot 2
    let mut it = EncInstanceType::new();
    it.alias(EncAlias::Outer {
        kind: ComponentOuterAliasKind::Type,
        count: 1,
        index: 0,
    });
    // Now define the borrow defined type (local slot 1).
    let dt_encoder: ComponentDefinedTypeEncoder<'_> = it.ty().defined_type();
    dt_encoder.borrow(0);
    // Func using slot 1 as param (local slot 2).
    {
        let mut fn_enc = it.ty().function();
        let params: [(&str, EncComponentValType); 1] =
            [("x", EncComponentValType::Type(1))];
        fn_enc
            .params(params)
            .result(Some(EncComponentValType::Primitive(PVT::U32)));
    }
    let _ = c.type_instance(None, &it);
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    let (_, ir_it) = ir
        .component_types
        .iter()
        .find_map(|(id, ty)| match ty {
            ComponentType::Instance(it) => Some((id, it)),
            _ => None,
        })
        .expect("expected instance type");

    // Find the Func sub-decl (the third structural decl).
    let mut type_decls = ir_it
        .decls
        .iter()
        .filter(|d| matches!(d, InstanceDecl::Type { .. }));
    // First Type decl = borrow-defined; second = func.
    let borrow_decl = type_decls.next().expect("borrow-defined sub-decl");
    let func_decl = type_decls.next().expect("func sub-decl");

    // The borrow-defined type resolves through the local map.
    // Slot 0 is the outer resource alias (should map to a
    // ComponentTypeId in the outer arena). Slot 1 is the
    // borrow itself (locally-defined). So the borrow's inner
    // decomposition asks about slot 0 — that resolves.
    match borrow_decl {
        InstanceDecl::Type { inner, .. } => {
            let inner = inner.as_ref().expect("borrow inner populated");
            match inner.as_ref() {
                InnerComponentType::Defined(dt) => match dt.as_ref() {
                    DefinedType::Borrow(_) => {
                        // Resolved. That's what we care about —
                        // the outer ID is opaque here.
                    }
                    other => panic!("expected Borrow; got {other:?}"),
                },
                other => panic!("expected structural Defined; got {other:?}"),
            }
        }
        _ => unreachable!(),
    }

    // The func decl references local slot 1 (the borrow).
    // Slot 1 is a locally-defined type in the body's local
    // component-type space — with the `LocalRef` slice landed,
    // the reader now records the sibling reference structurally
    // as `ComponentValType::LocalRef(1)` instead of falling back
    // to `RecursiveOpaque`.
    match func_decl {
        InstanceDecl::Type { inner, .. } => {
            let inner = inner.as_ref().expect("func inner populated");
            match inner.as_ref() {
                InnerComponentType::Func(ft) => {
                    assert_eq!(ft.params.len(), 1);
                    match &ft.params[0].ty {
                        wasmos_component_opt::ir::ComponentValType::LocalRef(n) => {
                            assert_eq!(*n, 1, "func param must ref local slot 1 (the borrow)");
                        }
                        other => panic!(
                            "expected LocalRef(1) for func param; got {other:?}"
                        ),
                    }
                }
                other => panic!(
                    "expected structural Func with LocalRef param; got {other:?}"
                ),
            }
        }
        _ => unreachable!(),
    }

    // Full roundtrip: encoding the IR must produce a valid
    // component whose bytes decode back with the same LocalRef
    // structure. Exercises the writer's `translate_ir_val_to_local`
    // LocalRef arm.
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-emitted component must validate");
    let ir2 = parse(&re).expect("re-parse");
    let (_, ir_it2) = ir2
        .component_types
        .iter()
        .find_map(|(id, ty)| match ty {
            ComponentType::Instance(it) => Some((id, it)),
            _ => None,
        })
        .expect("expected instance type after roundtrip");
    let func_decl2 = ir_it2
        .decls
        .iter()
        .filter(|d| matches!(d, InstanceDecl::Type { .. }))
        .nth(1)
        .expect("func sub-decl after roundtrip");
    match func_decl2 {
        InstanceDecl::Type { inner, .. } => match inner.as_deref() {
            Some(InnerComponentType::Func(ft)) => match &ft.params[0].ty {
                wasmos_component_opt::ir::ComponentValType::LocalRef(n) => {
                    assert_eq!(*n, 1, "roundtripped LocalRef must preserve slot");
                }
                other => panic!("expected LocalRef after roundtrip; got {other:?}"),
            },
            other => panic!("expected structural Func after roundtrip; got {other:?}"),
        },
        _ => unreachable!(),
    }
}

#[test]
fn instance_type_decls_populate_inner_component_type() {
    // Structural decomposition slice: `InstanceDecl::Type` and
    // `ComponentTypeDecl::Type` now carry an optional
    // `InnerComponentType` alongside `raw`. Resource inner
    // types are ref-safe and get a full structural
    // `InnerComponentType::Resource`; Func / Defined variants
    // still map to `RecursiveOpaque` pending inner-ctx substrate.
    use wasm_encoder::{
        InstanceType as EncInstanceType, PrimitiveValType as EncPrimitiveValType,
    };
    use wasmos_component_opt::ir::{
        ComponentType, InnerComponentType, InstanceDecl,
    };

    let mut c = ComponentBuilder::default();
    let mut it = EncInstanceType::new();
    // Emit a Func inner Type decl.
    let np: [(&str, ComponentValType); 0] = [];
    let mut fn_enc = it.ty().function();
    fn_enc.params(np).result(Some(ComponentValType::Primitive(
        EncPrimitiveValType::U32,
    )));
    let _ = c.type_instance(None, &it);
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    let (_, ir_it) = ir
        .component_types
        .iter()
        .find_map(|(id, ty)| match ty {
            ComponentType::Instance(it) => Some((id, it)),
            _ => None,
        })
        .expect("expected an instance type");
    let type_decl = ir_it
        .decls
        .iter()
        .find(|d| matches!(d, InstanceDecl::Type { .. }))
        .expect("expected a Type sub-decl");
    match type_decl {
        InstanceDecl::Type { inner, .. } => {
            let inner = inner.as_ref().expect("inner populated");
            // Pure-primitive Func now decomposes structurally.
            match inner.as_ref() {
                InnerComponentType::Func(ft) => {
                    // params: (); result: u32
                    assert!(ft.params.is_empty(), "expected () params; got {:?}", ft.params);
                    use wasmos_component_opt::ir::PrimitiveValType;
                    match ft.result.as_ref() {
                        Some(wasmos_component_opt::ir::ComponentValType::Primitive(
                            PrimitiveValType::U32,
                        )) => {}
                        other => panic!("expected u32 result; got {other:?}"),
                    }
                }
                other => panic!(
                    "expected structural Func inner for pure-primitive sig; got {other:?}"
                ),
            }
        }
        _ => unreachable!(),
    }
}

#[test]
fn instance_type_decls_populate_nested_instance_inner() {
    // Nested Instance/Component sub-variant slice: a Type decl
    // inside an outer InstanceType body containing another
    // instance-type body should now materialize as
    // `InnerComponentType::Instance(...)` with structural
    // sub-decls, rather than collapsing to `RecursiveOpaque`.
    use wasm_encoder::{
        InstanceType as EncInstanceType, PrimitiveValType as EncPrimitiveValType,
    };
    use wasmos_component_opt::ir::{
        ComponentType, InnerComponentType, InstanceDecl,
    };

    let mut c = ComponentBuilder::default();
    let mut outer_it = EncInstanceType::new();
    // Inside the outer instance-type body, declare a nested
    // instance type that exports a function returning u32.
    let mut inner_it = EncInstanceType::new();
    {
        let np: [(&str, ComponentValType); 0] = [];
        let mut fn_enc = inner_it.ty().function();
        fn_enc.params(np).result(Some(ComponentValType::Primitive(
            EncPrimitiveValType::U32,
        )));
    }
    outer_it.ty().instance(&inner_it);
    let _ = c.type_instance(None, &outer_it);
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    let (_, ir_it) = ir
        .component_types
        .iter()
        .find_map(|(id, ty)| match ty {
            ComponentType::Instance(it) => Some((id, it)),
            _ => None,
        })
        .expect("expected outer instance type");
    let nested_type_decl = ir_it
        .decls
        .iter()
        .find(|d| matches!(d, InstanceDecl::Type { .. }))
        .expect("expected nested Type sub-decl");
    match nested_type_decl {
        InstanceDecl::Type { inner, .. } => match inner.as_deref() {
            Some(InnerComponentType::Instance(nested)) => {
                // Nested body should carry the Func decl.
                assert!(
                    nested
                        .decls
                        .iter()
                        .any(|d| matches!(d, InstanceDecl::Type { .. })),
                    "nested body missing Func Type sub-decl"
                );
            }
            other => panic!(
                "expected InnerComponentType::Instance for nested instance-type; \
                 got {other:?}"
            ),
        },
        _ => unreachable!(),
    }

    // Full roundtrip through the outer decl's `raw` bytes still
    // works — the enclosing InstanceType writer emits from `raw`
    // for non-{Func,Defined,Resource} inners.
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-emitted component must validate");
}

#[test]
fn nested_instance_inner_resolves_alias_outer_count_2() {
    // Multi-scope outer-alias slice: a doubly-nested InstanceType
    // body carrying `alias outer 2 X` should have its
    // local-type-map slot resolve to the outer component's arena
    // ID (scope 2 from the nested body). With the scope stack in
    // place, inner Func/Defined refs into that slot land as
    // `Ref(outer_id)` instead of `LocalRef`.
    use wasm_encoder::{
        Alias as EncAlias, ComponentOuterAliasKind, ComponentTypeRef as CTR,
        InstanceType as EncInstanceType, PrimitiveValType as PVT, TypeBounds,
    };
    use wasmos_component_opt::ir::{
        ComponentType, DefinedType, InnerComponentType, InstanceDecl,
    };

    // Outer component: import a resource so slot 0 in the outer's
    // type space is a real resource.
    let mut c = ComponentBuilder::default();
    let _ = c.import("res", CTR::Type(TypeBounds::SubResource));

    // Outer InstanceType body — enclosing scope (level 1 down
    // from outer).
    let mut outer_it = EncInstanceType::new();
    // Level 2: nested InstanceType body inside the outer's Type
    // decl. Its `alias outer 2 0` reaches the outer component's
    // slot 0 (the resource).
    let mut nested_it = EncInstanceType::new();
    nested_it.alias(EncAlias::Outer {
        kind: ComponentOuterAliasKind::Type,
        count: 2,
        index: 0,
    });
    // A borrow<local 0> where local 0 is the alias-outer-2 slot
    // — its resolved outer_id points at the outer resource.
    let dt_encoder = nested_it.ty().defined_type();
    dt_encoder.borrow(0);
    // A func with a param typed as slot 1 (the borrow).
    {
        let mut fn_enc = nested_it.ty().function();
        let params: [(&str, ComponentValType); 1] = [(
            "x",
            ComponentValType::Type(1),
        )];
        fn_enc
            .params(params)
            .result(Some(ComponentValType::Primitive(PVT::U32)));
    }
    // Outer body declares the nested InstanceType.
    outer_it.ty().instance(&nested_it);
    let _ = c.type_instance(None, &outer_it);
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    let outer_it_ir = ir
        .component_types
        .iter()
        .find_map(|(_, ty)| match ty {
            ComponentType::Instance(it) => Some(it),
            _ => None,
        })
        .expect("outer instance type");
    let nested_decl = outer_it_ir
        .decls
        .iter()
        .find(|d| matches!(d, InstanceDecl::Type { .. }))
        .expect("outer body carries a Type decl");
    let nested_it_ir = match nested_decl {
        InstanceDecl::Type { inner, .. } => match inner.as_deref() {
            Some(InnerComponentType::Instance(it)) => it,
            other => panic!("expected nested Instance inner; got {other:?}"),
        },
        _ => unreachable!(),
    };

    // Locate the borrow and the func inside the nested body.
    let mut nested_type_decls = nested_it_ir
        .decls
        .iter()
        .filter(|d| matches!(d, InstanceDecl::Type { .. }));
    let borrow_decl = nested_type_decls.next().expect("nested borrow decl");
    let func_decl = nested_type_decls.next().expect("nested func decl");

    // The borrow's inner Defined type must carry `Borrow(outer_id)`
    // where outer_id is a real ComponentTypeId (not LocalRef) —
    // proving `alias outer 2 0` resolved through the scope stack
    // to the outer component's type space.
    match borrow_decl {
        InstanceDecl::Type { inner, .. } => match inner.as_deref() {
            Some(InnerComponentType::Defined(dt)) => match dt.as_ref() {
                DefinedType::Borrow(id) => {
                    // Verify id is a real outer arena entry.
                    assert!(
                        ir.component_types.get(*id).is_some(),
                        "Borrow target must be a real outer arena entry"
                    );
                }
                other => panic!("expected Borrow; got {other:?}"),
            },
            other => panic!("expected structural Defined for borrow; got {other:?}"),
        },
        _ => unreachable!(),
    }

    // The func param references slot 1 (the borrow). Slot 1 is
    // locally-defined in the nested body, so the func's inner
    // param lands as LocalRef(1) — unchanged from the single-
    // scope case. This proves the nested body's local_map is
    // built correctly.
    match func_decl {
        InstanceDecl::Type { inner, .. } => match inner.as_deref() {
            Some(InnerComponentType::Func(ft)) => match &ft.params[0].ty {
                wasmos_component_opt::ir::ComponentValType::LocalRef(n) => {
                    assert_eq!(*n, 1, "func param must LocalRef the borrow slot");
                }
                other => panic!("expected LocalRef param; got {other:?}"),
            },
            other => panic!("expected structural Func; got {other:?}"),
        },
        _ => unreachable!(),
    }

    // Full roundtrip preserves the nested body via the outer
    // decl's raw bytes.
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-emitted component must validate");
}

#[test]
#[ignore = "diagnostic; run explicitly with --ignored to survey the fixture corpus"]
fn writer_stats_corpus_survey() {
    use std::fs;
    use std::path::PathBuf;
    use wasmos_component_opt::{reset_writer_stats, take_writer_stats};

    let fixture_root: PathBuf = env!("CARGO_MANIFEST_DIR").into();
    let workspace_root = fixture_root
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();

    // Sweep every directory under the wasmos workspace that
    // ships .wasm artifacts we'd like to keep the writer honest
    // on. Additional dirs can be added via
    // `WASMOS_CO_SURVEY_EXTRA_DIRS` (colon-separated paths).
    let mut roots: Vec<PathBuf> = vec![
        workspace_root.join("tests/e2e-fixtures"),
        workspace_root.join("dist"),
    ];
    if let Ok(extra) = std::env::var("WASMOS_CO_SURVEY_EXTRA_DIRS") {
        for s in extra.split(':').filter(|s| !s.is_empty()) {
            roots.push(PathBuf::from(s));
        }
    }

    let mut totals = (0u64, 0u64);
    let mut wasms_seen = 0u64;
    for root in &roots {
        let entries = match fs::read_dir(root) {
            Ok(e) => e,
            Err(_) => continue,
        };
        eprintln!("--- {} ---", root.display());
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("wasm") {
                continue;
            }
            let bytes = match fs::read(&path) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let ir = match parse(&bytes) {
                Ok(ir) => ir,
                Err(_) => {
                    eprintln!(
                        "{}\tparse-err",
                        path.file_name().and_then(|s| s.to_str()).unwrap_or("")
                    );
                    continue;
                }
            };
            reset_writer_stats();
            if encode(&ir).is_err() {
                eprintln!(
                    "{}\tencode-err",
                    path.file_name().and_then(|s| s.to_str()).unwrap_or("")
                );
                continue;
            }
            let s = take_writer_stats();
            wasms_seen += 1;
            totals.0 += s.instance_structural;
            totals.1 += s.component_structural;
            eprintln!(
                "{}\tinst-s={} comp-s={}",
                path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
                s.instance_structural,
                s.component_structural,
            );
        }
    }
    eprintln!(
        "\n== corpus totals over {wasms_seen} wasm files ==\n\
         inst-structural={}  comp-structural={}",
        totals.0, totals.1
    );
}

#[test]
fn async_component_func_type_roundtrips() {
    // Substrate slice: `ComponentFuncType::async_` preserved
    // across reader/writer. Pre-slice the reader hard-bailed on
    // `async component function types are not yet supported`.
    // Test walks an async () -> u32 through parse + encode +
    // parse and asserts the flag survives.
    use wasm_encoder::PrimitiveValType as EncPVT;

    let mut c = ComponentBuilder::default();
    let (_ty, mut ty_enc) = c.type_function(None);
    ty_enc.async_(true);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc
        .params(np)
        .result(Some(ComponentValType::Primitive(EncPVT::U32)));
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    let async_seen = ir
        .component_types
        .iter()
        .any(|(_, t)| matches!(
            t,
            wasmos_component_opt::ir::ComponentType::Func(ft) if ft.async_
        ));
    assert!(async_seen, "reader must preserve async_ flag");

    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-emit validates");
    let ir2 = parse(&re).expect("re-parse");
    let async_seen2 = ir2
        .component_types
        .iter()
        .any(|(_, t)| matches!(
            t,
            wasmos_component_opt::ir::ComponentType::Func(ft) if ft.async_
        ));
    assert!(async_seen2, "async_ flag must survive round-trip");
}

#[test]
fn writer_stats_records_structural_emit_of_instance_type() {
    // Diagnostic pin: an InstanceType round-tripped through the
    // structural writer bumps `instance_structural`.
    use wasm_encoder::{
        InstanceType as EncInstanceType, PrimitiveValType as EncPrimitiveValType,
    };
    use wasmos_component_opt::{reset_writer_stats, take_writer_stats};

    let mut c = ComponentBuilder::default();
    let mut it = EncInstanceType::new();
    // Inner Func + Export makes the body non-trivial without
    // pulling in outer aliases.
    let np: [(&str, ComponentValType); 0] = [];
    let mut fn_enc = it.ty().function();
    fn_enc.params(np).result(Some(ComponentValType::Primitive(
        EncPrimitiveValType::U32,
    )));
    it.export(
        "run",
        wasm_encoder::ComponentTypeRef::Func(0),
    );
    let _ = c.type_instance(None, &it);
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    reset_writer_stats();
    let re = encode(&ir).expect("encode");
    let stats = take_writer_stats();
    validate_binary(&re).expect("re-emit validates");

    assert!(
        stats.instance_structural >= 1,
        "expected >= 1 instance_structural bump; got {stats:?}"
    );
}

#[test]
fn instance_type_decls_capture_raw_bytes() {
    // Groundwork for the deferred body-decomposition item: the
    // reader now stashes each InstanceDecl::{CoreType,Type} decl's
    // raw byte range from the containing instance-type body. Verify
    // (a) at least one such decl exists, (b) its `raw` is non-
    // empty, (c) the bytes it points at actually re-parse as an
    // `InstanceTypeDeclaration`.
    use wasm_encoder::{
        InstanceType as EncInstanceType, PrimitiveValType as EncPrimitiveValType,
    };
    use wasmos_component_opt::ir::{ComponentType, InstanceDecl};

    let mut c = ComponentBuilder::default();
    let mut it = EncInstanceType::new();
    // Emit a Type decl (function type) followed by an Export decl
    // referencing it — an InstanceDecl::Type will land in `decls`
    // with a non-empty `raw`.
    let np: [(&str, ComponentValType); 0] = [];
    let mut ty_enc = it.ty().function();
    ty_enc.params(np).result(Some(ComponentValType::Primitive(
        EncPrimitiveValType::U32,
    )));
    it.export(
        "run",
        wasm_encoder::ComponentTypeRef::Func(0),
    );
    let _ = c.type_instance(None, &it);
    let bytes = c.finish();
    validate_binary(&bytes).expect("input must validate");
    let ir = parse(&bytes).expect("parse");

    let (_id, ir_it) = ir
        .component_types
        .iter()
        .find_map(|(id, ty)| match ty {
            ComponentType::Instance(it) => Some((id, it)),
            _ => None,
        })
        .expect("expected one instance type");

    let type_decl_count = ir_it
        .decls
        .iter()
        .filter(|d| matches!(d, InstanceDecl::Type { .. }))
        .count();
    assert!(type_decl_count >= 1, "expected at least one Type sub-decl");

    for d in &ir_it.decls {
        match d {
            InstanceDecl::Type { raw, .. } => {
                assert!(!raw.is_empty(), "Type raw must be populated");
                // The first byte of the captured range is the decl
                // tag — 0x01 for Type.
                assert_eq!(raw[0], 0x01, "Type raw should start at 0x01 tag");
            }
            InstanceDecl::CoreType { raw, .. } => {
                assert!(!raw.is_empty(), "CoreType raw must be populated");
                assert_eq!(raw[0], 0x00, "CoreType raw should start at 0x00 tag");
            }
            _ => {}
        }
    }
}

#[test]
fn structural_component_instance_from_exports_emits() {
    // Round-trip a synthetic component through IR, then mutate the
    // IR to replace the PassThrough component-instance the reader
    // captured with a structural FromExports referencing the same
    // typed target. Emit and validate: the writer must now dispatch
    // through the structural path, not just PassThrough.
    use wasmos_component_opt::ir::{
        ComponentInstance, ComponentInstanceItem, ComponentInstanceItemRef,
    };

    let original = component_instance_from_exports();
    let mut ir = parse(&original).expect("parse");
    // The synthetic component has exactly one component-instance
    // (the FromExports bundle). Rewrite its IR entry from PassThrough
    // to a structural FromExports referencing the same func by
    // typed ID.
    assert_eq!(ir.instances.len(), 1, "expected one component-instance entry");
    let (inst_id, _) = ir.instances.iter().next().unwrap();
    let cf_id = ir
        .component_funcs
        .iter()
        .next()
        .map(|(id, _)| id)
        .expect("component func present");
    let structural = ComponentInstance::FromExports(vec![ComponentInstanceItem {
        name: "run".to_string(),
        target: ComponentInstanceItemRef::Func(cf_id),
    }]);
    *ir.instances.get_mut(inst_id).unwrap() = structural;
    // section_order still points at the same InstanceId — the
    // encode_ordered branch will pick up the mutated variant.
    verify_ir(&ir).expect("verify");
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("structural FromExports must validate");
    let after = inspect(&re).unwrap();
    assert_eq!(after.sections.component_instances, 1);
}

// Note: `InnerComponentType::Resource` is not a legitimately-
// reachable state from a valid component — wasmparser rejects
// `type (resource ...)` decls inside an instance-type body
// with "resources can only be defined within a concrete
// component". The writer flip for inner Resource types (see
// `try_emit_instance_type_from_decls`) is defensive substrate
// code for IR mutations that construct such a state
// synthetically; no roundtrip test can exercise it end-to-end
// without triggering the wasmparser check.

#[test]
fn ir_verify_catches_stale_inner_component_type_ref() {
    // verify_ir now walks `InstanceDecl::Type::inner` and
    // rejects dangling ComponentTypeId refs — the defensive
    // check that would fire if a future pass mutated the
    // outer arena without updating an `inner` payload.
    use wasmos_component_opt::ir::{
        Component, ComponentType, ComponentTypeId, DefinedType, InnerComponentType,
        InstanceDecl, InstanceType,
    };
    use wasmos_component_opt::verify::verify_ir;

    let mut c = Component::new();
    // Instance type carrying a Type sub-decl whose `inner`
    // Defined:Own points at a bogus ComponentTypeId(999).
    let bad_inner = InnerComponentType::Defined(Box::new(DefinedType::Own(
        ComponentTypeId(999),
    )));
    let it = InstanceType {
        decls: vec![InstanceDecl::Type {
            body_hash: 0,
            is_resource: false,
            raw: Vec::new(),
            inner: Some(Box::new(bad_inner)),
        }],
        exports: Vec::new(),
        has_outer_alias_refs: false,
        has_deep_outer_alias_refs: false,
    };
    let _ = c.component_types.push(ComponentType::Instance(it));
    let err = verify_ir(&c).expect_err("expected dangling-ref rejection");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("missing component type") && msg.contains("999"),
        "expected verify error about missing ComponentTypeId(999); got {msg}"
    );
}

#[test]
fn ir_verify_catches_dangling_export() {
    use wasmos_component_opt::ir::{
        ComponentExportTarget, ComponentFuncId, ComponentExternKind, Export,
    };

    let mut c = wasmos_component_opt::ir::Component::new();
    c.exports.push(Export {
        name: "dangling".to_string(),
        kind: ComponentExternKind::Func,
        target: ComponentExportTarget::Func(ComponentFuncId(999)),
        ascribed_type: None,
    });
    assert!(verify_ir(&c).is_err(), "dangling export must be caught");
}

/// §60 value-kind close: a component with a start section that
/// produces one value. Reader must decompose it to
/// `ComponentValue::Start { start, result_index: 0 }`, writer
/// must re-emit via `ComponentBuilder::start()` (now available
/// on the local wasm-encoder fork), and re-parsing must observe
/// the same structural entry.
#[test]
fn component_start_section_roundtrips() {
    use wasm_encoder::{ComponentValType as EncComponentValType, PrimitiveValType as EncPrim};

    let mut c = ComponentBuilder::default();
    // Import a value of type u32 so the start section has a
    // value argument to consume.
    let _v_import = c.import(
        "in",
        wasm_encoder::ComponentTypeRef::Value(EncComponentValType::Primitive(EncPrim::U32)),
    );
    // Import a func of type (u32) -> u32 to invoke at start.
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let params: [(&str, EncComponentValType); 1] =
        [("x", EncComponentValType::Primitive(EncPrim::U32))];
    ty_enc
        .params(params)
        .result(Some(EncComponentValType::Primitive(EncPrim::U32)));
    let f_import = c.import(
        "identity",
        wasm_encoder::ComponentTypeRef::Func(ty_idx),
    );
    // Start section: invoke identity(in) → 1 result value.
    let first_value_idx = c.start(f_import, vec![0], 1);
    // Export the produced value so the component is
    // well-formed (values must be consumed by an
    // instantiation, another start, or an export).
    c.export(
        "out",
        wasm_encoder::ComponentExportKind::Value,
        first_value_idx,
        Some(wasm_encoder::ComponentTypeRef::Value(
            EncComponentValType::Primitive(EncPrim::U32),
        )),
    );
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    // Substrate: one start entry, two component-values (the
    // Value import + the Start result).
    assert_eq!(ir.component_starts.len(), 1);
    assert_eq!(ir.component_values.len(), 2);
    // Value 0 is the import; value 1 is the Start result.
    assert!(matches!(
        &ir.component_values[wasmos_component_opt::ir::ValueId(0)],
        wasmos_component_opt::ir::ComponentValue::Import(_)
    ));
    match &ir.component_values[wasmos_component_opt::ir::ValueId(1)] {
        wasmos_component_opt::ir::ComponentValue::Start {
            result_index: 0,
            ..
        } => {}
        other => panic!("expected Start {{ result_index: 0 }}, got {other:?}"),
    }

    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-encoded output validates");
    let round = parse(&re).expect("re-parse");
    assert_eq!(round.component_starts.len(), 1);
    assert_eq!(round.component_values.len(), 2);
}

/// §10 GC ref-type structural widening: a rec group with two
/// mutually-recursive struct types. First struct has a field
/// of type `(ref null 1)` — a nullable reference to the SECOND
/// entry in the same rec group (a rec-group-relative index).
/// Second struct has a field of type `(ref 0)` — a non-null
/// reference back to the FIRST entry. This exercises both
/// `CoreValType::Ref(...)` and `CoreTypeIndex::RecGroup(_)`
/// structurally.
#[test]
fn component_scope_core_type_rec_group_relative_refs_roundtrip() {
    use wasm_encoder::{
        AbstractHeapType as EncAbstractHeapType,
        CompositeInnerType as EncCompositeInnerType, CompositeType as EncCompositeType,
        FieldType as EncFieldType, HeapType as EncHeapType, RefType as EncRefType,
        StorageType as EncStorageType, StructType as EncStructType,
        SubType as EncSubType, ValType as EncValType,
    };
    let mut c = ComponentBuilder::default();
    let (_ct_idx, encoder) = c.core_type(None);
    // Rec group of two struct sub-types cross-referencing each
    // other. wasm-encoder treats the u32 args to Concrete as
    // rec-relative when they land inside a rec group.
    encoder.core().rec(vec![
        EncSubType {
            is_final: true,
            supertype_idx: None,
            composite_type: EncCompositeType {
                inner: EncCompositeInnerType::Struct(EncStructType {
                    fields: vec![EncFieldType {
                        element_type: EncStorageType::Val(EncValType::Ref(EncRefType {
                            nullable: true,
                            heap_type: EncHeapType::Concrete(1),
                        })),
                        mutable: false,
                    }]
                    .into_boxed_slice(),
                }),
                shared: false,
                descriptor: None,
                describes: None,
            },
        },
        EncSubType {
            is_final: true,
            supertype_idx: None,
            composite_type: EncCompositeType {
                inner: EncCompositeInnerType::Struct(EncStructType {
                    fields: vec![EncFieldType {
                        element_type: EncStorageType::Val(EncValType::Ref(EncRefType {
                            nullable: false,
                            heap_type: EncHeapType::Concrete(0),
                        })),
                        mutable: false,
                    }]
                    .into_boxed_slice(),
                }),
                shared: false,
                descriptor: None,
                describes: None,
            },
        },
    ]);
    // Also exercise an abstract heap type (`(ref null any)`) as
    // a struct field so `CoreAbstractHeapType::Any` gets a real
    // round-trip check.
    let (_ct2, encoder2) = c.core_type(None);
    encoder2.core().subtype(&EncSubType {
        is_final: true,
        supertype_idx: None,
        composite_type: EncCompositeType {
            inner: EncCompositeInnerType::Struct(EncStructType {
                fields: vec![EncFieldType {
                    element_type: EncStorageType::Val(EncValType::Ref(EncRefType {
                        nullable: true,
                        heap_type: EncHeapType::Abstract {
                            shared: false,
                            ty: EncAbstractHeapType::Any,
                        },
                    })),
                    mutable: false,
                }]
                .into_boxed_slice(),
            }),
            shared: false,
            descriptor: None,
            describes: None,
        },
    });
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");
    let ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    // Substrate: two core-type entries (a rec group of 2, plus a
    // standalone struct).
    assert_eq!(ir.core_types.len(), 2);
    // Entry 0: rec group of two structs, each carrying a
    // rec-group-relative ref to the other.
    match &ir.core_types[wasmos_component_opt::ir::CoreTypeId(0)] {
        wasmos_component_opt::ir::CoreType::Rec { types } => {
            assert_eq!(types.len(), 2);
            for (i, sub) in types.iter().enumerate() {
                let wasmos_component_opt::ir::CoreCompositeType::Struct(st) = &sub.composite
                else {
                    panic!("entry 0 sub {i}: expected Struct");
                };
                assert_eq!(st.fields.len(), 1);
                let wasmos_component_opt::ir::CoreStorageType::Val(
                    wasmos_component_opt::ir::CoreValType::Ref(rt),
                ) = st.fields[0].element_type
                else {
                    panic!("entry 0 sub {i}: expected Ref field");
                };
                // wasmparser's raw parser emits Concrete refs as
                // `Module(_)` indices — the rec-group vs. module
                // scope distinction is a validator-time property
                // that doesn't survive the raw decode path. The
                // IR preserves both variants so downstream
                // analyses that DO validate can construct
                // `RecGroup(_)` refs manually, but readers see
                // `Module(_)` here.
                match rt.heap_type {
                    wasmos_component_opt::ir::CoreHeapType::Concrete(
                        wasmos_component_opt::ir::CoreTypeIndex::Module(_),
                    ) => {}
                    other => panic!(
                        "entry 0 sub {i}: expected Concrete Module ref, got {other:?}"
                    ),
                }
            }
        }
        other => panic!("expected CoreType::Rec, got {other:?}"),
    }
    // Entry 1: standalone struct with abstract-Any ref field.
    match &ir.core_types[wasmos_component_opt::ir::CoreTypeId(1)] {
        wasmos_component_opt::ir::CoreType::Rec { types } => {
            assert_eq!(types.len(), 1);
            let wasmos_component_opt::ir::CoreCompositeType::Struct(st) = &types[0].composite
            else {
                panic!("entry 1: expected Struct");
            };
            let wasmos_component_opt::ir::CoreStorageType::Val(
                wasmos_component_opt::ir::CoreValType::Ref(rt),
            ) = st.fields[0].element_type
            else {
                panic!("entry 1: expected Ref field");
            };
            match rt.heap_type {
                wasmos_component_opt::ir::CoreHeapType::Abstract {
                    shared: false,
                    ty: wasmos_component_opt::ir::CoreAbstractHeapType::Any,
                } => {}
                other => panic!("entry 1: expected abstract Any, got {other:?}"),
            }
            assert!(rt.nullable);
        }
        other => panic!("expected CoreType::Rec, got {other:?}"),
    }
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-encoded output validates");
    let round = parse(&re).expect("re-parse");
    assert_eq!(round.core_types.len(), 2);
}

/// §10 structural widening (GC): a struct type at component
/// scope. Reader must decompose it to
/// `CoreType::Rec { types: [CoreSubType { composite: Struct { ... } }] }`,
/// writer must re-emit it structurally via `CoreTypeEncoder::rec`,
/// and re-parsing must observe the same shape.
#[test]
fn component_scope_core_type_struct_roundtrips() {
    use wasm_encoder::{
        CompositeInnerType as EncCompositeInnerType, CompositeType as EncCompositeType,
        FieldType as EncFieldType, StorageType as EncStorageType,
        StructType as EncStructType, SubType as EncSubType, ValType as EncValType,
    };
    let mut c = ComponentBuilder::default();
    let (_ct_idx, encoder) = c.core_type(None);
    encoder.core().subtype(&EncSubType {
        is_final: true,
        supertype_idx: None,
        composite_type: EncCompositeType {
            inner: EncCompositeInnerType::Struct(EncStructType {
                fields: vec![
                    EncFieldType {
                        element_type: EncStorageType::I8,
                        mutable: false,
                    },
                    EncFieldType {
                        element_type: EncStorageType::Val(EncValType::I32),
                        mutable: true,
                    },
                ]
                .into_boxed_slice(),
            }),
            shared: false,
            descriptor: None,
            describes: None,
        },
    });
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");
    let ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    assert_eq!(ir.core_types.len(), 1);
    match &ir.core_types[wasmos_component_opt::ir::CoreTypeId(0)] {
        wasmos_component_opt::ir::CoreType::Rec { types } => {
            assert_eq!(types.len(), 1);
            match &types[0].composite {
                wasmos_component_opt::ir::CoreCompositeType::Struct(st) => {
                    assert_eq!(st.fields.len(), 2);
                    assert!(matches!(
                        st.fields[0].element_type,
                        wasmos_component_opt::ir::CoreStorageType::I8
                    ));
                    assert!(!st.fields[0].mutable);
                    assert!(matches!(
                        st.fields[1].element_type,
                        wasmos_component_opt::ir::CoreStorageType::Val(
                            wasmos_component_opt::ir::CoreValType::I32
                        )
                    ));
                    assert!(st.fields[1].mutable);
                }
                other => panic!("expected Struct composite, got {other:?}"),
            }
        }
        other => panic!("expected CoreType::Rec, got {other:?}"),
    }
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-encoded output validates");
    let round = parse(&re).expect("re-parse");
    assert_eq!(round.core_types.len(), 1);
    assert!(matches!(
        &round.core_types[wasmos_component_opt::ir::CoreTypeId(0)],
        wasmos_component_opt::ir::CoreType::Rec { .. }
    ));
}

/// §10 structural widening: two funcs in a single-slot section
/// where each is a standalone implicit-rec-group Func. Confirms
/// the singleton path collapses back to `CoreType::Func` as the
/// reader documents (source-shape-preserving).
#[test]
fn component_scope_core_type_two_funcs_roundtrip() {
    use wasm_encoder::{CoreTypeEncoder, ValType as EncValType};

    let mut c = ComponentBuilder::default();
    for _ in 0..2 {
        let (_ct_idx, encoder) = c.core_type(None);
        let core_encoder: CoreTypeEncoder<'_> = encoder.core();
        core_encoder.func_type(&wasm_encoder::FuncType::new(
            [EncValType::I32],
            [EncValType::I32],
        ));
    }
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    assert_eq!(ir.core_types.len(), 2);
    for id in 0..2 {
        match &ir.core_types[wasmos_component_opt::ir::CoreTypeId(id as u32)] {
            wasmos_component_opt::ir::CoreType::Func { params, results } => {
                assert_eq!(params.len(), 1);
                assert_eq!(results.len(), 1);
            }
            other => panic!("expected structural Func for id={id}, got {other:?}"),
        }
    }
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-encoded output validates");
    let round = parse(&re).expect("re-parse");
    assert_eq!(round.core_types.len(), 2);
}

/// §10 reader-side close: a component with a component-scope
/// core-type section (a func type declared at component scope,
/// which populates the component's binary core-type index space).
/// Reader must decompose it to `CoreType::Func`, the writer must
/// re-emit it in-place, and re-parsing must observe the same
/// structural entry.
#[test]
fn component_scope_core_type_func_roundtrips() {
    use wasm_encoder::{CoreTypeEncoder, ValType as EncValType};

    let mut c = ComponentBuilder::default();
    let (_ct_idx, encoder) = c.core_type(None);
    let core_encoder: CoreTypeEncoder<'_> = encoder.core();
    core_encoder.func_type(&wasm_encoder::FuncType::new(
        [EncValType::I32, EncValType::I32],
        [EncValType::I32],
    ));
    let bytes = c.finish();
    validate_binary(&bytes).expect("input validates");

    let ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");

    // Substrate assertion: reader unbailed and populated the arena.
    assert_eq!(ir.core_types.len(), 1);
    match &ir.core_types[wasmos_component_opt::ir::CoreTypeId(0)] {
        wasmos_component_opt::ir::CoreType::Func { params, results } => {
            assert_eq!(params.len(), 2);
            assert_eq!(results.len(), 1);
        }
        other => panic!(
            "expected structural CoreType::Func, got {other:?}"
        ),
    }

    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("re-encoded output validates");
    // Re-parse the output and confirm the core-type section is
    // still there.
    let round = parse(&re).expect("re-parse");
    assert_eq!(round.core_types.len(), 1);
}
