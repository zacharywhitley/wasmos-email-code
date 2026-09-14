//! End-to-end tests for the reporting commands (ir, content-hash,
//! canonical, diff) and their library entry points.

use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentTypeRef,
    ComponentValType, ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg,
    TypeSection,
};
use wasmos_component_opt::canonical_analysis::analyze as canonical_analyze;
use wasmos_component_opt::inspect::inspect;
use wasmos_component_opt::ir::pretty::render as render_ir;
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

fn synthetic() -> Vec<u8> {
    let core = tiny_core_module_run();
    let mut c = ComponentBuilder::default();
    let mod_idx = c.core_module_raw(None, &core);
    let no_args: [(&str, ModuleArg); 0] = [];
    let inst = c.core_instantiate(None, mod_idx, no_args);
    let cf = c.core_alias_export(None, inst, "run", ExportKind::Func);
    let (ty, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(None);
    let no_opts: [CanonicalOption; 0] = [];
    let f0 = c.lift_func(None, cf, ty, no_opts);
    c.export("run", ComponentExportKind::Func, f0, None);
    c.finish()
}

fn synthetic_with_unused_import() -> Vec<u8> {
    let core = tiny_core_module_run();
    let mut c = ComponentBuilder::default();
    let (import_ty, mut import_ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    import_ty_enc.params(np).result(None);
    c.import("log", ComponentTypeRef::Func(import_ty));
    let mod_idx = c.core_module_raw(None, &core);
    let no_args: [(&str, ModuleArg); 0] = [];
    let inst = c.core_instantiate(None, mod_idx, no_args);
    let cf = c.core_alias_export(None, inst, "run", ExportKind::Func);
    let (ty, mut ty_enc) = c.type_function(None);
    ty_enc.params(np).result(None);
    let no_opts: [CanonicalOption; 0] = [];
    let f0 = c.lift_func(None, cf, ty, no_opts);
    c.export("run", ComponentExportKind::Func, f0, None);
    c.finish()
}

#[test]
fn ir_pretty_covers_every_arena() {
    let bytes = synthetic_with_unused_import();
    let ir = parse(&bytes).unwrap();
    let text = render_ir(&ir);
    assert!(text.contains("; component types"));
    assert!(text.contains("; imports"));
    assert!(text.contains("; core modules"));
    assert!(text.contains("; core instances"));
    assert!(text.contains("; aliases"));
    assert!(text.contains("; core funcs"));
    assert!(text.contains("; component funcs"));
    assert!(text.contains("; exports"));
    assert!(text.contains("import imp0 \"log\""));
    assert!(text.contains("alias a0 = core-instance-export ci0 \"run\" as Func"));
    assert!(text.contains("component-func cf0 = import imp0"));
    assert!(text.contains("export e0 \"run\" = cf1 (Func)"));
}

#[test]
fn canonical_analysis_reports_no_boundaries_on_simple_component() {
    let bytes = synthetic();
    let ir = parse(&bytes).unwrap();
    let report = canonical_analyze(&ir);
    assert_eq!(report.totals.lifts, 1);
    assert_eq!(report.totals.lowers, 0);
    assert_eq!(report.totals.redundant_lower_of_lift, 0);
    assert_eq!(report.totals.redundant_lift_of_lower, 0);
    assert_eq!(report.totals.distinct_option_signatures, 1);
}

#[test]
fn inspect_before_after_shows_shrinkage() {
    let bytes = synthetic_with_unused_import();

    // Optimize with -O1 pipeline (alias-cleanup + dce + unused-imports).
    let mut ir = parse(&bytes).unwrap();
    let mut p = wasmos_component_opt::Pipeline::new();
    p.add(wasmos_component_opt::passes::AliasCleanup)
        .add(wasmos_component_opt::passes::DeadEntityElimination)
        .add(wasmos_component_opt::passes::UnusedImportElimination);
    let mut ctx = wasmos_component_opt::PassContext::default();
    p.run_fixed_point(&mut ir, &mut ctx, 8).unwrap();
    let out = encode(&ir).unwrap();
    validate_binary(&out).unwrap();

    let before = inspect(&bytes).unwrap();
    let after = inspect(&out).unwrap();
    assert!(
        bytes.len() > out.len(),
        "-O1 must shrink the input: {} → {}",
        bytes.len(),
        out.len()
    );
    assert_eq!(before.sections.component_imports, 1);
    assert_eq!(after.sections.component_imports, 0);
}
