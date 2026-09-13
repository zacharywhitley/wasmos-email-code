//! End-to-end tests for the optimization passes.
//!
//! Every test builds a synthetic component, parses it into IR, runs a
//! pass (or pipeline), re-encodes, and asserts both the IR-level
//! effect (arena counts) and the output's structural shape via
//! `inspect`.

use wasmos_component_opt::inspect::inspect;
use wasmos_component_opt::passes::{
    AliasCleanup, CrossComponentDedup, DeadEntityElimination, DuplicateModuleElimination, Pass,
    PassContext, Pipeline, TypeDedupByAlias, TypeDeduplication, UnusedImportElimination,
};
use wasmos_component_opt::verify::verify_ir;
use wasmos_component_opt::{encode, parse, validate_binary};
use wasm_encoder::{
    Alias as EncAlias, CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind,
    ComponentOuterAliasKind, ComponentTypeRef, ComponentValType, ExportKind, ExportSection,
    Function, FunctionSection, InstanceType as EncInstanceType, Module, ModuleArg,
    PrimitiveValType as EncPrimitiveValType, TypeBounds as EncTypeBounds, TypeSection,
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

/// Outer variant that puts a Type-kind import BEFORE the
/// instance type it means to share with the nesteds. Exercises
/// CrossComponentDedup's binary-index computation against
/// Type-kind imports interleaved with the target instance type.
fn outer_with_type_import_then_instance_type_and_two_nesteds() -> Vec<u8> {
    let nested_bytes = nested_component_with_wide_instance_type();

    let mut c = ComponentBuilder::default();

    // type 0 = u32 — an "outer" defined type imported below.
    let (ty0, enc0) = c.type_defined(None);
    enc0.primitive(EncPrimitiveValType::U32);

    // Type-kind import at binary slot 1. Without the fix in
    // outer_instance_fingerprints, this shifts every subsequent
    // slot counter and the recorded binary index of the
    // instance-type target below would be wrong.
    let _ = c.import(
        "import-something",
        ComponentTypeRef::Type(EncTypeBounds::Eq(ty0)),
    );

    // Instance type at binary slot 2 (matches the nested's copy).
    let mut it = EncInstanceType::new();
    populate_wide_instance_type(&mut it, 40);
    let _ = c.type_instance(None, &it);

    // Two nesteds referencing the same instance-type structure.
    c.component_raw(None, &nested_bytes);
    c.component_raw(None, &nested_bytes);

    c.finish()
}

#[test]
fn cross_component_dedup_binary_index_survives_type_imports() {
    let bytes = outer_with_type_import_then_instance_type_and_two_nesteds();
    validate_binary(&bytes).expect("input valid");

    let mut ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    let mut ctx = PassContext::default();
    let r = CrossComponentDedup.run(&mut ir, &mut ctx).expect("pass ran");
    assert!(r.changed, "matching instance types must hoist");
    assert_eq!(r.stats.removed_entities, 2, "one per nested");

    // Inspect each rewritten nested and confirm its outer-alias
    // targets the correct binary type index in the outer — 2,
    // not 1. If the fix is missing, targets end up as 1 (the
    // Type-kind import slot) instead of 2 (the instance type).
    for (nid, nc) in ir.nested_components.iter() {
        let inner = parse(&nc.bytes).expect("rewritten nested parses");
        let outer_alias_target: Option<u32> = inner
            .aliases
            .iter()
            .filter_map(|(_, a)| match a {
                wasmos_component_opt::ir::Alias::Outer {
                    kind: wasmos_component_opt::ir::OuterAliasKind::Type,
                    count: 1,
                    index,
                } => Some(*index),
                _ => None,
            })
            .next();
        let Some(idx) = outer_alias_target else {
            panic!("nested {nid:?} must have an outer-Type alias post-hoist");
        };
        assert_eq!(
            idx, 2,
            "nested {nid:?} outer-alias index must be 2 (instance type in outer); \
             got {idx} — indicates CrossComponentDedup miscounts type-space slots \
             produced by Type-kind imports in the outer"
        );
    }

    let out = encode(&ir).expect("encode after cross-component-dedup");
    validate_binary(&out).expect("output valid");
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

/// Build a small component that shape-mirrors the deep-nested
/// t5 subcomponents that surfaced the TypeDedupByAlias binary-
/// index-skew bug: Type-kind imports interleaved with defined
/// types, then a survivor-and-dupe pair placed AFTER the imports
/// so their binary indices depend on Type-kind imports being
/// counted in the running-index walk. If they're skipped, the
/// pass emits `alias outer 0 N` targeting the wrong slot.
fn component_with_type_imports_exports_and_duplicate_primitive() -> Vec<u8> {
    // Mirror the T5 deep-nested shape that triggered the
    // binary-index-skew bug. Layout:
    //
    //   type 0 = record            (later a merge target)
    //   import 1 = (eq 0)          (Type-kind → binary slot 1)
    //   type 2 = func              (a NON-defined type — this
    //                               is where a mis-counted alias
    //                               would land)
    //   import 3 = func-import     (produces core-func space,
    //                               NOT the type space, so it
    //                               must be skipped in the
    //                               binary-type-idx walk)
    //   type 4 = record (dupe)     (structural dupe of type 0)
    //   export 5 = type 4
    //   type 6 = list (type 5)     (referenced later; needs to
    //                               resolve to a defined type)
    //
    // Without the pass's Type-kind-import-counting fix, its
    // running_ty_idx for the type-0 survivor computes to 0, but
    // its actual binary index is also 0 → alias target happens
    // to be right there. For the DUPE (idx 4), the pass without
    // the fix computes running_ty_idx=2 and emits
    // `alias outer 0 <survivor's stored idx>` — which is idx 0
    // because survivor was first-seen; that's still correct in
    // this specific case.
    //
    // The failure mode we want to catch: post-import types
    // getting stored binary indices that DIFFER between the
    // survivor and its use sites — i.e. cases where subsequent
    // types reference the survivor by its actual binary index
    // but the alias remap uses the mis-counted one. So we add a
    // second dupe further down that structurally matches an
    // EARLIER post-import type — that path exposes the skew.
    let mut c = ComponentBuilder::default();

    // type 0 = record — first-seen "survivor" fingerprint.
    let (ty0, enc0) = c.type_defined(None);
    enc0.record([
        ("a", ComponentValType::Primitive(EncPrimitiveValType::U32)),
        ("b", ComponentValType::Primitive(EncPrimitiveValType::U32)),
    ]);

    // Type-kind import (binary type slot 1).
    let _ = c.import(
        "import-type-a",
        ComponentTypeRef::Type(EncTypeBounds::Eq(ty0)),
    );

    // type 2 = list u32 — a distinct structural fingerprint;
    // TypeDedupByAlias won't merge this with anything.
    let (ty2, enc2) = c.type_defined(None);
    enc2.list(ComponentValType::Primitive(EncPrimitiveValType::U32));

    // Another Type-kind import (binary type slot 3).
    let _ = c.import(
        "import-type-b",
        ComponentTypeRef::Type(EncTypeBounds::Eq(ty2)),
    );

    // type 4 = record (a: u32, b: u32) — the actual duplicate
    // of type 0. TypeDedupByAlias must emit
    // `alias outer 0 0` to point at ty0.
    // Without the fix: running_ty_idx for ty0 was 0 (correct),
    // for ty2 was 1 (WRONG — actual is 2), for the dupe is 2
    // (WRONG — actual is 4). But the alias emits the SURVIVOR's
    // stored index which is 0 — still correct. So this dupe
    // alone doesn't fail. Add another dupe below that duplicates
    // ty2 (list u32) to expose the skew.
    let (dupe1, enc_d1) = c.type_defined(None);
    enc_d1.record([
        ("a", ComponentValType::Primitive(EncPrimitiveValType::U32)),
        ("b", ComponentValType::Primitive(EncPrimitiveValType::U32)),
    ]);

    // type 5 = list u32 — duplicate of type 2.
    // The survivor (ty2) has actual binary index 2, but the
    // pass without the fix stored idx 1. So the emitted alias
    // becomes `alias outer 0 1` — pointing at import 1's type
    // slot (an eq-alias of ty0, which is a record). Downstream
    // uses of THIS aliased slot as a "list u32" then break at
    // validation.
    let (dupe2, enc_d2) = c.type_defined(None);
    enc_d2.list(ComponentValType::Primitive(EncPrimitiveValType::U32));

    // Export the two dupes (Type-kind exports produce slots 6 and 7).
    c.export("exp-record", ComponentExportKind::Type, dupe1, None);
    c.export("exp-list", ComponentExportKind::Type, dupe2, None);

    let _ = (survivor_unused(ty0), dupe1, dupe2);
    c.finish()
}

fn survivor_unused<T>(t: T) -> T {
    t
}

#[test]
fn type_dedup_by_alias_survives_type_imports_and_exports() {
    let bytes = component_with_type_imports_exports_and_duplicate_primitive();
    validate_binary(&bytes).expect("hand-built input must be valid");

    let mut ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");
    let mut ctx = PassContext::default();
    let r = TypeDedupByAlias.run(&mut ir, &mut ctx).expect("pass ran");
    assert!(r.changed, "two dupes must merge (record + list)");
    assert_eq!(r.stats.removed_entities, 2, "two dupes merged");

    let out = encode(&ir).expect("encode after TypeDedupByAlias");
    validate_binary(&out).expect("output must validate");

    // Precise assertion: the pass must have emitted TWO
    // Alias::Outer entries. In the intended (fixed) behaviour
    // their targets are the survivor binary indices —
    // 0 (the record) and 2 (the list). If the pass miscounts
    // Type-kind imports, the list-alias points at 1 (a
    // record-import) instead of 2, and this assertion fails.
    let alias_targets: Vec<u32> = ir
        .aliases
        .iter()
        .filter_map(|(_, a)| match a {
            wasmos_component_opt::ir::Alias::Outer {
                kind: wasmos_component_opt::ir::OuterAliasKind::Type,
                count: 0,
                index,
            } => Some(*index),
            _ => None,
        })
        .collect();
    assert_eq!(
        alias_targets.len(),
        2,
        "expected two count-0 outer-Type aliases"
    );
    // Sorted for order-independence.
    let mut targets = alias_targets;
    targets.sort();
    assert_eq!(
        targets,
        vec![0, 2],
        "alias targets must point at survivor binary indices 0 (record) and 2 (list); \
         got {:?} — indicates the pass miscounts type-space slots produced by \
         Type-kind imports/exports",
        targets
    );
}

/// Same shape as `component_with_unused_import_and_used_export`
/// but also declares an Instance type whose body carries no
/// outer-alias refs. Pre-slice this Instance-type entry would
/// have kept DCE's opaque gate closed (blocking compaction);
/// with the refined gate, DCE runs and prunes the unused
/// import.
fn component_unused_import_plus_self_contained_instance_type() -> Vec<u8> {
    let core_bytes = tiny_core_module_run();
    let mut c = ComponentBuilder::default();

    // Type 0: () -> () for the import (unused).
    let (log_ty, mut log_ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    log_ty_enc.params(np).result(None);
    let _log_idx = c.import("log", ComponentTypeRef::Func(log_ty));

    // Self-contained Instance type — no outer-alias decls inside.
    // Populate an inner Func + a couple of exports so it looks
    // like a real interface.
    let mut it = EncInstanceType::new();
    populate_wide_instance_type(&mut it, 4);
    let _it_idx = c.type_instance(None, &it);

    // Live export.
    let (run_ty, mut run_ty_enc) = c.type_function(None);
    run_ty_enc.params(np).result(None);
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let core_inst = c.core_instantiate(None, mod_idx, no_args);
    let core_func = c.core_alias_export(None, core_inst, "run", ExportKind::Func);
    let no_options: [CanonicalOption; 0] = [];
    let comp_func = c.lift_func(None, core_func, run_ty, no_options);
    c.export("run", ComponentExportKind::Func, comp_func, None);

    c.finish()
}

#[test]
fn dce_runs_with_self_contained_instance_type_in_the_arena() {
    // Regression pin for the DCE compaction gate refinement:
    // Instance types with `has_outer_alias_refs=false` no
    // longer block DCE. The input carries one such Instance
    // type plus an unused import — DCE should fire and prune
    // the import.
    let bytes = component_unused_import_plus_self_contained_instance_type();
    let mut ir = parse_verify(&bytes);

    // Sanity: the Instance type in this input is flagged
    // `has_outer_alias_refs=false` (population helper doesn't
    // emit outer aliases).
    let self_contained = ir
        .component_types
        .iter()
        .filter_map(|(_, t)| match t {
            wasmos_component_opt::ir::ComponentType::Instance(it) => Some(it),
            _ => None,
        })
        .all(|it| !it.has_outer_alias_refs);
    assert!(
        self_contained,
        "populate_wide_instance_type must not emit outer aliases; \
         if it does, this test is exercising the wrong code path"
    );
    assert!(!ir.imports.is_empty(), "input must start with an unused import");

    let mut ctx = PassContext::default();
    let r = DeadEntityElimination.run(&mut ir, &mut ctx).unwrap();
    assert!(
        r.changed,
        "DCE must fire on a self-contained Instance-type component; \
         the compaction gate refinement is regressed if this fails"
    );
    assert_eq!(
        ir.imports.len(),
        0,
        "unused import must be pruned by DCE"
    );

    let out = encode_verify(&ir);
    let after = inspect(&out).unwrap();
    assert_eq!(after.sections.component_imports, 0);
}

/// Component with an unused import + an Instance type whose
/// body carries a `Type`-kind `alias outer 1 X`. Pre-slice this
/// would block DCE (has_outer_alias_refs=true blocks the coarse
/// gate). With the refined gate consulting
/// `blocks_compaction()`, DCE runs because the outer alias is
/// Type-kind AND resolved AND no deep outer aliases exist.
fn component_with_type_import_outer_alias_instance_and_unused_import() -> Vec<u8> {
    use wasm_encoder::{Alias as EncAlias, ComponentOuterAliasKind};

    let core_bytes = tiny_core_module_run();
    let mut c = ComponentBuilder::default();

    // Type slot 0: () -> () — a target for the outer alias.
    let (target_ty, mut target_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    target_enc.params(np).result(None);

    // Type slot 1: () -> () for the unused func import.
    let (log_ty, mut log_ty_enc) = c.type_function(None);
    log_ty_enc.params(np).result(None);
    let _log_idx = c.import("log", ComponentTypeRef::Func(log_ty));

    // Instance type body: `alias outer 1 0` (points at the
    // outer func type). Reader records resolved_type_id ->
    // ComponentTypeId(0). Instance itself lands at slot 2.
    let mut it = EncInstanceType::new();
    it.alias(EncAlias::Outer {
        kind: ComponentOuterAliasKind::Type,
        count: 1,
        index: 0,
    });
    let _it_idx = c.type_instance(None, &it);
    let _ = target_ty;

    // Live export.
    let (run_ty, mut run_ty_enc) = c.type_function(None);
    run_ty_enc.params(np).result(None);
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let core_inst = c.core_instantiate(None, mod_idx, no_args);
    let core_func = c.core_alias_export(None, core_inst, "run", ExportKind::Func);
    let no_options: [CanonicalOption; 0] = [];
    let comp_func = c.lift_func(None, core_func, run_ty, no_options);
    c.export("run", ComponentExportKind::Func, comp_func, None);

    c.finish()
}

#[test]
fn dce_runs_with_outer_aliasing_instance_when_alias_resolved() {
    // Regression pin for the DCE gate loosening on outer-
    // aliasing Instance types. The Instance has a Type-kind
    // `alias outer 1 X` that the reader resolves to an outer
    // arena ID. The refined gate accepts it since:
    // - No deep outer aliases (no nested Type sub-decls).
    // - Every top-level OuterAlias is Type-kind AND resolved.
    let bytes = component_with_type_import_outer_alias_instance_and_unused_import();
    validate_binary(&bytes).expect("input validates");
    let mut ir = parse_verify(&bytes);

    // Sanity check the flag shape.
    let it = ir
        .component_types
        .iter()
        .find_map(|(_, t)| match t {
            wasmos_component_opt::ir::ComponentType::Instance(it) => Some(it),
            _ => None,
        })
        .expect("Instance type in arena");
    assert!(
        it.has_outer_alias_refs,
        "reader must flag the outer alias in the Instance body"
    );
    assert!(
        !it.has_deep_outer_alias_refs,
        "no deep outer alias — this body has only a top-level Alias decl"
    );
    let all_resolved = it.decls.iter().all(|d| {
        !matches!(
            d,
            wasmos_component_opt::ir::InstanceDecl::OuterAlias {
                resolved_type_id: None,
                ..
            }
        )
    });
    assert!(
        all_resolved,
        "reader must resolve the Type-kind outer alias to an IR ID"
    );
    assert!(
        !it.blocks_compaction(),
        "blocks_compaction() must return false for a fully-resolved Type-kind alias"
    );

    let mut ctx = PassContext::default();
    let r = DeadEntityElimination.run(&mut ir, &mut ctx).unwrap();
    assert!(
        r.changed,
        "DCE must fire on this component now that the gate consults blocks_compaction()"
    );
    // The unused "log" import must be pruned; the "res" import
    // stays because the Instance type's alias references it.
    let import_names: Vec<&str> = ir
        .imports
        .iter()
        .map(|(_, i)| i.name.as_str())
        .collect();
    assert!(
        !import_names.contains(&"log"),
        "unused log import must be dropped; imports left: {:?}",
        import_names
    );

    let out = encode_verify(&ir);
    validate_binary(&out).expect("output validates");
}

#[test]
fn type_dedup_merges_instance_types_without_outer_alias_refs() {
    // The refined `type_dedup` guard: Instance types with
    // `has_outer_alias_refs=false` now participate in dedup.
    // Two structurally-identical Instance types (no outer
    // aliases inside) should merge; the raw entry count in
    // the outer's arena drops.
    let bytes = component_with_two_identical_instance_types();
    validate_binary(&bytes).expect("input valid");
    let before_size = bytes.len();

    let mut ir = parse(&bytes).expect("parse");
    verify_ir(&ir).expect("verify");

    // Sanity: reader marked both entries has_outer_alias_refs=false.
    let both_flag_clear = ir
        .component_types
        .iter()
        .filter_map(|(_, t)| match t {
            wasmos_component_opt::ir::ComponentType::Instance(it) => Some(it),
            _ => None,
        })
        .all(|it| !it.has_outer_alias_refs);
    assert!(
        both_flag_clear,
        "reader must mark both Instance types as outer-alias-free"
    );

    let mut ctx = PassContext::default();
    let r = TypeDeduplication.run(&mut ir, &mut ctx).expect("pass ran");
    assert!(
        r.changed,
        "type_dedup must fire on same-scope structurally-identical Instance types with no outer aliases"
    );

    // Post-dedup: one Instance survives; the merged entry is
    // dropped from the arena (this pass compacts).
    let inst_count = ir
        .component_types
        .iter()
        .filter(|(_, t)| {
            matches!(t, wasmos_component_opt::ir::ComponentType::Instance(_))
        })
        .count();
    assert_eq!(
        inst_count, 1,
        "expected one Instance type after dedup; got {inst_count}"
    );

    let out = encode(&ir).expect("encode after dedup");
    validate_binary(&out).expect("output valid");
    assert!(
        out.len() < before_size,
        "output must shrink after dedup: {} -> {}",
        before_size,
        out.len()
    );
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
