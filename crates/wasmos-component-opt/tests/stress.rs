//! Generative stress tests: build components with varying shapes and
//! sizes, round-trip through IR, run the -O2 pipeline, and confirm
//! every step produces valid output. Not a fuzzing framework (§35
//! belongs to `wasm-mutate`/`wasm-smith`), just a coverage sweep.

use wasmos_component_opt::inspect::inspect;
use wasmos_component_opt::passes::{
    AliasCleanup, DeadEntityElimination, DuplicateModuleElimination, PassContext, Pipeline,
    TypeDeduplication, UnusedImportElimination,
};
use wasmos_component_opt::verify::verify_ir;
use wasmos_component_opt::{encode, parse, validate_binary};
use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentTypeRef,
    ComponentValType, ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg,
    TypeSection,
};

fn tiny_core_module(export_name: &str) -> Vec<u8> {
    let mut m = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([], []);
    m.section(&types);
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    m.section(&funcs);
    let mut exports = ExportSection::new();
    exports.export(export_name, ExportKind::Func, 0);
    m.section(&exports);
    let mut code = CodeSection::new();
    let mut f = Function::new([]);
    f.instructions().end();
    code.function(&f);
    m.section(&code);
    m.finish()
}

fn synthetic(seed: usize, imports: usize, dup_modules: usize, extra_exports: usize) -> Vec<u8> {
    let core = tiny_core_module(&format!("run{}", seed));
    let mut c = ComponentBuilder::default();

    // A shared function type for imports and exports.
    let (ft, mut ft_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ft_enc.params(np).result(None);

    // Unused imports. Component external names must be kebab-case.
    for i in 0..imports {
        c.import(
            format!("unused-{}", i).as_str(),
            ComponentTypeRef::Func(ft),
        );
    }

    // dup_modules identical core modules.
    let mut cf_ids = Vec::new();
    for _ in 0..dup_modules.max(1) {
        let mod_idx = c.core_module_raw(None, &core);
        let no_args: [(&str, ModuleArg); 0] = [];
        let inst = c.core_instantiate(None, mod_idx, no_args);
        let cf = c.core_alias_export(None, inst, &format!("run{}", seed), ExportKind::Func);
        cf_ids.push(cf);
    }

    // One export using the first core func; extra_exports more lifts of the
    // same core func to give DCE something to preserve.
    let no_opts: [CanonicalOption; 0] = [];
    let f0 = c.lift_func(None, cf_ids[0], ft, no_opts.clone());
    c.export("run", ComponentExportKind::Func, f0, None);
    for i in 0..extra_exports {
        let core_cf = cf_ids[(i + 1) % cf_ids.len()];
        let fi = c.lift_func(None, core_cf, ft, no_opts.clone());
        c.export(
            format!("run-extra-{i}").as_str(),
            ComponentExportKind::Func,
            fi,
            None,
        );
    }

    c.finish()
}

#[test]
fn roundtrip_matrix() {
    let mut cases = Vec::new();
    for seed in 0..3 {
        for imports in [0usize, 1, 3, 8] {
            for dup_modules in [1usize, 2, 4] {
                for extra_exports in [0usize, 1, 3] {
                    cases.push((seed, imports, dup_modules, extra_exports));
                }
            }
        }
    }

    for (seed, imports, dup_modules, extra_exports) in cases {
        let bytes = synthetic(seed, imports, dup_modules, extra_exports);
        validate_binary(&bytes).unwrap_or_else(|e| {
            panic!("case (seed={seed}, imports={imports}, dup={dup_modules}, extra={extra_exports}) invalid: {e:#}")
        });

        // Round-trip through IR.
        let ir = parse(&bytes).expect("parse");
        verify_ir(&ir).expect("verify");
        let re = encode(&ir).expect("encode");
        validate_binary(&re).expect("re-encoded valid");

        // Optimize.
        let mut ir_opt = ir.clone();
        let mut p = Pipeline::new();
        p.add(AliasCleanup)
            .add(DeadEntityElimination)
            .add(UnusedImportElimination)
            .add(TypeDeduplication)
            .add(DuplicateModuleElimination);
        let mut ctx = PassContext::default();
        p.run_fixed_point(&mut ir_opt, &mut ctx, 8)
            .expect("pipeline");
        verify_ir(&ir_opt).expect("verify after opt");

        let opt = encode(&ir_opt).expect("encode after opt");
        validate_binary(&opt).expect("valid after opt");

        let before = inspect(&bytes).unwrap();
        let after = inspect(&opt).unwrap();

        // Every unused import must have been removed.
        assert_eq!(
            after.sections.component_imports, 0,
            "unused imports must be removed (case {seed},{imports},{dup_modules},{extra_exports})"
        );
        // Duplicate modules must have been merged down to one.
        assert_eq!(
            after.sections.component_nested_modules, 1,
            "dup modules must merge (case {seed},{imports},{dup_modules},{extra_exports})"
        );
        // The user exports must all survive.
        assert_eq!(
            after.sections.component_exports,
            before.sections.component_exports,
            "exports must all survive (case {seed},{imports},{dup_modules},{extra_exports})"
        );
    }
}
