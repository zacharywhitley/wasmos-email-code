//! End-to-end tests for the optimization passes.
//!
//! Every test builds a synthetic component, parses it into IR, runs a
//! pass (or pipeline), re-encodes, and asserts both the IR-level
//! effect (arena counts) and the output's structural shape via
//! `inspect`.

use wasmos_component_opt::inspect::inspect;
use wasmos_component_opt::passes::{
    AliasCleanup, DeadEntityElimination, DuplicateModuleElimination, Pass, PassContext,
    Pipeline, UnusedImportElimination,
};
use wasmos_component_opt::verify::verify_ir;
use wasmos_component_opt::{encode, parse, validate_binary};
use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentTypeRef,
    ComponentValType, ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg,
    TypeSection,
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
