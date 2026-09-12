//! End-to-end tests for the optimization passes.
//!
//! Every test builds a synthetic component, parses it into IR, runs a
//! pass (or pipeline), re-encodes, and asserts both the IR-level
//! effect (arena counts) and the output's structural shape via
//! `inspect`.

use wasmos_component_opt::inspect::inspect;
use wasmos_component_opt::passes::{
    AliasCleanup, CrossComponentDedup, DeadEntityElimination, DuplicateModuleElimination, Pass,
    PassContext, Pipeline, TypeDedupByAlias, UnusedImportElimination,
};
use wasmos_component_opt::verify::verify_ir;
use wasmos_component_opt::{encode, parse, validate_binary};
use wasm_encoder::{
    Alias as EncAlias, CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind,
    ComponentOuterAliasKind, ComponentTypeRef, ComponentValType, ExportKind, ExportSection,
    Function, FunctionSection, InstanceType as EncInstanceType, Module, ModuleArg, TypeSection,
};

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

fn component_with_unused_import_and_used_export() -> Vec<u8> {
    // Structure: imports "log" (unused), has one exported function
    // that lifts a core alias of "run". "log" is dead; everything
    // else is live.
    let core_bytes = tiny_core_module_run();
    let mut c = ComponentBuilder::default();

    // Type 0: () -> () for the import
    let (log_ty, mut log_ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    log_ty_enc.params(np).result(None);

    // Unused import
    let _log_idx = c.import("log", ComponentTypeRef::Func(log_ty));

    // Type 1: () -> () for the exported func
    let (run_ty, mut run_ty_enc) = c.type_function(None);
    run_ty_enc.params(np).result(None);

    // Core module + instance + alias + lift + export
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let core_inst = c.core_instantiate(None, mod_idx, no_args);
    let core_func = c.core_alias_export(None, core_inst, "run", ExportKind::Func);
    let no_options: [CanonicalOption; 0] = [];
    let comp_func = c.lift_func(None, core_func, run_ty, no_options);
    c.export("run", ComponentExportKind::Func, comp_func, None);

    c.finish()
}

fn component_with_only_unused_import() -> Vec<u8> {
    let mut c = ComponentBuilder::default();
    let (ty, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(None);
    c.import("log", ComponentTypeRef::Func(ty));
    c.finish()
}

fn component_with_two_identical_modules() -> Vec<u8> {
    let core_bytes = tiny_core_module_run();
    let mut c = ComponentBuilder::default();

    let m1 = c.core_module_raw(None, &core_bytes);
    let m2 = c.core_module_raw(None, &core_bytes);

    let no_args: [(&str, ModuleArg); 0] = [];
    let i1 = c.core_instantiate(None, m1, no_args);
    let i2 = c.core_instantiate(None, m2, no_args);
    let cf1 = c.core_alias_export(None, i1, "run", ExportKind::Func);
    let cf2 = c.core_alias_export(None, i2, "run", ExportKind::Func);

    let (ty, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(None);

    let no_options: [CanonicalOption; 0] = [];
    let lf1 = c.lift_func(None, cf1, ty, no_options.clone());
    let lf2 = c.lift_func(None, cf2, ty, no_options);
    c.export("a", ComponentExportKind::Func, lf1, None);
    c.export("b", ComponentExportKind::Func, lf2, None);

    c.finish()
}

fn parse_verify(bytes: &[u8]) -> wasmos_component_opt::Component {
    validate_binary(bytes).expect("valid input");
    let ir = parse(bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    ir
}

fn encode_verify(ir: &wasmos_component_opt::Component) -> Vec<u8> {
    let out = encode(ir).expect("encode");
    validate_binary(&out).expect("valid output");
    out
}

#[test]
fn unused_imports_removes_lone_import() {
    let bytes = component_with_only_unused_import();
    let mut ir = parse_verify(&bytes);
    assert_eq!(ir.imports.len(), 1);
    assert_eq!(ir.component_funcs.len(), 1);

    let mut ctx = PassContext::default();
    let r = UnusedImportElimination.run(&mut ir, &mut ctx).unwrap();
    assert!(r.changed);
    assert_eq!(ir.imports.len(), 0);
    assert_eq!(ir.component_funcs.len(), 0);

    let out = encode_verify(&ir);
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_imports, 0);
    assert_eq!(after.sections.component_types, 1);
}

#[test]
fn unused_imports_preserves_used_export() {
    let bytes = component_with_unused_import_and_used_export();
    let mut ir = parse_verify(&bytes);
    let before_imports = ir.imports.len();
    let before_exports = ir.exports.len();
    assert_eq!(before_imports, 1);
    assert_eq!(before_exports, 1);

    let mut ctx = PassContext::default();
    let r = UnusedImportElimination.run(&mut ir, &mut ctx).unwrap();
    assert!(r.changed, "the unused import must be removed");
    assert_eq!(ir.imports.len(), 0);
    assert_eq!(ir.exports.len(), 1, "export must survive");

    let out = encode_verify(&ir);
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_imports, 0);
    assert_eq!(after.sections.component_exports, 1);
    assert_eq!(after.sections.component_nested_modules, 1);
    assert_eq!(after.canonicals.lifts, 1);
}

#[test]
fn dce_matches_unused_imports_on_this_shape() {
    let bytes = component_with_unused_import_and_used_export();
    let mut ir = parse_verify(&bytes);

    let mut ctx = PassContext::default();
    let r = DeadEntityElimination.run(&mut ir, &mut ctx).unwrap();
    assert!(r.changed);
    assert_eq!(ir.imports.len(), 0);
    assert_eq!(ir.exports.len(), 1);

    let out = encode_verify(&ir);
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_imports, 0);
    assert_eq!(after.sections.component_exports, 1);
    assert_eq!(
        after.sections.component_types, 1,
        "the unused import's type has no other user, so DCE should have removed it"
    );
}

#[test]
fn alias_cleanup_is_noop_when_all_aliases_used() {
    let bytes = component_with_unused_import_and_used_export();
    let mut ir = parse_verify(&bytes);
    let before = ir.aliases.len();

    let mut ctx = PassContext::default();
    let r = AliasCleanup.run(&mut ir, &mut ctx).unwrap();
    assert!(!r.changed, "no dead aliases in the input");
    assert_eq!(ir.aliases.len(), before);
}

#[test]
fn module_dedup_merges_identical_modules() {
    let bytes = component_with_two_identical_modules();
    let mut ir = parse_verify(&bytes);
    assert_eq!(ir.core_modules.len(), 2);

    let mut ctx = PassContext::default();
    let r = DuplicateModuleElimination.run(&mut ir, &mut ctx).unwrap();
    assert!(r.changed);
    assert_eq!(ir.core_modules.len(), 1);

    let out = encode_verify(&ir);
    let after = inspect(&out).unwrap();
    // Both exports must still work; both instances still exist.
    assert_eq!(after.sections.component_exports, 2);
    assert_eq!(after.sections.component_nested_modules, 1);
    assert_eq!(after.sections.component_core_instances, 2);
}

/// Build a shared instance-type body. Both the nested and the
/// outer emit this same sequence of declarations so the encoded
/// bytes come out byte-identical, giving cross-component-dedup a
/// fingerprint match to hoist against.
fn populate_wide_instance_type(it: &mut EncInstanceType, n_exports: usize) {
    // Define a function type *inside* the instance body. Instance
    // exports must reference the instance-body-local type space.
    let np: [(&str, ComponentValType); 0] = [];
    let mut ty_enc = it.ty().function();
    ty_enc.params(np).result(None);
    for i in 0..n_exports {
        it.export(
            &format!("op-{i}"),
            wasm_encoder::ComponentTypeRef::Func(0),
        );
    }
}

fn nested_component_with_wide_instance_type() -> Vec<u8> {
    let mut c = ComponentBuilder::default();
    let mut it = EncInstanceType::new();
    populate_wide_instance_type(&mut it, 40);
    let _ = c.type_instance(None, &it);
    c.finish()
}

fn outer_with_matching_instance_type_and_two_nesteds() -> Vec<u8> {
    let nested_bytes = nested_component_with_wide_instance_type();

    let mut c = ComponentBuilder::default();
    let mut it = EncInstanceType::new();
    populate_wide_instance_type(&mut it, 40);
    let _outer_it_idx = c.type_instance(None, &it);

    // Embed the same nested twice. The outer's binary-type-space
    // index for the instance type is `0` (only entry in outer type
    // space) — cross-component-dedup discovers this automatically.
    c.component_raw(None, &nested_bytes);
    c.component_raw(None, &nested_bytes);

    c.finish()
}

fn component_with_two_identical_instance_types() -> Vec<u8> {
    let mut c = ComponentBuilder::default();
    // Emit the same wide instance type twice at the outer scope.
    // Both entries end up structurally identical → merge candidates.
    let mut it1 = EncInstanceType::new();
    populate_wide_instance_type(&mut it1, 40);
    let _ = c.type_instance(None, &it1);

    let mut it2 = EncInstanceType::new();
    populate_wide_instance_type(&mut it2, 40);
    let _ = c.type_instance(None, &it2);

    c.finish()
}

#[test]
fn type_dedup_by_alias_merges_identical_same_scope_instance_types() {
    let bytes = component_with_two_identical_instance_types();
    validate_binary(&bytes).expect("input valid");
    let before_size = bytes.len();

    let mut ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    // Sanity: outer has two Instance entries.
    let inst_count = ir
        .component_types
        .iter()
        .filter(|(_, t)| matches!(t, wasmos_component_opt::ir::ComponentType::Instance(_)))
        .count();
    assert_eq!(inst_count, 2, "outer must start with two instance types");

    let mut ctx = PassContext::default();
    let r = TypeDedupByAlias.run(&mut ir, &mut ctx).expect("pass ran");
    assert!(r.changed, "pass must report the merged duplicate");
    assert_eq!(r.stats.removed_entities, 1, "one duplicate merged");

    // After the pass, one instance type survives; the other is
    // now an AliasSlot pointing at the survivor.
    let inst_count = ir
        .component_types
        .iter()
        .filter(|(_, t)| matches!(t, wasmos_component_opt::ir::ComponentType::Instance(_)))
        .count();
    let alias_slot_count = ir
        .component_types
        .iter()
        .filter(|(_, t)| matches!(t, wasmos_component_opt::ir::ComponentType::AliasSlot(_)))
        .count();
    assert_eq!(inst_count, 1);
    assert_eq!(alias_slot_count, 1);

    let out = encode(&ir).expect("encode after dedup");
    validate_binary(&out).expect("output valid");
    assert!(
        out.len() < before_size,
        "output must shrink: {} -> {}",
        before_size,
        out.len()
    );
}

#[test]
fn cross_component_dedup_hoists_matching_instance_types() {
    let bytes = outer_with_matching_instance_type_and_two_nesteds();
    validate_binary(&bytes).expect("outer valid");

    // Sanity: sizes of the nested bytes before we start.
    let mut ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    assert_eq!(ir.nested_components.len(), 2);
    let before_bytes: Vec<usize> = ir
        .nested_components
        .iter()
        .map(|(_, n)| n.bytes.len())
        .collect();

    // Both nesteds have exactly one structural instance type.
    for (_, n) in ir.nested_components.iter() {
        let inner = parse(&n.bytes).expect("nested parse");
        let inst_count = inner
            .component_types
            .iter()
            .filter(|(_, t)| matches!(t, wasmos_component_opt::ir::ComponentType::Instance(_)))
            .count();
        assert_eq!(inst_count, 1, "nested has one structural instance type");
    }

    let mut ctx = PassContext::default();
    let r = CrossComponentDedup.run(&mut ir, &mut ctx).expect("pass ran");
    assert!(r.changed, "pass must report hoisted matches");
    assert_eq!(
        r.stats.removed_entities, 2,
        "both nested instance types must be hoisted"
    );

    // Each nested's byte payload shrank.
    let after_bytes: Vec<usize> = ir
        .nested_components
        .iter()
        .map(|(_, n)| n.bytes.len())
        .collect();
    for (i, (before, after)) in before_bytes.iter().zip(after_bytes.iter()).enumerate() {
        assert!(
            after < before,
            "nested {i} bytes must shrink: {before} -> {after}"
        );
    }

    // And the whole outer still round-trips + validates.
    let re = encode(&ir).expect("encode after cross-component-dedup");
    validate_binary(&re).expect("outer valid after cross-component-dedup");
}

// Silences the unused-import warning when only the two symbols below
// are needed — `EncAlias` + `ComponentOuterAliasKind` are used by the
// forthcoming inner-alias tests but the cross-dedup test above
// doesn't need them directly.
#[allow(dead_code)]
fn _keep_alias_imports_alive() {
    let _ = (
        std::marker::PhantomData::<EncAlias>,
        std::marker::PhantomData::<ComponentOuterAliasKind>,
    );
}

#[test]
fn pipeline_o1_fixed_point_shrinks_input() {
    let bytes = component_with_unused_import_and_used_export();
    let mut ir = parse_verify(&bytes);
    let before_imports = ir.imports.len();
    assert_eq!(before_imports, 1);

    let mut pipeline = Pipeline::new();
    pipeline
        .add(AliasCleanup)
        .add(DeadEntityElimination)
        .add(UnusedImportElimination);

    let mut ctx = PassContext::new().with_explain(true);
    let iters = pipeline.run_fixed_point(&mut ir, &mut ctx, 8).unwrap();
    assert!(iters >= 1);
    assert_eq!(ir.imports.len(), 0);

    let out = encode_verify(&ir);
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_imports, 0);
    assert_eq!(after.sections.component_exports, 1);
}
