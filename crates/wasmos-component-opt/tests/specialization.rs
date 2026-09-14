//! Tests for retain-exports specialization, custom-section
//! preservation/stripping, and capability analysis.

use std::collections::HashSet;

use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentValType,
    ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg, TypeSection,
};
use wasmos_component_opt::ir::{ArenaId, Component, CustomSection};
use wasmos_component_opt::passes::{
    DeadEntityElimination, NarrowInstanceExports, Pass, PassContext, Pipeline, RetainExports,
    RetainImports, StripCustom, StripCustomConfig, UnusedImportElimination,
};
use wasmos_component_opt::verify::verify_ir;
use wasmos_component_opt::{encode, parse, validate_binary};

fn tiny_core_module_run() -> Vec<u8> {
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
}

fn two_export_component() -> Vec<u8> {
    // Two exports: "keep" and "drop", both backed by lifts of the
    // same core func alias. After retain-export "keep" + DCE, only
    // "keep" survives.
    let core_bytes = tiny_core_module_run();
    let mut c = ComponentBuilder::default();
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let inst = c.core_instantiate(None, mod_idx, no_args);
    let cf = c.core_alias_export(None, inst, "run", ExportKind::Func);
    let (ty, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(None);
    let no_options: [CanonicalOption; 0] = [];
    let f1 = c.lift_func(None, cf, ty, no_options.clone());
    let f2 = c.lift_func(None, cf, ty, no_options);
    c.export("keep", ComponentExportKind::Func, f1, None);
    c.export("drop", ComponentExportKind::Func, f2, None);
    c.finish()
}

fn two_import_component() -> Vec<u8> {
    // Two `() -> ()` imports sharing one component-func type: `keep-import`
    // and `drop-import`. Nothing exports them, so they're candidates for
    // both `unused-imports` and `retain-imports`.
    let mut c = ComponentBuilder::default();
    let (ty, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(None);
    c.import("keep-import", wasm_encoder::ComponentTypeRef::Func(ty));
    c.import("drop-import", wasm_encoder::ComponentTypeRef::Func(ty));
    c.finish()
}

#[test]
fn retain_imports_drops_unlisted() {
    let bytes = two_import_component();
    validate_binary(&bytes).expect("valid input");
    let mut ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    assert_eq!(ir.imports.len(), 2);
    assert_eq!(ir.component_funcs.len(), 2);

    let mut p = Pipeline::new();
    let mut keep = HashSet::new();
    keep.insert("keep-import".to_string());
    p.add(RetainImports { keep });

    let mut ctx = PassContext::default();
    p.run_fixed_point(&mut ir, &mut ctx, 8).unwrap();

    // Retain-imports itself only touches the imports arena; DCE /
    // unused-imports downstream reclaim the ComponentFunc::Import
    // shells.
    assert_eq!(ir.imports.len(), 1);
    assert_eq!(
        ir.imports[wasmos_component_opt::ir::ImportId(0)].name,
        "keep-import"
    );

    let out = encode(&ir).expect("encode");
    validate_binary(&out).expect("valid output");
}

#[test]
fn retain_imports_reach_through_prefix_keeps_named_instance() {
    // Prefix reach-through: `"wasi:cli/env@0.2.0#get-environment"`
    // in the retain list keeps `"wasi:cli/env@0.2.0"` alive too.
    // Uses a single-import fixture (the ComponentBuilder doesn't
    // model interface-shaped imports in this smoke), but exercises
    // the `#`-prefix rule directly.
    let bytes = two_import_component();
    let mut ir = parse(&bytes).expect("parse");
    let mut p = Pipeline::new();
    let mut keep = HashSet::new();
    // Reach-through: the entry names an item INSIDE `keep-import`.
    keep.insert("keep-import#some-inner-item".to_string());
    p.add(RetainImports { keep });
    let mut ctx = PassContext::default();
    p.run_fixed_point(&mut ir, &mut ctx, 4).unwrap();
    assert_eq!(ir.imports.len(), 1);
    assert_eq!(
        ir.imports[wasmos_component_opt::ir::ImportId(0)].name,
        "keep-import"
    );
}

#[test]
fn narrow_instance_exports_drops_unlisted_inner_exports() {
    // Build a component carrying one Export whose ascribed_type
    // points at a structural Instance type with three inner
    // `Export` decls. Narrowing should drop the two unlisted ones.
    use wasmos_component_opt::ir::{
        ComponentExportTarget, ComponentExternKind, ComponentType, ComponentTypeRef, Export,
        ExportId, InstanceDecl, InstanceExportDecl, InstanceType,
    };
    let mut c = Component::new();
    let ct = c
        .component_types
        .push(ComponentType::Instance(InstanceType {
            decls: vec![
                InstanceDecl::Export {
                    name: "keep-me".to_string(),
                    kind: ComponentExternKind::Func,
                    local_target: 0,
                    type_bounds_sub_resource: false,
                },
                InstanceDecl::Export {
                    name: "drop-me".to_string(),
                    kind: ComponentExternKind::Func,
                    local_target: 0,
                    type_bounds_sub_resource: false,
                },
                InstanceDecl::Export {
                    name: "drop-me-too".to_string(),
                    kind: ComponentExternKind::Func,
                    local_target: 0,
                    type_bounds_sub_resource: false,
                },
            ],
            exports: vec![
                InstanceExportDecl {
                    name: "keep-me".to_string(),
                    kind: ComponentExternKind::Func,
                },
                InstanceExportDecl {
                    name: "drop-me".to_string(),
                    kind: ComponentExternKind::Func,
                },
                InstanceExportDecl {
                    name: "drop-me-too".to_string(),
                    kind: ComponentExternKind::Func,
                },
            ],
            has_outer_alias_refs: false,
            has_deep_outer_alias_refs: false,
        }));
    c.exports.push(Export {
        name: "wasi:cli/env@0.2.0".to_string(),
        kind: ComponentExternKind::Instance,
        target: ComponentExportTarget::Raw {
            kind: ComponentExternKind::Instance,
            index: 0,
        },
        ascribed_type: Some(ComponentTypeRef::Instance(ct)),
    });

    let mut narrow = NarrowInstanceExports::from_retain_list(["wasi:cli/env@0.2.0#keep-me"]);
    let mut ctx = PassContext::default();
    let res = narrow.run(&mut c, &mut ctx).unwrap();
    assert!(res.changed);
    assert!(res.stats.removed_entities > 0);

    let ComponentType::Instance(it) = &c.component_types[ct] else {
        panic!("component type should still be Instance");
    };
    assert_eq!(it.decls.len(), 1);
    assert!(matches!(
        &it.decls[0],
        InstanceDecl::Export { name, .. } if name == "keep-me"
    ));
    assert_eq!(it.exports.len(), 1);
    assert_eq!(it.exports[0].name, "keep-me");
    let _ = ExportId(0);
}

#[test]
fn narrow_instance_exports_no_op_when_no_reach_through() {
    let narrow = NarrowInstanceExports::from_retain_list([
        "wasi:cli/env@0.2.0", // no `#item`
    ]);
    assert!(
        narrow.keep.is_empty(),
        "no `#item` entries → nothing to narrow"
    );
}

#[test]
fn narrow_instance_exports_skips_shared_instance_type() {
    // Two exports both point at the same InstanceType — narrowing
    // one would clobber the other, so the pass must skip.
    use wasmos_component_opt::ir::{
        ComponentExportTarget, ComponentExternKind, ComponentType, ComponentTypeRef, Export,
        InstanceDecl, InstanceExportDecl, InstanceType,
    };
    let mut c = Component::new();
    let ct = c
        .component_types
        .push(ComponentType::Instance(InstanceType {
            decls: vec![
                InstanceDecl::Export {
                    name: "keep-me".to_string(),
                    kind: ComponentExternKind::Func,
                    local_target: 0,
                    type_bounds_sub_resource: false,
                },
                InstanceDecl::Export {
                    name: "drop-me".to_string(),
                    kind: ComponentExternKind::Func,
                    local_target: 0,
                    type_bounds_sub_resource: false,
                },
            ],
            exports: vec![
                InstanceExportDecl {
                    name: "keep-me".to_string(),
                    kind: ComponentExternKind::Func,
                },
                InstanceExportDecl {
                    name: "drop-me".to_string(),
                    kind: ComponentExternKind::Func,
                },
            ],
            has_outer_alias_refs: false,
            has_deep_outer_alias_refs: false,
        }));
    for name in ["export-a", "export-b"] {
        c.exports.push(Export {
            name: name.to_string(),
            kind: ComponentExternKind::Instance,
            target: ComponentExportTarget::Raw {
                kind: ComponentExternKind::Instance,
                index: 0,
            },
            ascribed_type: Some(ComponentTypeRef::Instance(ct)),
        });
    }

    let mut narrow =
        NarrowInstanceExports::from_retain_list(["export-a#keep-me", "export-b#keep-me"]);
    let mut ctx = PassContext::default();
    let res = narrow.run(&mut c, &mut ctx).unwrap();
    assert!(!res.changed, "shared instance-type must not be narrowed");
    assert_eq!(res.stats.removed_entities, 0);
    let ComponentType::Instance(it) = &c.component_types[ct] else {
        panic!();
    };
    assert_eq!(it.decls.len(), 2);
}

#[test]
fn retain_imports_empty_keep_drops_everything() {
    let bytes = two_import_component();
    let mut ir = parse(&bytes).expect("parse");
    let mut p = Pipeline::new();
    p.add(RetainImports {
        keep: HashSet::new(),
    });
    let mut ctx = PassContext::default();
    p.run_fixed_point(&mut ir, &mut ctx, 4).unwrap();
    assert_eq!(ir.imports.len(), 0);
    // DCE-adjacent: the component-func import shells become
    // unreachable but survive without a DCE run.
    let _ = UnusedImportElimination;
}

#[test]
fn retain_export_then_dce_prunes_dropped_export() {
    let bytes = two_export_component();
    validate_binary(&bytes).expect("valid input");
    let mut ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    assert_eq!(ir.exports.len(), 2);

    let mut p = Pipeline::new();
    let mut keep = HashSet::new();
    keep.insert("keep".to_string());
    p.add(RetainExports { keep });
    p.add(DeadEntityElimination);

    let mut ctx = PassContext::default();
    p.run_fixed_point(&mut ir, &mut ctx, 8).unwrap();

    assert_eq!(ir.exports.len(), 1);
    assert_eq!(
        ir.exports[wasmos_component_opt::ir::ExportId(0)].name,
        "keep"
    );
    // The second lift becomes dead.
    assert_eq!(ir.component_funcs.len(), 1);

    let out = encode(&ir).expect("encode");
    validate_binary(&out).expect("valid output");
}

#[test]
fn custom_sections_round_trip_by_default() {
    // Build a component whose IR has a custom section, encode, parse,
    // and confirm the custom section survives.
    let mut ir = Component::new();
    ir.custom_sections.push(CustomSection {
        name: "greeting".to_string(),
        data: b"hello".to_vec(),
    });
    let bytes = encode(&ir).expect("encode");
    validate_binary(&bytes).expect("valid");

    let re = parse(&bytes).expect("parse");
    assert_eq!(re.custom_sections.len(), 1);
    assert_eq!(re.custom_sections[0].name, "greeting");
    assert_eq!(re.custom_sections[0].data, b"hello");
}

#[test]
fn strip_custom_removes_matching_sections() {
    let mut ir = Component::new();
    ir.custom_sections.push(CustomSection {
        name: "name".to_string(),
        data: b"names".to_vec(),
    });
    ir.custom_sections.push(CustomSection {
        name: "producers".to_string(),
        data: b"producers".to_vec(),
    });
    ir.custom_sections.push(CustomSection {
        name: "greeting".to_string(),
        data: b"hi".to_vec(),
    });

    let cfg = StripCustomConfig {
        strip_names: true,
        strip_producers: true,
        strip_debug: false,
        strip_all_custom: false,
    };
    let mut ctx = PassContext::default();
    let r = StripCustom(cfg).run(&mut ir, &mut ctx).unwrap();
    assert!(r.changed);
    assert_eq!(ir.custom_sections.len(), 1);
    assert_eq!(ir.custom_sections[0].name, "greeting");

    let mut ir2 = ir.clone();
    let cfg_all = StripCustomConfig {
        strip_all_custom: true,
        ..Default::default()
    };
    let _ = StripCustom(cfg_all).run(&mut ir2, &mut ctx).unwrap();
    assert_eq!(ir2.custom_sections.len(), 0);
}

#[test]
fn capabilities_reports_unreachable_import() {
    // Reuse the unused-import shape from tests/roundtrip.rs. Construct
    // inline to keep the file self-contained.
    use wasm_encoder::ComponentTypeRef;
    let mut c = ComponentBuilder::default();
    let (ty, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(None);
    c.import("log", ComponentTypeRef::Func(ty));
    let bytes = c.finish();

    let ir = parse(&bytes).expect("parse");
    let report = wasmos_component_opt::capabilities::analyze(&ir);
    assert_eq!(report.totals.reachable, 0);
    assert_eq!(report.totals.unreachable, 1);
    assert_eq!(report.imports[0].name, "log");
    assert!(!report.imports[0].reachable);
}

#[test]
fn graph_text_contains_the_export_chain() {
    // Use the synthetic-component from roundtrip.rs shape.
    let core_bytes = tiny_core_module_run();
    let mut c = ComponentBuilder::default();
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let inst = c.core_instantiate(None, mod_idx, no_args);
    let cf = c.core_alias_export(None, inst, "run", ExportKind::Func);
    let (ty, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(None);
    let no_options: [CanonicalOption; 0] = [];
    let comp = c.lift_func(None, cf, ty, no_options);
    c.export("run", ComponentExportKind::Func, comp, None);
    let bytes = c.finish();

    let ir = parse(&bytes).unwrap();
    let text = wasmos_component_opt::graph::render_text(&ir);
    assert!(text.contains("export \"run\""));
    assert!(text.contains("core func"));
    assert!(text.contains("core module"));

    let dot = wasmos_component_opt::graph::render_dot(&ir);
    assert!(dot.starts_with("digraph"));
    assert!(dot.contains("compfn_"));
}

#[test]
fn arena_index_helpers_still_work() {
    // Smoke: retain_remap on exports produces a coherent remap.
    let mut ir = Component::new();
    let cs1 = ir.custom_sections.len();
    ir.custom_sections.push(CustomSection {
        name: "a".to_string(),
        data: vec![],
    });
    let _ = cs1;
    let _ = ir.exports.retain_remap(|_, _| true);
    assert_eq!(ir.exports.len(), 0);
    let _ = wasmos_component_opt::ir::ExportId(0).index();
}
