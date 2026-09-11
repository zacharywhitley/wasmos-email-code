//! Coverage for Phases 7–10:
//!  - Phase 7 (§53): canonical-ABI identity-adapter fusion pass
//!  - Phase 8 (§54): component-fusion analysis (report-only)
//!  - Phase 9 (§55): cost models
//!  - Phase 10 (§56): Metabolix policy selection

use wasmos_component_opt::cost::{
    CapabilityCostModel, CostModel, SizeCostModel, StartupCostModel,
};
use wasmos_component_opt::metabolix::{RuleBasedMetabolix, select_best};
use wasmos_component_opt::passes::{FuseIdentityAdapters, Pass, PassContext};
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

/// Component with a lift(lower(import)) chain that fuses to the import.
fn identity_chain_component() -> Vec<u8> {
    let core = tiny_core_module_run();
    let mut c = ComponentBuilder::default();

    // Import "log" as a component func.
    let (import_ty, mut import_ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    import_ty_enc.params(np).result(None);
    let import_cf = c.import("log", ComponentTypeRef::Func(import_ty));

    // Lower it → core func, then lift it back with the same type.
    let no_opts: [CanonicalOption; 0] = [];
    let lowered = c.lower_func(None, import_cf, no_opts.clone());
    let (relift_ty, mut relift_ty_enc) = c.type_function(None);
    relift_ty_enc.params(np).result(None);
    let relift = c.lift_func(None, lowered, relift_ty, no_opts);

    // Keep the module + alias to make the fixture more realistic.
    let mod_idx = c.core_module_raw(None, &core);
    let no_args: [(&str, ModuleArg); 0] = [];
    let inst = c.core_instantiate(None, mod_idx, no_args);
    let _ = c.core_alias_export(None, inst, "run", ExportKind::Func);

    // Export the relifted func — that's what fires the fusion.
    c.export("relift", ComponentExportKind::Func, relift, None);
    c.finish()
}

#[test]
fn canonical_fuse_collapses_identity_adapter() {
    let bytes = identity_chain_component();
    validate_binary(&bytes).unwrap();
    let mut ir = parse(&bytes).unwrap();

    // Before: outer lift references a lower.
    let report_before = wasmos_component_opt::canonical_analysis::analyze(&ir);
    assert_eq!(
        report_before.totals.redundant_lift_of_lower, 1,
        "fixture must have exactly one lift(lower) pair"
    );

    let mut ctx = PassContext::new().with_explain(true);
    let r = FuseIdentityAdapters.run(&mut ir, &mut ctx).unwrap();
    assert!(r.changed, "fusion must have redirected the outer lift");

    // Export must now point at the import directly (or, equivalently,
    // no longer at the outer lift — a subsequent DCE removes the lift).
    let mut ir2 = ir.clone();
    let mut p = wasmos_component_opt::Pipeline::new();
    p.add(wasmos_component_opt::passes::DeadEntityElimination);
    let mut ctx2 = PassContext::new();
    p.run_fixed_point(&mut ir2, &mut ctx2, 8).unwrap();

    let report_after = wasmos_component_opt::canonical_analysis::analyze(&ir2);
    assert_eq!(
        report_after.totals.redundant_lift_of_lower, 0,
        "post-fusion + DCE must have removed the boundary"
    );

    let out = encode(&ir2).unwrap();
    validate_binary(&out).expect("post-fusion output must validate");
}

#[test]
fn size_cost_model_scores_smaller_output_lower() {
    let bytes = identity_chain_component();
    let ir_orig = parse(&bytes).unwrap();
    let cost_before = SizeCostModel.score(&ir_orig);

    let mut ir_opt = ir_orig.clone();
    let mut p = wasmos_component_opt::Pipeline::new();
    p.add(FuseIdentityAdapters);
    p.add(wasmos_component_opt::passes::DeadEntityElimination);
    p.add(wasmos_component_opt::passes::UnusedImportElimination);
    let mut ctx = PassContext::new();
    p.run_fixed_point(&mut ir_opt, &mut ctx, 8).unwrap();

    let cost_after = SizeCostModel.score(&ir_opt);
    assert!(
        cost_after.binary_size < cost_before.binary_size,
        "-fusion + DCE must shrink the binary: {} -> {}",
        cost_before.binary_size,
        cost_after.binary_size
    );
}

#[test]
fn startup_and_capability_cost_models_produce_scalars() {
    let bytes = identity_chain_component();
    let ir = parse(&bytes).unwrap();
    let startup = StartupCostModel;
    let caps = CapabilityCostModel;
    let s = startup.score(&ir);
    let c = caps.score(&ir);
    assert!(startup.scalar(&s) >= 0.0);
    assert!(caps.scalar(&c) >= 0.0);
}

#[test]
fn metabolix_selects_the_lower_cost_pipeline() {
    let bytes = identity_chain_component();
    let ir = parse(&bytes).unwrap();
    let base_cost = SizeCostModel.score(&ir);

    let outcome = select_best(&RuleBasedMetabolix, &SizeCostModel, ir).unwrap();
    let final_cost = SizeCostModel.score(&outcome.component);
    assert!(
        final_cost.binary_size <= base_cost.binary_size,
        "Metabolix must not pick a strictly worse pipeline"
    );
    assert!(outcome.winner == "O1" || outcome.winner == "O2");
}

#[test]
fn o2_pipeline_includes_canonical_fuse_identity() {
    // The identity-chain fixture has a lift(lower(import)) boundary
    // that -O1 alone can't touch. Running -O2 must fuse + DCE and
    // reduce the observable shape to `export → import` — the two
    // canonical operations dissolve and type-dedup merges the two
    // structurally-equal function types.
    use wasmos_component_opt::{OptLevel, Optimizer};

    let bytes = identity_chain_component();
    let ir = Optimizer::new()
        .level(OptLevel::O2)
        .optimize_to_ir(&bytes)
        .expect("optimize");
    let report = wasmos_component_opt::canonical_analysis::analyze(&ir);
    assert_eq!(report.totals.lifts, 0, "-O2 must have removed every lift");
    assert_eq!(report.totals.lowers, 0, "-O2 must have removed every lower");
    assert_eq!(
        report.totals.redundant_lift_of_lower, 0,
        "boundary pattern must be gone"
    );
    // The import stays because the export references it — that's
    // the whole point of the fusion (semantically-equivalent shorter
    // chain).
    assert_eq!(ir.imports.len(), 1);
    assert_eq!(ir.exports.len(), 1);
    assert_eq!(ir.component_types.len(), 1, "type-dedup merges the twin");
    assert_eq!(
        ir.core_funcs.len(),
        0,
        "-O2 must have removed the unreachable alias's core func"
    );
    assert_eq!(ir.aliases.len(), 0);
    assert_eq!(ir.core_modules.len(), 0);
}

#[test]
fn o1_pipeline_leaves_canonical_boundary_intact() {
    // Sanity check: -O1 doesn't run the fuse pass, so the boundary
    // must survive. Protects the level-diff from regressing.
    use wasmos_component_opt::{OptLevel, Optimizer};

    let bytes = identity_chain_component();
    let ir = Optimizer::new()
        .level(OptLevel::O1)
        .optimize_to_ir(&bytes)
        .expect("optimize");
    let report = wasmos_component_opt::canonical_analysis::analyze(&ir);
    assert_eq!(
        report.totals.redundant_lift_of_lower, 1,
        "-O1 must NOT fuse — that's -O2's job"
    );
}

#[test]
fn fusion_analysis_runs_without_error() {
    let bytes = identity_chain_component();
    let ir = parse(&bytes).unwrap();
    let report = wasmos_component_opt::fusion::analyze(&ir);
    let text = wasmos_component_opt::fusion::render_text(&report);
    assert!(text.contains("Component fusion"));
    assert!(text.contains("nested component"));
}
