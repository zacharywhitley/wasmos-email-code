//! Emits a component with an unused import — useful for demonstrating
//! `component-opt optimize -O1` shrinking the input.
//!
//!   cargo run --example emit_unused_import_component > /tmp/msg.wasm
//!   cargo run -- optimize /tmp/msg.wasm -O 1 --explain --stats -o /tmp/msg.opt.wasm

use std::io::Write;

use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentTypeRef,
    ComponentValType, ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg,
    TypeSection,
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

    let (log_ty, mut log_ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    log_ty_enc.params(np).result(None);
    let _log_idx = c.import("log", ComponentTypeRef::Func(log_ty));

    let (run_ty, mut run_ty_enc) = c.type_function(None);
    run_ty_enc.params(np).result(None);

    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let core_inst = c.core_instantiate(None, mod_idx, no_args);
    let core_func = c.core_alias_export(None, core_inst, "run", ExportKind::Func);
    let no_options: [CanonicalOption; 0] = [];
    let comp_func = c.lift_func(None, core_func, run_ty, no_options);
    c.export("run", ComponentExportKind::Func, comp_func, None);

    let bytes = c.finish();
    std::io::stdout().write_all(&bytes).unwrap();
}
