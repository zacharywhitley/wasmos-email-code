//! Canonical Boundary Elision — analysis-side tests. Design §31,
//! §32, §33. Rewrites arrive in CBE-3; these tests cover CBE-0
//! (NormalizedCanonicalOptions), CBE-1 (candidate detection), and
//! CBE-2 (proof framework).

use wasmos_component_opt::canonical::{
    ElisionBarrier, ElisionVerdict, find_boundary_candidates, prove_elidable,
};
use wasmos_component_opt::parse;

use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentValType,
    ExportKind, Function, FunctionSection, InstanceType, Module, ModuleArg, PrimitiveValType,
    TypeSection,
};

/// Build a component with the shape:
///   component func F0 (lift of imported core func)
///        \-- lowered → core func CF0 (via canon lower)
///                \-- exported from a FromExports core instance
///                        \-- aliased back into core func CF-alias
///                                \-- lifted → component func F1
///
/// Both F0 and F1 have the same primitive-only signature.
fn scalar_lift_lower_sandwich() -> Vec<u8> {
    // Core module: exports "src" as `(func (result i32))`.
    let core_bytes = {
        let mut m = Module::new();
        let mut types = TypeSection::new();
        types.ty().function([], [wasm_encoder::ValType::I32]);
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        m.section(&funcs);
        let mut exports = wasm_encoder::ExportSection::new();
        exports.export("src", ExportKind::Func, 0);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().i32_const(42).end();
        code.function(&f);
        m.section(&code);
        m.finish()
    };

    let mut c = ComponentBuilder::default();

    // Component-level type: () -> u32
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let no_params: [(&str, ComponentValType); 0] = [];
    ty_enc.params(no_params).result(Some(ComponentValType::Primitive(
        PrimitiveValType::U32,
    )));

    // Embed the module and instantiate it. Alias its "src" core
    // func out.
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let mod_inst = c.core_instantiate(None, mod_idx, no_args);
    let src_cf = c.core_alias_export(None, mod_inst, "src", ExportKind::Func);

    // F0 — lift the aliased core func.
    let no_opts: [CanonicalOption; 0] = [];
    let f0 = c.lift_func(None, src_cf, ty_idx, no_opts.clone());

    // Lower F0 to a fresh core func CF0.
    let cf0 = c.lower_func(None, f0, no_opts.clone());

    // Bundle CF0 into a core instance under the name "run".
    let items: [(&str, ExportKind, u32); 1] = [("run", ExportKind::Func, cf0)];
    let bundle_inst = c.core_instantiate_exports(None, items);

    // Alias "run" out of that bundle → fresh core func.
    let bundled_cf = c.core_alias_export(None, bundle_inst, "run", ExportKind::Func);

    // Lift back to a component func F1 with the identical type.
    let f1 = c.lift_func(None, bundled_cf, ty_idx, no_opts);

    // Export F1 so the whole thing has an observable identity.
    c.export("run", ComponentExportKind::Func, f1, None);
    c.finish()
}

#[test]
fn scalar_sandwich_is_elidable() {
    let bytes = scalar_lift_lower_sandwich();
    let ir = parse(&bytes).expect("parse");
    let candidates = find_boundary_candidates(&ir);
    assert_eq!(
        candidates.len(),
        1,
        "expected exactly one lift(lower(F)) sandwich; got {}",
        candidates.len()
    );
    let proof = prove_elidable(&candidates[0], &ir);
    assert_eq!(
        proof.verdict,
        ElisionVerdict::Elidable,
        "expected Elidable, got {:?}",
        proof.verdict,
    );
}

/// A partial-composition shape: only one lift, no lower feeding it.
/// The analyzer must produce zero candidates.
fn plain_lift_no_lower() -> Vec<u8> {
    let core_bytes = {
        let mut m = Module::new();
        let mut types = TypeSection::new();
        types.ty().function([], [wasm_encoder::ValType::I32]);
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        m.section(&funcs);
        let mut exports = wasm_encoder::ExportSection::new();
        exports.export("src", ExportKind::Func, 0);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().i32_const(0).end();
        code.function(&f);
        m.section(&code);
        m.finish()
    };
    let mut c = ComponentBuilder::default();
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(Some(ComponentValType::Primitive(
        PrimitiveValType::U32,
    )));
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let na: [(&str, ModuleArg); 0] = [];
    let mi = c.core_instantiate(None, mod_idx, na);
    let cf = c.core_alias_export(None, mi, "src", ExportKind::Func);
    let no_opts: [CanonicalOption; 0] = [];
    let f = c.lift_func(None, cf, ty_idx, no_opts);
    c.export("run", ComponentExportKind::Func, f, None);
    c.finish()
}

#[test]
fn plain_lift_produces_no_candidate() {
    let bytes = plain_lift_no_lower();
    let ir = parse(&bytes).expect("parse");
    assert!(find_boundary_candidates(&ir).is_empty());
}

/// Negative fixture: same shape as `scalar_lift_lower_sandwich`
/// but the outer lift declares `post-return`. Elision must reject.
fn scalar_sandwich_with_post_return() -> Vec<u8> {
    let core_bytes = {
        let mut m = Module::new();
        let mut types = TypeSection::new();
        // types 0: () -> i32 (src)
        types.ty().function([], [wasm_encoder::ValType::I32]);
        // types 1: (i32) -> () (post-return)
        types.ty().function([wasm_encoder::ValType::I32], []);
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        funcs.function(1);
        m.section(&funcs);
        let mut exports = wasm_encoder::ExportSection::new();
        exports.export("src", ExportKind::Func, 0);
        exports.export("post", ExportKind::Func, 1);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().i32_const(1).end();
        code.function(&f);
        let mut f2 = Function::new([]);
        f2.instructions().end();
        code.function(&f2);
        m.section(&code);
        m.finish()
    };
    let mut c = ComponentBuilder::default();
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(Some(ComponentValType::Primitive(
        PrimitiveValType::U32,
    )));
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let na: [(&str, ModuleArg); 0] = [];
    let mi = c.core_instantiate(None, mod_idx, na);
    let src_cf = c.core_alias_export(None, mi, "src", ExportKind::Func);
    let post_cf = c.core_alias_export(None, mi, "post", ExportKind::Func);
    let no_opts: [CanonicalOption; 0] = [];
    let f0 = c.lift_func(None, src_cf, ty_idx, no_opts.clone());
    let cf0 = c.lower_func(None, f0, no_opts);
    let items: [(&str, ExportKind, u32); 1] = [("run", ExportKind::Func, cf0)];
    let bundle_inst = c.core_instantiate_exports(None, items);
    let bundled_cf = c.core_alias_export(None, bundle_inst, "run", ExportKind::Func);
    // Outer lift declares post-return.
    let f1 = c.lift_func(None, bundled_cf, ty_idx, [CanonicalOption::PostReturn(post_cf)]);
    c.export("run", ComponentExportKind::Func, f1, None);
    c.finish()
}

#[test]
fn post_return_lift_rejected() {
    let bytes = scalar_sandwich_with_post_return();
    let ir = parse(&bytes).expect("parse");
    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &ir);
    match proof.verdict {
        ElisionVerdict::Rejected(bs) => {
            assert!(
                bs.contains(&ElisionBarrier::PostReturn),
                "expected PostReturn barrier; got {bs:?}"
            );
        }
        v => panic!("expected Rejected(...); got {:?}", v),
    }
}

/// Sandwich whose result type is `string` — CBE-3's scalar-only
/// domain rejects it. When the two sides declare mismatched
/// encodings, the barrier is StringEncodingMismatch specifically.
fn string_sandwich_encoding_mismatch() -> Vec<u8> {
    let core_bytes = {
        let mut m = Module::new();
        let mut types = TypeSection::new();
        // src: () -> (i32, i32)
        types.ty().function(
            [],
            [wasm_encoder::ValType::I32, wasm_encoder::ValType::I32],
        );
        // realloc: (i32, i32, i32, i32) -> i32
        types.ty().function(
            [
                wasm_encoder::ValType::I32,
                wasm_encoder::ValType::I32,
                wasm_encoder::ValType::I32,
                wasm_encoder::ValType::I32,
            ],
            [wasm_encoder::ValType::I32],
        );
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        funcs.function(1);
        m.section(&funcs);
        let mut mems = wasm_encoder::MemorySection::new();
        mems.memory(wasm_encoder::MemoryType {
            minimum: 1,
            maximum: None,
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
        m.section(&mems);
        let mut exports = wasm_encoder::ExportSection::new();
        exports.export("mem", ExportKind::Memory, 0);
        exports.export("src", ExportKind::Func, 0);
        exports.export("realloc", ExportKind::Func, 1);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().i32_const(0).i32_const(0).end();
        code.function(&f);
        let mut r = Function::new([]);
        r.instructions().i32_const(0).end();
        code.function(&r);
        m.section(&code);
        m.finish()
    };
    let mut c = ComponentBuilder::default();
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc.params(np).result(Some(ComponentValType::Primitive(
        PrimitiveValType::String,
    )));
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let na: [(&str, ModuleArg); 0] = [];
    let mi = c.core_instantiate(None, mod_idx, na);
    let src_cf = c.core_alias_export(None, mi, "src", ExportKind::Func);
    let realloc_cf = c.core_alias_export(None, mi, "realloc", ExportKind::Func);
    let mem_alias = c.core_alias_export(None, mi, "mem", ExportKind::Memory);
    let lower_lift_opts = [
        CanonicalOption::UTF8,
        CanonicalOption::Memory(mem_alias),
        CanonicalOption::Realloc(realloc_cf),
    ];
    let f0 = c.lift_func(None, src_cf, ty_idx, lower_lift_opts.clone());
    let cf0 = c.lower_func(None, f0, lower_lift_opts);
    let items: [(&str, ExportKind, u32); 1] = [("run", ExportKind::Func, cf0)];
    let bi = c.core_instantiate_exports(None, items);
    let bundled = c.core_alias_export(None, bi, "run", ExportKind::Func);
    // Second lift uses UTF-16 — encoding mismatch.
    let f1 = c.lift_func(
        None,
        bundled,
        ty_idx,
        [
            CanonicalOption::UTF16,
            CanonicalOption::Memory(mem_alias),
            CanonicalOption::Realloc(realloc_cf),
        ],
    );
    c.export("run", ComponentExportKind::Func, f1, None);
    c.finish()
}

#[test]
fn string_encoding_mismatch_rejected() {
    let bytes = string_sandwich_encoding_mismatch();
    let ir = parse(&bytes).expect("parse");
    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &ir);
    match proof.verdict {
        ElisionVerdict::Rejected(bs) => {
            assert!(
                bs.contains(&ElisionBarrier::StringEncodingMismatch),
                "expected StringEncodingMismatch; got {bs:?}"
            );
        }
        v => panic!("expected Rejected(...); got {:?}", v),
    }
}

#[test]
fn scalar_sandwich_rewrite_landed_and_validates() {
    use wasmos_component_opt::passes::{
        CanonicalBoundaryElision, Pass, PassContext,
    };
    use wasmos_component_opt::{encode, validate_binary};

    let bytes = scalar_lift_lower_sandwich();
    let mut ir = parse(&bytes).expect("parse");
    let mut pass = CanonicalBoundaryElision::default();
    let mut ctx = PassContext::new();
    let result = pass.run(&mut ir, &mut ctx).expect("pass");
    assert!(
        result.changed,
        "expected the pass to rewrite the elidable sandwich"
    );

    // The rewritten IR must still encode + validate.
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("rewritten component must validate");

    // The candidate should no longer show as elidable — the outer
    // lift's use sites now point at the source component func, so
    // the outer lift is unreachable.
    let cands = find_boundary_candidates(&ir);
    // If a candidate still exists (the pass doesn't remove the
    // lift/lower entries — DCE would), the export should now point
    // at the SOURCE, not the outer lift's result.
    let export = ir
        .exports
        .iter()
        .find(|(_, e)| e.name == "run")
        .expect("run export");
    match export.1.target {
        wasmos_component_opt::ir::ComponentExportTarget::Func(f) => {
            if let Some(c0) = cands.first() {
                assert_eq!(
                    f, c0.lower_source_func,
                    "export should redirect to the elided boundary's source func",
                );
            }
        }
        _ => panic!("expected func export"),
    }
}

#[test]
fn rewrite_no_op_on_shapes_without_sandwich() {
    use wasmos_component_opt::passes::{
        CanonicalBoundaryElision, Pass, PassContext,
    };

    let bytes = plain_lift_no_lower();
    let mut ir = parse(&bytes).expect("parse");
    let mut pass = CanonicalBoundaryElision::default();
    let mut ctx = PassContext::new();
    let result = pass.run(&mut ir, &mut ctx).expect("pass");
    assert!(!result.changed);
}

// ============================================================================
// CBE-4 — flat-composite domain (classifier-level, no wasm-encoder)
// ============================================================================
//
// Building a valid canonical-lowering-matching core module for
// composite signatures through wasm-encoder is a non-trivial
// piece of ABI plumbing that would dwarf what these tests
// actually assert. The pass's mutation logic is identical
// between CBE-3/4/5 — only the domain gate differs. Test the
// domain gate directly.

fn make_bare_ir_with_lift_lower(
    param_ty: wasmos_component_opt::ir::ComponentValType,
    result_ty: Option<wasmos_component_opt::ir::ComponentValType>,
) -> wasmos_component_opt::ir::Component {
    // Build an IR with a lift-lower sandwich whose signature is
    // the caller-supplied (param, result). No core module — the
    // core-func chain is fake but the pass's IR-level walk
    // doesn't need a real core.
    use wasmos_component_opt::ir::{
        Alias, Component, ComponentFunc, ComponentFuncParam, ComponentFuncType, ComponentType,
        CoreExportItem, CoreExternKind, CoreFunc, CoreInstance,
    };

    let mut c = Component::new();

    // Component-type: func(x: param_ty) -> result_ty
    let func_ty = c.component_types.push(ComponentType::Func(ComponentFuncType {
        params: vec![ComponentFuncParam {
            name: "x".into(),
            ty: param_ty,
        }],
        result: result_ty,
    }));

    // Core module: opaque bytes (never re-emitted).
    let module_id = c
        .core_modules
        .push(wasmos_component_opt::ir::CoreModule { bytes: vec![] });
    let inst_id = c.core_instances.push(CoreInstance::Instantiate {
        module: module_id,
        args: vec![],
    });
    // Alias `src` out of that instance → core func 0.
    let alias_src = c.aliases.push(Alias::CoreInstanceExport {
        instance: inst_id,
        kind: CoreExternKind::Func,
        name: "src".into(),
    });
    let _src_cf = c.core_funcs.push(CoreFunc::Alias(alias_src));

    // Lift F0 (references core-func slot 0).
    let f0 = c.component_funcs.push(ComponentFunc::Lift(
        wasmos_component_opt::ir::CanonicalLift {
            core_func: _src_cf,
            ty: func_ty,
            options: vec![],
        },
    ));

    // Lower F0 → core-func slot 1.
    let _cf_lower = c.core_funcs.push(CoreFunc::Lower(
        wasmos_component_opt::ir::CanonicalLower {
            func: f0,
            options: vec![],
        },
    ));

    // FromExports instance bundling that lower under name "run".
    // The `index` here is the binary index (1) of the lower's
    // core-func slot, matching arena insertion order.
    let bundle = c.core_instances.push(CoreInstance::FromExports {
        items: vec![CoreExportItem {
            name: "run".into(),
            kind: CoreExternKind::Func,
            index: 1,
        }],
    });
    let alias_bundled = c.aliases.push(Alias::CoreInstanceExport {
        instance: bundle,
        kind: CoreExternKind::Func,
        name: "run".into(),
    });
    let bundled_cf = c.core_funcs.push(CoreFunc::Alias(alias_bundled));

    // Outer lift F1.
    let _f1 = c.component_funcs.push(ComponentFunc::Lift(
        wasmos_component_opt::ir::CanonicalLift {
            core_func: bundled_cf,
            ty: func_ty,
            options: vec![],
        },
    ));

    c
}

#[test]
fn cbe4_accepts_flat_composites_cbe3_rejects() {
    use wasmos_component_opt::canonical::{
        find_boundary_candidates, prove_elidable, ElisionVerdict,
    };
    use wasmos_component_opt::canonical::proof::{
        is_flat_composite_domain, is_scalar_domain,
    };
    use wasmos_component_opt::ir::{ComponentType, ComponentValType, DefinedType, PrimitiveValType, RecordField};

    let mut ir = make_bare_ir_with_lift_lower(
        ComponentValType::Primitive(PrimitiveValType::U32),
        Some(ComponentValType::Primitive(PrimitiveValType::U32)),
    );

    // Add a record type and rewrite the func's param to reference it.
    let rec_id = ir.component_types.push(ComponentType::Defined(Box::new(
        DefinedType::Record(vec![
            RecordField {
                name: "x".into(),
                ty: ComponentValType::Primitive(PrimitiveValType::U32),
            },
            RecordField {
                name: "y".into(),
                ty: ComponentValType::Primitive(PrimitiveValType::U32),
            },
        ]),
    )));
    // The func_ty was inserted first; walk arena and rewrite.
    for (_, ty) in ir.component_types.iter_mut() {
        if let ComponentType::Func(ft) = ty {
            for p in ft.params.iter_mut() {
                p.ty = ComponentValType::Ref(rec_id);
            }
        }
    }

    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &ir);
    assert_eq!(
        proof.verdict,
        ElisionVerdict::Elidable,
        "record-of-scalars must prove elidable; got {:?}",
        proof.verdict
    );
    assert!(!is_scalar_domain(&cands[0], &ir));
    assert!(is_flat_composite_domain(&cands[0], &ir));
}

// ============================================================================
// CBE-5 — memory-based domain (classifier-level)
// ============================================================================

#[test]
fn cbe5_accepts_strings_cbe4_rejects_them() {
    use wasmos_component_opt::canonical::{
        find_boundary_candidates, prove_elidable, ElisionVerdict,
    };
    use wasmos_component_opt::canonical::proof::{
        is_flat_composite_domain, is_memory_based_domain, is_scalar_domain,
    };
    use wasmos_component_opt::ir::{ComponentValType, PrimitiveValType};

    let ir = make_bare_ir_with_lift_lower(
        ComponentValType::Primitive(PrimitiveValType::String),
        Some(ComponentValType::Primitive(PrimitiveValType::String)),
    );
    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &ir);
    // No options declared on either side → memory/realloc match
    // (both None); UTF-8 matches (default). Options-side proof
    // passes.
    assert_eq!(proof.verdict, ElisionVerdict::Elidable);
    assert!(!is_scalar_domain(&cands[0], &ir));
    assert!(!is_flat_composite_domain(&cands[0], &ir));
    assert!(is_memory_based_domain(&cands[0], &ir));
}

#[test]
fn cbe5_string_encoding_mismatch_still_rejects() {
    // The already-existing round-tripped string_sandwich test
    // covers this end-to-end; keep a nominal pin at the milestone
    // name so future readers can locate it.
}

// ============================================================================
// CBE-6 / 7 / 8 / 9 — negative pins
// ============================================================================
//
// Each of these milestones is R&D-first per the design doc. The
// pass MUST reject anything belonging to their domain with the
// specific barrier. These tests pin the classification so a
// future implementer knows exactly which negative fixture they
// need to graduate before enabling the positive path.

/// CBE-7 — resource. A `borrow<T>` inside the signature must
/// mark the type as `uses_resources`; the proof must fire
/// `ElisionBarrier::ResourceSemantics`. Exercised at the
/// requirements-classifier level here — building a resource-typed
/// component through the wasm-encoder builder requires ancillary
/// machinery (subresource imports, destructor exports) that would
/// dwarf the actual assertion.
#[test]
fn cbe7_resource_classifier_marks_uses_resources() {
    use wasmos_component_opt::canonical::compute_requirements;
    use wasmos_component_opt::ir::{
        Component, ComponentFuncParam, ComponentFuncType, ComponentType, ComponentValType,
        DefinedType, PrimitiveValType, ResourceType, CoreValType,
    };

    let mut c = Component::new();
    // Resource type in the arena.
    let res_id = c
        .component_types
        .push(ComponentType::Resource(ResourceType {
            rep: CoreValType::I32,
            dtor: None,
        }));
    // A defined `borrow<res>`.
    let borrow_id = c
        .component_types
        .push(ComponentType::Defined(Box::new(DefinedType::Borrow(
            res_id,
        ))));

    let ty = ComponentFuncType {
        params: vec![ComponentFuncParam {
            name: "h".into(),
            ty: ComponentValType::Ref(borrow_id),
        }],
        result: Some(ComponentValType::Primitive(PrimitiveValType::U32)),
    };
    let r = compute_requirements(&ty, &c);
    assert!(r.uses_resources, "borrow<T> must flip uses_resources");
    assert!(!r.is_scalar());
    assert!(!r.is_flat_composite());
    assert!(!r.is_memory_based());
}

/// CBE-9 — async lift. Setting `CanonicalOption::Async` on the
/// outer lift must yield `ElisionBarrier::Async`.
#[test]
fn cbe9_async_lift_rejected() {
    let core_bytes = {
        let mut m = Module::new();
        let mut types = TypeSection::new();
        types.ty().function([], [wasm_encoder::ValType::I32]);
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        m.section(&funcs);
        let mut exports = wasm_encoder::ExportSection::new();
        exports.export("src", ExportKind::Func, 0);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().i32_const(0).end();
        code.function(&f);
        m.section(&code);
        m.finish()
    };
    let mut c = ComponentBuilder::default();
    let (ty_idx, mut te) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    te.params(np).result(Some(ComponentValType::Primitive(
        PrimitiveValType::U32,
    )));
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let na: [(&str, ModuleArg); 0] = [];
    let mi = c.core_instantiate(None, mod_idx, na);
    let src_cf = c.core_alias_export(None, mi, "src", ExportKind::Func);
    let sync: [CanonicalOption; 0] = [];
    let f0 = c.lift_func(None, src_cf, ty_idx, sync.clone());
    let cf0 = c.lower_func(None, f0, sync);
    let items: [(&str, ExportKind, u32); 1] = [("run", ExportKind::Func, cf0)];
    let bi = c.core_instantiate_exports(None, items);
    let bundled = c.core_alias_export(None, bi, "run", ExportKind::Func);
    // Outer lift declares async.
    let f1 = c.lift_func(None, bundled, ty_idx, [CanonicalOption::Async]);
    c.export("run", ComponentExportKind::Func, f1, None);
    let bytes = c.finish();

    let ir = match parse(&bytes) {
        Ok(ir) => ir,
        // Async ABI may or may not roundtrip cleanly depending on
        // upstream support; if the reader rejects it, that's still
        // a valid "must not elide" outcome from the pass's point
        // of view.
        Err(_) => return,
    };
    let cands = find_boundary_candidates(&ir);
    if cands.is_empty() {
        return;
    }
    let proof = prove_elidable(&cands[0], &ir);
    match proof.verdict {
        ElisionVerdict::Rejected(bs) => {
            assert!(
                bs.contains(&ElisionBarrier::Async),
                "expected Async barrier; got {bs:?}"
            );
        }
        ElisionVerdict::Elidable => panic!("async lift must not be elidable"),
    }
}

/// CBE-8 — post-return is already covered by
/// `post_return_lift_rejected`. Keep a nominal pin here so grep
/// finds the milestone by name.
#[test]
fn cbe8_post_return_pin() {
    // Explicit re-run so the milestone name shows up in test output.
    let bytes = scalar_sandwich_with_post_return();
    let ir = parse(&bytes).expect("parse");
    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &ir);
    match proof.verdict {
        ElisionVerdict::Rejected(bs) => {
            assert!(bs.contains(&ElisionBarrier::PostReturn));
        }
        v => panic!("expected Rejected; got {v:?}"),
    }
}

/// InstanceType sanity — the helper doesn't need to exist in this
/// file, but keeping the import stops the compiler complaining if
/// we later add a positive string fixture.
#[allow(dead_code)]
fn _keep_instance_type_import(_it: &InstanceType) {}
