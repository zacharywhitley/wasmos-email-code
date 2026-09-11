//! Embedding-facade tests (§44). Exercises the fluent `Optimizer`
//! builder end-to-end without going through the CLI.

use wasmos_component_opt::inspect::inspect;
use wasmos_component_opt::{OptLevel, Optimizer, validate_binary};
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

fn two_exports_with_unused_import() -> Vec<u8> {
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
    let f1 = c.lift_func(None, cf, ty, no_opts.clone());
    let f2 = c.lift_func(None, cf, ty, no_opts);
    c.export("keep", ComponentExportKind::Func, f1, None);
    c.export("drop", ComponentExportKind::Func, f2, None);
    c.finish()
}

#[test]
fn optimizer_default_o1_removes_unused_import() {
    let input = two_exports_with_unused_import();
    let out = Optimizer::new().optimize(&input).expect("optimize");
    validate_binary(&out).expect("valid output");
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_imports, 0);
    assert_eq!(after.sections.component_exports, 2);
}

#[test]
fn optimizer_retain_export_then_dce_shrinks_further() {
    let input = two_exports_with_unused_import();
    let (out, stats) = Optimizer::new()
        .level(OptLevel::O2)
        .retain_export("keep")
        .explain(true)
        .optimize_with_stats(&input)
        .expect("optimize");
    validate_binary(&out).expect("valid output");
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_exports, 1);
    assert_eq!(after.sections.component_imports, 0);
    assert!(!stats.pass_log.is_empty(), "explain must log pass work");
}

#[test]
fn optimizer_to_ir_skips_encode() {
    let input = two_exports_with_unused_import();
    let ir = Optimizer::new()
        .level(OptLevel::O2)
        .optimize_to_ir(&input)
        .expect("optimize");
    assert_eq!(ir.imports.len(), 0);
    assert_eq!(ir.exports.len(), 2);
}

#[test]
fn optimizer_strip_names_is_a_noop_when_no_such_section() {
    let input = two_exports_with_unused_import();
    let out = Optimizer::new()
        .strip_names(true)
        .strip_producers(true)
        .strip_debug(true)
        .optimize(&input)
        .expect("optimize");
    validate_binary(&out).unwrap();
}
