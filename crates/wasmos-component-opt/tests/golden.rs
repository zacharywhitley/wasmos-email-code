//! Golden tests (§36): each fixture builds a synthetic component,
//! optionally runs a pass over it, then asserts against a small
//! human-readable textual snapshot (produced by the inspect walker or
//! by wasmprinter for the surface form). If a snapshot changes, the
//! diff explains why in reviewable terms.
//!
//! From-disk snapshots live under `tests/golden/*.txt`. Refresh by
//! setting `UPDATE_GOLDEN=1` — the helper writes the observed output
//! back to disk instead of asserting, so a reviewer sees the diff in
//! the resulting commit. Inline structural assertions (function/
//! export counts) stay in place alongside as fast fingerprint checks;
//! the .txt snapshot is the human-readable ground truth.

use wasmos_component_opt::inspect::inspect;
use wasmos_component_opt::ir::ComponentType;
use wasmos_component_opt::passes::{
    DeadEntityElimination, DuplicateModuleElimination, OptLevel, Pass, PassContext, Pipeline,
    TypeDeduplication, pipeline_boxes_for_level,
};
use wasmos_component_opt::verify::verify_ir;
use wasmos_component_opt::{encode, parse, validate_binary};
use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentTypeRef,
    ComponentValType, ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg,
    TypeSection, ValType,
};

/// Assert `actual` matches `tests/golden/<name>.txt`. When
/// `UPDATE_GOLDEN=1` is set, writes `actual` to that file instead
/// of asserting so a reviewer can `git diff` the change. Panics
/// with a compact diff on mismatch otherwise. Trailing whitespace
/// is normalized so idle editors (which strip trailing spaces
/// under some configs) don't cause spurious diffs.
fn assert_golden(name: &str, actual: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(format!("{name}.txt"));
    let actual_norm = normalize(actual);
    let updating = std::env::var("UPDATE_GOLDEN")
        .map(|v| v != "0" && !v.is_empty())
        .unwrap_or(false);
    if updating {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir goldens");
        }
        std::fs::write(&path, &actual_norm).expect("write golden");
        eprintln!("[UPDATE_GOLDEN] wrote {}", path.display());
        return;
    }
    let expected = match std::fs::read_to_string(&path) {
        Ok(s) => normalize(&s),
        Err(e) => panic!(
            "golden `{}` missing ({e}). Run with `UPDATE_GOLDEN=1` to \
             create it at {}.",
            name,
            path.display()
        ),
    };
    if expected != actual_norm {
        panic!(
            "golden `{name}` mismatch.\n\
             --- expected (from {}) ---\n{expected}\n\
             --- actual ---\n{actual_norm}\n\
             --- end ---\n\
             Refresh with UPDATE_GOLDEN=1.",
            path.display()
        );
    }
}

/// Trim trailing whitespace on each line + ensure single trailing
/// newline. Keeps the comparison stable across editors.
fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.lines() {
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Print a component's WAT-form surface. wasmprinter's output is
/// deterministic per input bytes.
fn wat(bytes: &[u8]) -> String {
    wasmprinter::print_bytes(bytes).expect("wasmprinter")
}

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

fn duplicate_types_component() -> Vec<u8> {
    // Two structurally-identical (): () types, both used.
    let core_bytes = tiny_core_module_run();
    let mut c = ComponentBuilder::default();
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let inst = c.core_instantiate(None, mod_idx, no_args);
    let cf1 = c.core_alias_export(None, inst, "run", ExportKind::Func);
    let cf2 = c.core_alias_export(None, inst, "run", ExportKind::Func);
    let (ty_a, mut ty_a_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_a_enc.params(np).result(None);
    let (ty_b, mut ty_b_enc) = c.type_function(None);
    ty_b_enc.params(np).result(None);
    let no_options: [CanonicalOption; 0] = [];
    let f1 = c.lift_func(None, cf1, ty_a, no_options.clone());
    let f2 = c.lift_func(None, cf2, ty_b, no_options);
    c.export("a", ComponentExportKind::Func, f1, None);
    c.export("b", ComponentExportKind::Func, f2, None);
    c.finish()
}

#[test]
fn type_dedup_merges_two_equal_func_types() {
    let bytes = duplicate_types_component();
    validate_binary(&bytes).unwrap();
    let mut ir = parse(&bytes).unwrap();
    verify_ir(&ir).unwrap();
    assert_eq!(ir.component_types.len(), 2);

    let mut ctx = PassContext::default();
    let r = TypeDeduplication.run(&mut ir, &mut ctx).unwrap();
    assert!(r.changed);
    assert_eq!(ir.component_types.len(), 1);

    let out = encode(&ir).unwrap();
    validate_binary(&out).unwrap();
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_types, 1);
    assert_eq!(after.sections.component_exports, 2);
    assert_eq!(after.canonicals.lifts, 2);
}

#[test]
fn type_dedup_wat_snapshot() {
    // WAT-form snapshot of the type-dedup output — pins the
    // canonical shape after the pass runs (single func-type, both
    // exports still resolvable). Structural counts stay in the
    // adjacent test; this catches WAT-level regressions (section
    // ordering, custom sections, canonical option surfacing).
    let bytes = duplicate_types_component();
    let mut ir = parse(&bytes).unwrap();
    let mut ctx = PassContext::default();
    let _ = TypeDeduplication.run(&mut ir, &mut ctx).unwrap();
    let out = encode(&ir).unwrap();
    validate_binary(&out).unwrap();
    assert_golden("type_dedup", &wat(&out));
}

#[test]
fn module_dedup_wat_snapshot() {
    // Complements the structural test below: after DCE +
    // DuplicateModuleElimination, both exports still resolve
    // through a single embedded core module. The WAT snapshot
    // pins the section layout and the aliased-instance surface.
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
    let no_opts: [CanonicalOption; 0] = [];
    let f1 = c.lift_func(None, cf1, ty, no_opts.clone());
    let f2 = c.lift_func(None, cf2, ty, no_opts);
    c.export("a", ComponentExportKind::Func, f1, None);
    c.export("b", ComponentExportKind::Func, f2, None);
    let bytes = c.finish();
    let mut ir = parse(&bytes).unwrap();
    let mut ctx = PassContext::default();
    let _ = DeadEntityElimination.run(&mut ir, &mut ctx).unwrap();
    let _ = DuplicateModuleElimination.run(&mut ir, &mut ctx).unwrap();
    let out = encode(&ir).unwrap();
    validate_binary(&out).unwrap();
    assert_golden("module_dedup", &wat(&out));
}

#[test]
fn canonical_analysis_reports_lower_of_lift() {
    // Component that imports a func, lifts it (via a lower-then-lift roundtrip
    // is expensive to synthesize; we take the simpler symmetric case: a lift
    // whose target is a lower — needs a lower first, which needs a component
    // func — build both).
    //
    // Structure: import "log" as a component func. Lower it → coreFn L. Alias
    // out core "run" as coreFn A. Lift A back → compFn F0. Lift lowered-func's
    // *result* is redundant with the original: that's `lift(lower(x))`.
    let core_bytes = tiny_core_module_run();
    let mut c = ComponentBuilder::default();

    let (import_ty, mut import_ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    import_ty_enc.params(np).result(None);
    let import_cf = c.import("log", ComponentTypeRef::Func(import_ty));

    let no_options: [CanonicalOption; 0] = [];
    let lowered_cf = c.lower_func(None, import_cf, no_options.clone());
    let (relift_ty, mut relift_ty_enc) = c.type_function(None);
    relift_ty_enc.params(np).result(None);
    let relift = c.lift_func(None, lowered_cf, relift_ty, no_options);

    // Still need the module + alias to keep the fixture valid and to force at
    // least one non-import canonical to exist alongside.
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let inst = c.core_instantiate(None, mod_idx, no_args);
    let _ = c.core_alias_export(None, inst, "run", ExportKind::Func);

    c.export("relift", ComponentExportKind::Func, relift, None);
    let bytes = c.finish();

    validate_binary(&bytes).unwrap();
    let ir = parse(&bytes).unwrap();
    let report = wasmos_component_opt::canonical_analysis::analyze(&ir);

    // lift(lower(import)) — the outer lift references a lowered core func.
    assert_eq!(report.totals.lifts, 1);
    assert_eq!(report.totals.lowers, 1);
    assert_eq!(report.totals.redundant_lift_of_lower, 1);
    assert_eq!(report.totals.redundant_lower_of_lift, 0);
    assert!(!report.option_set_clusters.is_empty());
}

#[test]
fn nested_component_passes_through_opaque() {
    // Wrap a synthetic inner component inside an outer component.
    // Reader should capture the inner as opaque bytes, writer re-emits.
    let core_bytes = tiny_core_module_run();
    let inner_bytes = {
        let mut inner = ComponentBuilder::default();
        let mod_idx = inner.core_module_raw(None, &core_bytes);
        let no_args: [(&str, ModuleArg); 0] = [];
        let inst = inner.core_instantiate(None, mod_idx, no_args);
        let cf = inner.core_alias_export(None, inst, "run", ExportKind::Func);
        let (ty, mut ty_enc) = inner.type_function(None);
        let np: [(&str, ComponentValType); 0] = [];
        ty_enc.params(np).result(None);
        let no_opts: [CanonicalOption; 0] = [];
        let f = inner.lift_func(None, cf, ty, no_opts);
        inner.export("run", ComponentExportKind::Func, f, None);
        inner.finish()
    };
    let mut outer = ComponentBuilder::default();
    outer.component_raw(None, &inner_bytes);
    let bytes = outer.finish();

    validate_binary(&bytes).unwrap();
    let ir = parse(&bytes).unwrap();
    assert_eq!(ir.nested_components.len(), 1);
    let out = encode(&ir).unwrap();
    validate_binary(&out).unwrap();

    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_nested_components, 1);
}

#[test]
fn module_dedup_and_dce_compose() {
    // Two identical modules, both instantiated + aliased + lifted +
    // exported. Module-dedup should collapse to 1 module; DCE should
    // remove any unused type left behind.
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
    let no_opts: [CanonicalOption; 0] = [];
    let f1 = c.lift_func(None, cf1, ty, no_opts.clone());
    let f2 = c.lift_func(None, cf2, ty, no_opts);
    c.export("a", ComponentExportKind::Func, f1, None);
    c.export("b", ComponentExportKind::Func, f2, None);
    let bytes = c.finish();

    let mut ir = parse(&bytes).unwrap();
    assert_eq!(ir.core_modules.len(), 2);

    let mut ctx = PassContext::default();
    let _ = DeadEntityElimination.run(&mut ir, &mut ctx).unwrap();
    assert_eq!(
        ir.core_modules.len(),
        2,
        "DCE alone can't merge duplicates"
    );

    let r = DuplicateModuleElimination.run(&mut ir, &mut ctx).unwrap();
    assert!(r.changed);
    assert_eq!(ir.core_modules.len(), 1);

    let out = encode(&ir).unwrap();
    validate_binary(&out).unwrap();
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_nested_modules, 1);
    assert_eq!(after.sections.component_exports, 2);
}

// ============================================================================
// §9 / §17.4 — resource-type coverage (deepening)
//
// The IR carries `ComponentType::Resource(ResourceType { rep, dtor })`
// with reader + writer round-trip and pointer-fingerprinted nominal
// identity in `type-dedup`. The two tests below pin that substrate
// at the WAT-level (a full O2 roundtrip over a resource-carrying
// component) and at the pass-level (two structurally-identical
// resources survive `TypeDeduplication`).
// ============================================================================

/// Tiny core module exporting a `(func (param i32))` — a legal
/// resource destructor lift target.
fn tiny_core_module_with_dtor() -> Vec<u8> {
    let mut m = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32], []);
    m.section(&types);
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    m.section(&funcs);
    let mut exports = ExportSection::new();
    exports.export("dtor", ExportKind::Func, 0);
    m.section(&exports);
    let mut code = CodeSection::new();
    let mut f = Function::new([]);
    f.instructions().end();
    code.function(&f);
    m.section(&code);
    m.finish()
}

/// Build a component that:
///   - Embeds a core module exporting a `(func (param i32))` dtor.
///   - Instantiates it, aliases the "dtor" core-func out.
///   - Declares one `resource` type with `rep=i32` and that dtor.
///   - Exports the resource type by name.
///
/// The exported resource keeps the resource type live through
/// DCE and any downstream pass; the WAT snapshot pins the
/// section-order + canonical shape of resource-declaring output.
fn resource_carrying_component() -> Vec<u8> {
    let core_bytes = tiny_core_module_with_dtor();
    let mut c = ComponentBuilder::default();
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let inst = c.core_instantiate(None, mod_idx, no_args);
    let dtor_cf = c.core_alias_export(None, inst, "dtor", ExportKind::Func);
    let res_ty = c.type_resource(None, ValType::I32, Some(dtor_cf));
    c.export("res", ComponentExportKind::Type, res_ty, None);
    c.finish()
}

#[test]
fn resource_roundtrip_wat_snapshot() {
    // From-disk WAT golden covering the resource substrate end-to-end:
    // build → parse → O2 fixed-point → encode → wasmprinter. Any pass
    // regression on resource-carrying shapes (rep encoding, dtor
    // core-func reference, exported-type surface, section ordering)
    // shows up as a diff in `tests/golden/resource_roundtrip.txt`.
    //
    // Refresh with `UPDATE_GOLDEN=1 cargo test -p wasmos-component-opt
    // --test golden resource_roundtrip_wat_snapshot`.
    let bytes = resource_carrying_component();
    validate_binary(&bytes).unwrap();

    let mut ir = parse(&bytes).unwrap();
    verify_ir(&ir).unwrap();

    // Exactly one Resource entry, populated with the expected
    // rep + a dtor reference.
    let resources: Vec<_> = ir
        .component_types
        .iter()
        .filter_map(|(_, t)| match t {
            ComponentType::Resource(r) => Some(r.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0].rep, wasmos_component_opt::ir::CoreValType::I32);
    assert!(
        resources[0].dtor.is_some(),
        "dtor must round-trip through the reader"
    );

    // Run the full O2 pipeline to fixed point. Resource-carrying
    // components trip the `has_opaque_entries` guard in several
    // passes (DCE, type-dedup, alias-cleanup, module-dedup) — the
    // opaque-safe subset still runs, and the artifact must round-
    // trip through the writer + revalidate. The WAT snapshot pins
    // exactly what that safe pipeline produces on this shape.
    let mut p = Pipeline::new();
    for boxed in pipeline_boxes_for_level(OptLevel::O2) {
        p.add_boxed(boxed);
    }
    let mut ctx = PassContext::default();
    p.run_fixed_point(&mut ir, &mut ctx, 8).unwrap();

    let out = encode(&ir).unwrap();
    validate_binary(&out).unwrap();

    // Structural sanity: still exactly one Resource type + one
    // exported type binding. If a future pass ever collapses or
    // drops resources, this fires before the WAT diff does.
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_types, 1);
    assert_eq!(after.sections.component_exports, 1);

    assert_golden("resource_roundtrip", &wat(&out));
}

#[test]
fn type_dedup_preserves_two_structurally_equal_resources() {
    // §17.4 pin: two resources with matching (rep, dtor) MUST NOT
    // merge. Complements `type_dedup_merges_two_equal_func_types`
    // (which asserts the pass DOES fire on structural func types).
    //
    // Belt-and-braces: even if the pass's `has_opaque_entries`
    // early-out were removed for Resource entries, the pointer-
    // identity fingerprint at `type_dedup.rs:431` would still keep
    // the two resources distinct — this test locks that
    // higher-level guarantee (`ir.component_types.len()` stays
    // constant) and asserts both entries remain `Resource(_)` with
    // matching shape after the pass runs.
    let core_bytes = tiny_core_module_with_dtor();
    let mut c = ComponentBuilder::default();
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let inst = c.core_instantiate(None, mod_idx, no_args);
    let dtor_cf = c.core_alias_export(None, inst, "dtor", ExportKind::Func);
    // Two resources, structurally identical: same rep, same dtor
    // core-func index. Nominal identity must keep them distinct.
    let res_a = c.type_resource(None, ValType::I32, Some(dtor_cf));
    let res_b = c.type_resource(None, ValType::I32, Some(dtor_cf));
    c.export("res-a", ComponentExportKind::Type, res_a, None);
    c.export("res-b", ComponentExportKind::Type, res_b, None);
    let bytes = c.finish();
    validate_binary(&bytes).unwrap();

    let mut ir = parse(&bytes).unwrap();
    verify_ir(&ir).unwrap();

    // Baseline: two Resource entries, both with the expected shape.
    let baseline_resources: Vec<_> = ir
        .component_types
        .iter()
        .filter_map(|(id, t)| match t {
            ComponentType::Resource(r) => Some((id, r.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        baseline_resources.len(),
        2,
        "fixture must carry two Resource entries"
    );
    assert_eq!(baseline_resources[0].1, baseline_resources[1].1);

    let before_ct = ir.component_types.len();

    let mut ctx = PassContext::default();
    let r = TypeDeduplication.run(&mut ir, &mut ctx).unwrap();
    // Fires-or-doesn't is not the pin here — nominal preservation
    // is: the two Resource entries must survive whatever the pass
    // decides to do with adjacent structural types. Currently the
    // has_opaque_entries guard returns unchanged; if that guard is
    // later relaxed for Resource entries specifically, the
    // pointer-identity fingerprint still keeps the two distinct.
    let _ = r;

    assert_eq!(
        ir.component_types.len(),
        before_ct,
        "TypeDeduplication must not drop or merge Resource entries"
    );
    let after_resources: Vec<_> = ir
        .component_types
        .iter()
        .filter_map(|(_, t)| match t {
            ComponentType::Resource(res) => Some(res.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        after_resources.len(),
        2,
        "both Resource entries must survive TypeDeduplication (nominal identity)"
    );
    assert_eq!(
        after_resources[0], after_resources[1],
        "the two resources are structurally equal by construction"
    );

    // Re-encode + re-validate: distinct resources still emit
    // legibly and pass wasmparser validation.
    let out = encode(&ir).unwrap();
    validate_binary(&out).unwrap();
    let after = inspect(&out).unwrap();
    assert_eq!(
        after.sections.component_types, 2,
        "two Resource entries at the type-section level after round-trip"
    );
    assert_eq!(after.sections.component_exports, 2);
}
