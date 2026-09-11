//! Integration tests for the inspect walker.
//!
//! Builds a small synthetic component with `wasm-encoder` and asserts
//! that `inspect_bytes` reports the exact structural counts.

use wasmos_component_opt::inspect::UnitKind;
use wasmos_component_opt::{inspect_bytes, validate_binary};
use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentValType,
    ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg, TypeSection,
};

fn build_synthetic_component() -> Vec<u8> {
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
    c.export("run", ComponentExportKind::Func, comp_func_idx, None);

    c.finish()
}

#[test]
fn synthetic_component_is_valid() {
    let bytes = build_synthetic_component();
    validate_binary(&bytes).expect("synthetic component must validate");
}

#[test]
fn inspect_counts_component_structure() {
    let bytes = build_synthetic_component();
    let report = inspect_bytes(&bytes).expect("inspect must succeed on synthetic component");

    assert_eq!(report.kind, UnitKind::Component);
    assert_eq!(report.byte_size, bytes.len() as u64);

    let s = &report.sections;
    assert_eq!(s.component_nested_modules, 1, "one embedded core module");
    assert_eq!(s.component_core_instances, 1, "one core instance");
    assert_eq!(s.component_aliases, 1, "one alias (the core export)");
    assert_eq!(s.component_types, 1, "one component function type");
    assert_eq!(s.component_canonicals, 1, "one canonical function");
    assert_eq!(s.component_exports, 1, "one component export");
    assert_eq!(s.component_imports, 0, "no imports");
    assert_eq!(s.component_nested_components, 0, "no nested components");

    let c = &report.canonicals;
    assert_eq!(c.lifts, 1);
    assert_eq!(c.lowers, 0);
    assert_eq!(c.resource_new + c.resource_drop + c.resource_rep, 0);

    assert_eq!(report.nested_modules.len(), 1);
    let nm = &report.nested_modules[0];
    assert_eq!(nm.kind, UnitKind::Module);
    assert!(nm.byte_size > 0);
    assert_eq!(nm.sections.core_types, 1);
    assert_eq!(nm.sections.core_functions, 1);
    assert_eq!(nm.sections.core_function_bodies, 1);
    assert_eq!(nm.sections.core_exports, 1);
}

#[test]
fn inspect_report_renders() {
    let bytes = build_synthetic_component();
    let report = inspect_bytes(&bytes).unwrap();
    let text = wasmos_component_opt::inspect::format_report(&report);
    assert!(text.contains("component"));
    assert!(text.contains("nested modules"));
    assert!(text.contains("lifts:"));
}
