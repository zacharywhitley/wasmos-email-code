//! Emits a small synthetic component to stdout. Handy for exercising
//! `component-opt inspect` and `validate` against something with real
//! structure before Phase 0 gathers a proper corpus.
//!
//! Usage:
//!   cargo run --quiet --example emit_synthetic_component > /tmp/synth.wasm
//!   cargo run --quiet -- inspect /tmp/synth.wasm

use std::io::Write;

use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentValType,
    ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg, TypeSection,
};

fn main() {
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

    let bytes = c.finish();
    std::io::stdout().write_all(&bytes).unwrap();
}
