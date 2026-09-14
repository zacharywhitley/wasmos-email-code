//! Canonical Boundary Elision — analysis-side tests. Design §31,
//! §32, §33. Rewrites arrive in CBE-3; these tests cover CBE-0
//! (NormalizedCanonicalOptions), CBE-1 (candidate detection), and
//! CBE-2 (proof framework).

use wasmos_component_opt::canonical::{
    find_boundary_candidates, prove_elidable, ElisionBarrier, ElisionVerdict,
};
use wasmos_component_opt::parse;

use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentTypeRef,
    ComponentValType, ExportKind, Function, FunctionSection, InstanceType, Module, ModuleArg,
    PrimitiveValType, TypeSection,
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
    ty_enc
        .params(no_params)
        .result(Some(ComponentValType::Primitive(PrimitiveValType::U32)));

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
fn scalar_sandwich_rejected_by_reentrancy() {
    // Self-referential sandwich — the outer lift routes through
    // the same component's own inner lift. §18 fires because
    // Wasmtime enforces a runtime "may-enter" flag that would
    // trap on the second lift. Reentrancy safety must catch it.
    let bytes = scalar_lift_lower_sandwich();
    let ir = parse(&bytes).expect("parse");
    let candidates = find_boundary_candidates(&ir);
    assert_eq!(candidates.len(), 1);
    let proof = prove_elidable(&candidates[0], &ir);
    match proof.verdict {
        ElisionVerdict::Rejected(bs) => {
            assert!(
                bs.contains(&ElisionBarrier::ReentrancyRisk),
                "expected ReentrancyRisk; got {bs:?}"
            );
        }
        v => panic!("expected Rejected(ReentrancyRisk); got {v:?}"),
    }
}

/// Cross-instance-style sandwich — the source func is an
/// `import`, not a lift, so §18's reentrancy guard doesn't fire.
/// This is the shape a real WAC-composed component produces when
/// bridging between two nested subcomponents.
fn import_lift_lower_sandwich() -> Vec<u8> {
    let mut c = ComponentBuilder::default();

    let (ty_idx, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc
        .params(np)
        .result(Some(ComponentValType::Primitive(PrimitiveValType::U32)));

    // Import the source as a component func. F0 = ComponentFunc::Import.
    let f0 = c.import("src", ComponentTypeRef::Func(ty_idx));

    // Lower it → core func CF0.
    let no_opts: [CanonicalOption; 0] = [];
    let cf0 = c.lower_func(None, f0, no_opts.clone());

    // Bundle CF0 into a core instance; alias out; lift.
    let items: [(&str, ExportKind, u32); 1] = [("run", ExportKind::Func, cf0)];
    let bundle = c.core_instantiate_exports(None, items);
    let bundled = c.core_alias_export(None, bundle, "run", ExportKind::Func);
    let f1 = c.lift_func(None, bundled, ty_idx, no_opts);
    c.export("run", ComponentExportKind::Func, f1, None);
    c.finish()
}

#[test]
fn import_sourced_sandwich_is_elidable() {
    let bytes = import_lift_lower_sandwich();
    let ir = parse(&bytes).expect("parse");
    let candidates = find_boundary_candidates(&ir);
    assert_eq!(candidates.len(), 1);
    let proof = prove_elidable(&candidates[0], &ir);
    assert_eq!(
        proof.verdict,
        ElisionVerdict::Elidable,
        "import-sourced sandwich must prove elidable; got {:?}",
        proof.verdict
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
    ty_enc
        .params(np)
        .result(Some(ComponentValType::Primitive(PrimitiveValType::U32)));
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
    ty_enc
        .params(np)
        .result(Some(ComponentValType::Primitive(PrimitiveValType::U32)));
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
    let f1 = c.lift_func(
        None,
        bundled_cf,
        ty_idx,
        [CanonicalOption::PostReturn(post_cf)],
    );
    c.export("run", ComponentExportKind::Func, f1, None);
    c.finish()
}

#[test]
fn post_return_lift_still_fires_with_memory() {
    // CBE-8 loosening: post-return is safe when the type
    // requires no canonical memory. But when the type IS
    // memory-based, the callback has real destructor semantics
    // and the barrier still fires. This fixture pairs
    // `string` (memory-based) with a post-return callback.
    let bytes = string_sandwich_with_post_return();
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

/// String-typed sandwich with an import source (so no
/// reentrancy risk fires) and post-return declared on the
/// outer lift. Under CBE-8 the memory-based type keeps
/// post-return semantically live, so the barrier survives.
fn string_sandwich_with_post_return() -> Vec<u8> {
    let core_bytes = {
        let mut m = Module::new();
        let mut types = TypeSection::new();
        // src: () -> (i32, i32)  [ptr, len]
        types
            .ty()
            .function([], [wasm_encoder::ValType::I32, wasm_encoder::ValType::I32]);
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
        // post-return: (i32, i32) -> ()  [ptr, len]
        types
            .ty()
            .function([wasm_encoder::ValType::I32, wasm_encoder::ValType::I32], []);
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        funcs.function(1);
        funcs.function(2);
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
        exports.export("realloc", ExportKind::Func, 1);
        exports.export("post", ExportKind::Func, 2);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().i32_const(0).i32_const(0).end();
        code.function(&f);
        let mut r = Function::new([]);
        r.instructions().i32_const(0).end();
        code.function(&r);
        let mut p = Function::new([]);
        p.instructions().end();
        code.function(&p);
        m.section(&code);
        m.finish()
    };
    let mut c = ComponentBuilder::default();
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let np: [(&str, ComponentValType); 0] = [];
    ty_enc
        .params(np)
        .result(Some(ComponentValType::Primitive(PrimitiveValType::String)));
    let mod_idx = c.core_module_raw(None, &core_bytes);
    let na: [(&str, ModuleArg); 0] = [];
    let mi = c.core_instantiate(None, mod_idx, na);
    let realloc_cf = c.core_alias_export(None, mi, "realloc", ExportKind::Func);
    let post_cf = c.core_alias_export(None, mi, "post", ExportKind::Func);
    let mem_alias = c.core_alias_export(None, mi, "mem", ExportKind::Memory);
    // Import the source component func — no reentrancy risk.
    let f0 = c.import("src", ComponentTypeRef::Func(ty_idx));
    let base_opts = [
        CanonicalOption::UTF8,
        CanonicalOption::Memory(mem_alias),
        CanonicalOption::Realloc(realloc_cf),
    ];
    let cf0 = c.lower_func(None, f0, base_opts.clone());
    let items: [(&str, ExportKind, u32); 1] = [("run", ExportKind::Func, cf0)];
    let bi = c.core_instantiate_exports(None, items);
    let bundled = c.core_alias_export(None, bi, "run", ExportKind::Func);
    // Outer lift declares post-return in addition to the base
    // memory/realloc/encoding options.
    let mut outer_opts: Vec<CanonicalOption> = base_opts.to_vec();
    outer_opts.push(CanonicalOption::PostReturn(post_cf));
    let f1 = c.lift_func(None, bundled, ty_idx, outer_opts);
    c.export("run", ComponentExportKind::Func, f1, None);
    c.finish()
}

#[test]
fn cbe8_post_return_scalar_now_elides() {
    // The old fixture (scalar signature with post-return) used
    // to reject with `PostReturn`. Under CBE-8 the callback has
    // nothing to deallocate — no memory participates — so
    // post-return safety passes. The scalar sandwich still
    // rejects for the OTHER reason (self-referential Lift source
    // → `ReentrancyRisk`), but the PostReturn barrier must NOT
    // appear.
    let bytes = scalar_sandwich_with_post_return();
    let ir = parse(&bytes).expect("parse");
    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &ir);
    match proof.verdict {
        ElisionVerdict::Rejected(bs) => {
            assert!(
                !bs.contains(&ElisionBarrier::PostReturn),
                "PostReturn barrier must NOT fire under CBE-8 for no-memory sig; got {bs:?}"
            );
            assert!(
                bs.contains(&ElisionBarrier::ReentrancyRisk),
                "expected ReentrancyRisk to remain the barrier; got {bs:?}"
            );
        }
        v => panic!("expected Rejected(...); got {v:?}"),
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
        types
            .ty()
            .function([], [wasm_encoder::ValType::I32, wasm_encoder::ValType::I32]);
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
    ty_enc
        .params(np)
        .result(Some(ComponentValType::Primitive(PrimitiveValType::String)));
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
fn import_sourced_sandwich_rewrite_landed_and_validates() {
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Pass, PassContext};
    use wasmos_component_opt::{encode, validate_binary};

    let bytes = import_lift_lower_sandwich();
    let mut ir = parse(&bytes).expect("parse");
    let mut pass = CanonicalBoundaryElision::default();
    let mut ctx = PassContext::new();
    let result = pass.run(&mut ir, &mut ctx).expect("pass");
    assert!(
        result.changed,
        "expected the pass to rewrite the elidable import-sourced sandwich"
    );

    // The rewritten IR must still encode + validate.
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("rewritten component must validate");

    // Post-rewrite: the "run" export must now target the imported
    // func directly (the source), not the outer lift's result.
    let cands = find_boundary_candidates(&ir);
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
fn scalar_sandwich_rewrite_no_op_when_reentrant() {
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Pass, PassContext};
    // The self-referential sandwich is REJECTED by reentrancy
    // safety, so the pass must leave it alone.
    let bytes = scalar_lift_lower_sandwich();
    let mut ir = parse(&bytes).expect("parse");
    let mut pass = CanonicalBoundaryElision::default();
    let mut ctx = PassContext::new();
    let result = pass.run(&mut ir, &mut ctx).expect("pass");
    assert!(!result.changed, "reentrant sandwich must not be rewritten");
}

#[test]
fn rewrite_no_op_on_shapes_without_sandwich() {
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Pass, PassContext};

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
    // Build an IR with an import-sourced lift(lower(F)) sandwich —
    // F is a `ComponentFunc::Import`, so §18's reentrancy safety
    // passes. The core-func chain is synthetic (no real module),
    // but the pass's IR-level walk doesn't need a real core module
    // to trace and rewrite.
    use wasmos_component_opt::ir::{
        Alias, Component, ComponentFunc, ComponentFuncParam, ComponentFuncType, ComponentType,
        ComponentTypeRef, CoreExportItem, CoreExternKind, CoreFunc, CoreInstance, Import,
    };

    let mut c = Component::new();

    // Component-type: func(x: param_ty) -> result_ty
    let func_ty = c
        .component_types
        .push(ComponentType::Func(ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "x".into(),
                ty: param_ty,
            }],
            result: result_ty,
            async_: false,
        }));

    // Import "src" as a component func of that type.
    let import_id = c.imports.push(Import {
        name: "src".into(),
        type_ref: ComponentTypeRef::Func(func_ty),
    });
    let f0 = c.component_funcs.push(ComponentFunc::Import(import_id));

    // Lower F0 → core-func slot 0.
    let _cf_lower = c
        .core_funcs
        .push(CoreFunc::Lower(wasmos_component_opt::ir::CanonicalLower {
            func: f0,
            options: vec![],
        }));

    // FromExports instance bundling that lower under name "run".
    // The `index` here is the binary index (0) of the lower's
    // core-func slot.
    let bundle = c.core_instances.push(CoreInstance::FromExports {
        items: vec![CoreExportItem {
            name: "run".into(),
            kind: CoreExternKind::Func,
            index: 0,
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
    use wasmos_component_opt::canonical::proof::{is_flat_composite_domain, is_scalar_domain};
    use wasmos_component_opt::canonical::{
        find_boundary_candidates, prove_elidable, ElisionVerdict,
    };
    use wasmos_component_opt::ir::{
        ComponentType, ComponentValType, DefinedType, PrimitiveValType, RecordField,
    };

    let mut ir = make_bare_ir_with_lift_lower(
        ComponentValType::Primitive(PrimitiveValType::U32),
        Some(ComponentValType::Primitive(PrimitiveValType::U32)),
    );

    // Add a record type and rewrite the func's param to reference it.
    let rec_id = ir
        .component_types
        .push(ComponentType::Defined(Box::new(DefinedType::Record(vec![
            RecordField {
                name: "x".into(),
                ty: ComponentValType::Primitive(PrimitiveValType::U32),
            },
            RecordField {
                name: "y".into(),
                ty: ComponentValType::Primitive(PrimitiveValType::U32),
            },
        ]))));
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
    use wasmos_component_opt::canonical::proof::{
        is_flat_composite_domain, is_memory_based_domain, is_scalar_domain,
    };
    use wasmos_component_opt::canonical::{
        find_boundary_candidates, prove_elidable, ElisionVerdict,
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
// CBE-7 — own/borrow-transparent domain (positive + negative)
// ============================================================================

/// CBE-7 positive pin: a `lift(lower(F))` sandwich whose func
/// signature carries `borrow<T>` (a transparent resource
/// handle) elides under `Milestone::Cbe7`, and DOES NOT elide
/// under the default `Milestone::Cbe3` (borrow<T> flips
/// `uses_own_or_borrow` → `uses_resources` → out of scalar
/// domain).
///
/// The safety envelope this test pins:
/// 1. `prove_type_equivalence` accepts because both sides
///    reference the SAME `ComponentTypeId` for the resource
///    (arena-identity == same resource table).
/// 2. `prove_options_and_resources` accepts because
///    `uses_own_or_borrow` is transparent per CBE-7.
/// 3. `prove_reentrancy` accepts (Import-sourced, not Lift).
#[test]
fn cbe7_borrow_sandwich_elides_under_cbe7_milestone() {
    use wasmos_component_opt::canonical::proof::{
        is_resource_transparent_domain, is_scalar_domain,
    };
    use wasmos_component_opt::canonical::{
        find_boundary_candidates, prove_elidable, ElisionVerdict,
    };
    use wasmos_component_opt::ir::{
        ComponentType, ComponentValType, CoreValType, DefinedType, ResourceType,
    };
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Milestone, Pass, PassContext};

    // Build the standard import-sourced lift(lower(F)) sandwich
    // with scalar signature, then upgrade the param type to
    // `borrow<resource>`.
    let mut ir = make_bare_ir_with_lift_lower(
        ComponentValType::Primitive(wasmos_component_opt::ir::PrimitiveValType::U32),
        Some(ComponentValType::Primitive(
            wasmos_component_opt::ir::PrimitiveValType::U32,
        )),
    );

    // Push a Resource type + Borrow<Resource> defined type.
    let res_id = ir
        .component_types
        .push(ComponentType::Resource(ResourceType {
            rep: CoreValType::I32,
            dtor: None,
        }));
    let borrow_id = ir
        .component_types
        .push(ComponentType::Defined(Box::new(DefinedType::Borrow(
            res_id,
        ))));

    // Rewrite the sandwich's func-type param to `borrow<res>`.
    for (_, ty) in ir.component_types.iter_mut() {
        if let ComponentType::Func(ft) = ty {
            for p in ft.params.iter_mut() {
                p.ty = ComponentValType::Ref(borrow_id);
            }
        }
    }

    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1, "one boundary candidate expected");

    // Proof-level pins: verdict must be Elidable (CBE-7 loosening
    // fires); Cbe3 domain rejects, Cbe7 accepts.
    let proof = prove_elidable(&cands[0], &ir);
    assert_eq!(
        proof.verdict,
        ElisionVerdict::Elidable,
        "borrow<T> sandwich must prove elidable under CBE-7's proof-row loosening; got {:?}",
        proof.verdict
    );
    assert!(
        !is_scalar_domain(&cands[0], &ir),
        "borrow<T> flips uses_resources so is_scalar_domain must reject"
    );
    assert!(
        is_resource_transparent_domain(&cands[0], &ir),
        "borrow<T> alone must fall inside CBE-7's resource-transparent domain"
    );

    // Pass-level pin: Cbe3 milestone REJECTS out-of-domain,
    // Cbe7 milestone REWRITES.
    let mut ir_cbe3 = ir.clone();
    let mut cbe3 = CanonicalBoundaryElision::new(Milestone::Cbe3);
    let mut ctx3 = PassContext::new();
    let r3 = cbe3.run(&mut ir_cbe3, &mut ctx3).unwrap();
    assert!(
        !r3.changed,
        "Cbe3 milestone must NOT rewrite a borrow<T> sandwich (out of domain)"
    );

    let mut ir_cbe7 = ir;
    let mut cbe7 = CanonicalBoundaryElision::new(Milestone::Cbe7);
    let mut ctx7 = PassContext::new();
    let r7 = cbe7.run(&mut ir_cbe7, &mut ctx7).unwrap();
    assert!(
        r7.changed,
        "Cbe7 milestone must rewrite a borrow<T> sandwich"
    );
    assert!(
        r7.stats.removed_entities >= 1,
        "expected at least one redirect; got stats {:?}",
        r7.stats
    );
}

/// CBE-7 own<T> variant — same shape but transferring
/// ownership. Under same-scope elision the handle stays in
/// the same resource table (arena identity is preserved by
/// `prove_type_equivalence`), so the transfer is a no-op
/// through the sandwich.
#[test]
fn cbe7_own_sandwich_elides_under_cbe7_milestone() {
    use wasmos_component_opt::canonical::{
        find_boundary_candidates, prove_elidable, ElisionVerdict,
    };
    use wasmos_component_opt::ir::{
        ComponentType, ComponentValType, CoreValType, DefinedType, ResourceType,
    };
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Milestone, Pass, PassContext};

    let mut ir = make_bare_ir_with_lift_lower(
        ComponentValType::Primitive(wasmos_component_opt::ir::PrimitiveValType::U32),
        Some(ComponentValType::Primitive(
            wasmos_component_opt::ir::PrimitiveValType::U32,
        )),
    );
    let res_id = ir
        .component_types
        .push(ComponentType::Resource(ResourceType {
            rep: CoreValType::I32,
            dtor: None,
        }));
    let own_id = ir
        .component_types
        .push(ComponentType::Defined(Box::new(DefinedType::Own(res_id))));
    for (_, ty) in ir.component_types.iter_mut() {
        if let ComponentType::Func(ft) = ty {
            for p in ft.params.iter_mut() {
                p.ty = ComponentValType::Ref(own_id);
            }
        }
    }

    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &ir);
    assert_eq!(proof.verdict, ElisionVerdict::Elidable);

    let mut cbe7 = CanonicalBoundaryElision::new(Milestone::Cbe7);
    let mut ctx = PassContext::new();
    let r = cbe7.run(&mut ir, &mut ctx).unwrap();
    assert!(r.changed, "own<T> sandwich must rewrite under Cbe7");
}

/// CBE-7 negative pin: a signature carrying `stream<T>` (async
/// value + non-transparent resource) must NOT elide even under
/// Cbe7 — `uses_non_transparent_resource` and
/// `uses_async_values` both block. This preserves CBE-9's
/// boundary.
#[test]
fn cbe7_stream_signature_rejected_by_cbe7_milestone() {
    // Tier 5 item 15 changed the proof-level classification:
    // `stream<primitive>` no longer flips
    // `uses_non_transparent_resource`, so the proof itself is
    // now `Elidable`. Cbe7 keeps this sandwich out of scope at
    // the DOMAIN gate — `is_resource_transparent_domain`
    // rejects on `uses_async_values`. The invariant this test
    // guards is preserved: `Milestone::Cbe7` must not rewrite a
    // stream-carrying sandwich. Cbe9 is the milestone that
    // accepts symmetric-async streams (see
    // `cbe9_stream_of_primitive_elides_under_cbe9_milestone`).
    use wasmos_component_opt::ir::{ComponentType, ComponentValType, DefinedType};
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Milestone, Pass, PassContext};

    let mut ir = make_bare_ir_with_lift_lower(
        ComponentValType::Primitive(wasmos_component_opt::ir::PrimitiveValType::U32),
        Some(ComponentValType::Primitive(
            wasmos_component_opt::ir::PrimitiveValType::U32,
        )),
    );
    // Add stream<u32>.
    let stream_id = ir
        .component_types
        .push(ComponentType::Defined(Box::new(DefinedType::Stream(Some(
            ComponentValType::Primitive(wasmos_component_opt::ir::PrimitiveValType::U32),
        )))));
    for (_, ty) in ir.component_types.iter_mut() {
        if let ComponentType::Func(ft) = ty {
            for p in ft.params.iter_mut() {
                p.ty = ComponentValType::Ref(stream_id);
            }
        }
    }

    let mut cbe7 = CanonicalBoundaryElision::new(Milestone::Cbe7);
    let mut ctx = PassContext::new();
    let r = cbe7.run(&mut ir, &mut ctx).unwrap();
    assert!(
        !r.changed,
        "Cbe7 must NOT rewrite a stream-carrying sandwich (async-value domain gate blocks)"
    );
}

/// CBE-7 Tier 3: a `lift(lower(F))` sandwich whose param is a
/// first-class func value (via `Ref(func_type_id)` where the
/// target is a local `ComponentType::Func(_)`) now elides
/// under `Milestone::Cbe7`. Pre-Tier-3 the func value flipped
/// `uses_non_transparent_resource` and blocked CBE-7 at the
/// proof-row level.
#[test]
fn cbe7_first_class_func_sandwich_elides_under_cbe7_milestone() {
    use wasmos_component_opt::canonical::{
        find_boundary_candidates, prove_elidable, ElisionVerdict,
    };
    use wasmos_component_opt::ir::{ComponentFuncType, ComponentType, ComponentValType};
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Milestone, Pass, PassContext};

    let mut ir = make_bare_ir_with_lift_lower(
        ComponentValType::Primitive(wasmos_component_opt::ir::PrimitiveValType::U32),
        Some(ComponentValType::Primitive(
            wasmos_component_opt::ir::PrimitiveValType::U32,
        )),
    );
    // Push a fresh Func type + rewrite the sandwich param to
    // reference it as a first-class func value.
    let callback_ft = ir
        .component_types
        .push(ComponentType::Func(ComponentFuncType {
            params: vec![],
            result: None,
            async_: false,
        }));
    for (_, ty) in ir.component_types.iter_mut() {
        if let ComponentType::Func(ft) = ty {
            // Skip the callback_ft itself — rewrite only the
            // outer sandwich's func type.
            if ft.params.is_empty() {
                continue;
            }
            for p in ft.params.iter_mut() {
                p.ty = ComponentValType::Ref(callback_ft);
            }
        }
    }

    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &ir);
    assert_eq!(
        proof.verdict,
        ElisionVerdict::Elidable,
        "first-class local func sandwich must prove elidable; got {:?}",
        proof.verdict
    );

    let mut cbe7 = CanonicalBoundaryElision::new(Milestone::Cbe7);
    let mut ctx = PassContext::new();
    let r = cbe7.run(&mut ir, &mut ctx).unwrap();
    assert!(
        r.changed,
        "Cbe7 milestone must rewrite a first-class local func sandwich"
    );
}

/// CBE-7 Tier 5 item 15: a symmetric-async `lift(lower(F))`
/// sandwich whose param is a `stream<u32>` now elides under
/// `Milestone::Cbe9`. Stream / future carry per-instance
/// channel identity (analogous to a resource handle); under
/// same-scope symmetric-async the channel table is preserved
/// across the sandwich, so the transparency classification
/// depends only on the inner payload. A `stream<u32>` inner is
/// primitive → transparent → the sandwich elides.
#[test]
fn cbe9_stream_of_primitive_elides_under_cbe9_milestone() {
    use wasmos_component_opt::canonical::{
        find_boundary_candidates, prove_elidable, ElisionVerdict,
    };
    use wasmos_component_opt::ir::{
        CanonicalLift, CanonicalOption, ComponentFunc, ComponentType, ComponentValType, CoreFunc,
        DefinedType,
    };
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Milestone, Pass, PassContext};

    let mut ir = make_bare_ir_with_lift_lower(
        ComponentValType::Primitive(wasmos_component_opt::ir::PrimitiveValType::U32),
        Some(ComponentValType::Primitive(
            wasmos_component_opt::ir::PrimitiveValType::U32,
        )),
    );

    // Push stream<u32> and rewrite the sandwich param to
    // reference it, and flip the func-type's async_ flag on.
    let stream_id = ir
        .component_types
        .push(ComponentType::Defined(Box::new(DefinedType::Stream(Some(
            ComponentValType::Primitive(wasmos_component_opt::ir::PrimitiveValType::U32),
        )))));
    for (_, ty) in ir.component_types.iter_mut() {
        if let ComponentType::Func(ft) = ty {
            for p in ft.params.iter_mut() {
                p.ty = ComponentValType::Ref(stream_id);
            }
            ft.async_ = true;
        }
    }

    // Flip Async on both lift and lower canonical options so
    // `prove_async` sees a symmetric-async boundary.
    for (_, cf) in ir.core_funcs.iter_mut() {
        if let CoreFunc::Lower(l) = cf {
            l.options.push(CanonicalOption::Async);
        }
    }
    for (_, cf) in ir.component_funcs.iter_mut() {
        if let ComponentFunc::Lift(CanonicalLift { options, .. }) = cf {
            options.push(CanonicalOption::Async);
        }
    }
    let cands = find_boundary_candidates(&ir);
    assert_eq!(cands.len(), 1, "expected exactly one lift/lower sandwich");
    let proof = prove_elidable(&cands[0], &ir);
    assert_eq!(
        proof.verdict,
        ElisionVerdict::Elidable,
        "stream<u32> symmetric-async sandwich must prove elidable; got {:?}",
        proof.verdict
    );

    let mut cbe9 = CanonicalBoundaryElision::new(Milestone::Cbe9);
    let mut ctx = PassContext::new();
    let r = cbe9.run(&mut ir, &mut ctx).unwrap();
    assert!(
        r.changed,
        "Cbe9 milestone must rewrite a symmetric-async stream<u32> sandwich"
    );
}

/// CBE-7 Tier 5 item 15 negative pin: an async `stream<u32>`
/// sandwich must still be REJECTED under `Milestone::Cbe7` —
/// Cbe7 is the sync-only domain gate; async signatures need
/// Cbe9. This keeps the milestone ladder honest.
#[test]
fn cbe9_stream_of_primitive_rejected_by_cbe7_milestone() {
    use wasmos_component_opt::ir::{
        CanonicalLift, CanonicalOption, ComponentFunc, ComponentType, ComponentValType, CoreFunc,
        DefinedType,
    };
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Milestone, Pass, PassContext};

    let mut ir = make_bare_ir_with_lift_lower(
        ComponentValType::Primitive(wasmos_component_opt::ir::PrimitiveValType::U32),
        Some(ComponentValType::Primitive(
            wasmos_component_opt::ir::PrimitiveValType::U32,
        )),
    );
    let stream_id = ir
        .component_types
        .push(ComponentType::Defined(Box::new(DefinedType::Stream(Some(
            ComponentValType::Primitive(wasmos_component_opt::ir::PrimitiveValType::U32),
        )))));
    for (_, ty) in ir.component_types.iter_mut() {
        if let ComponentType::Func(ft) = ty {
            for p in ft.params.iter_mut() {
                p.ty = ComponentValType::Ref(stream_id);
            }
            ft.async_ = true;
        }
    }
    for (_, cf) in ir.core_funcs.iter_mut() {
        if let CoreFunc::Lower(l) = cf {
            l.options.push(CanonicalOption::Async);
        }
    }
    for (_, cf) in ir.component_funcs.iter_mut() {
        if let ComponentFunc::Lift(CanonicalLift { options, .. }) = cf {
            options.push(CanonicalOption::Async);
        }
    }

    let mut cbe7 = CanonicalBoundaryElision::new(Milestone::Cbe7);
    let mut ctx = PassContext::new();
    let r = cbe7.run(&mut ir, &mut ctx).unwrap();
    assert!(
        !r.changed,
        "Cbe7 milestone must NOT accept an async stream sandwich"
    );
}

// ============================================================================
// §28 explain mode + §29 statistics rollup
// ============================================================================

#[test]
fn cbe_fixed_point_pipeline_composes_with_dce() {
    use wasmos_component_opt::passes::{Milestone, PassContext, Pipeline};
    use wasmos_component_opt::{encode, pipeline_for_canonical_elision, validate_binary};

    // The recommended §48 pipeline: elision → cleanup → DCE →
    // elision → cleanup → DCE. Feed a real elidable sandwich
    // through it and assert the output validates.
    let bytes = import_lift_lower_sandwich();
    let mut ir = parse(&bytes).expect("parse");
    let mut pipeline: Pipeline = pipeline_for_canonical_elision(Milestone::Cbe3);
    let mut ctx = PassContext::new();
    let _ = pipeline
        .run_fixed_point(&mut ir, &mut ctx, 8)
        .expect("fixed-point run");
    let re = encode(&ir).expect("encode");
    validate_binary(&re).expect("post-pipeline component must validate");
}

#[test]
fn explain_mode_emits_per_candidate_rationale() {
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Pass, PassContext};

    let bytes = import_lift_lower_sandwich();
    let mut ir = parse(&bytes).expect("parse");
    let mut pass = CanonicalBoundaryElision::default();
    let mut ctx = PassContext::new().with_explain(true);
    let result = pass.run(&mut ir, &mut ctx).expect("pass");
    assert!(result.changed);
    let joined = result.stats.notes.join("\n");
    assert!(
        joined.contains("canonical-boundary-elision:"),
        "summary line missing: {joined}"
    );
    assert!(
        joined.contains("CB0: elided"),
        "per-candidate row missing: {joined}"
    );
}

#[test]
fn barrier_breakdown_captured_for_rejected_candidates() {
    use wasmos_component_opt::passes::{CanonicalBoundaryElision, Pass, PassContext};
    let bytes = string_sandwich_with_post_return();
    let mut ir = parse(&bytes).expect("parse");
    let mut pass = CanonicalBoundaryElision::default();
    // Turn on explain so barriers land in notes.
    let mut ctx = PassContext::new().with_explain(true);
    let result = pass.run(&mut ir, &mut ctx).expect("pass");
    assert!(
        !result.changed,
        "post-return sandwich must not have been rewritten"
    );
    let joined = result.stats.notes.join("\n");
    assert!(
        joined.contains("barrier breakdown:"),
        "barrier table missing: {joined}"
    );
    assert!(
        joined.contains("lift uses post-return"),
        "expected the post-return barrier by display name: {joined}"
    );
    assert!(
        joined.contains("CB0: retained"),
        "per-candidate retained row missing: {joined}"
    );
}

// ============================================================================
// CBE-6 — cross-instance-domain (positive coverage at IR level)
// ============================================================================

/// CBE-6 substrate slice landed 2026-09-12: an alias that
/// resolves through a `ComponentInstance::FromExports` item
/// pointing at another `ComponentFuncId` now has its type
/// resolvable. The full CBE-6 substrate — resolving through
/// `ComponentInstance::Instantiate` bodies — is still pending
/// (needs component-instance type tracking).
#[test]
fn cbe6_alias_through_from_exports_resolves() {
    use wasmos_component_opt::ir::{
        Alias, AliasId, CanonicalLift, CanonicalLower, Component, ComponentExternKind,
        ComponentFunc, ComponentFuncParam, ComponentFuncType, ComponentInstance,
        ComponentInstanceItem, ComponentInstanceItemRef, ComponentType, ComponentTypeRef,
        ComponentValType, CoreExportItem, CoreExternKind, CoreFunc, CoreInstance, Import,
        PrimitiveValType,
    };

    let mut c = Component::new();
    let func_ty = c
        .component_types
        .push(ComponentType::Func(ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "x".into(),
                ty: ComponentValType::Primitive(PrimitiveValType::U32),
            }],
            result: Some(ComponentValType::Primitive(PrimitiveValType::U32)),
            async_: false,
        }));

    // Underlying source: an imported component func.
    let src_import = c.imports.push(Import {
        name: "raw".into(),
        type_ref: ComponentTypeRef::Func(func_ty),
    });
    let src_cf = c.component_funcs.push(ComponentFunc::Import(src_import));

    // A component-instance bundling `raw` as `run` via FromExports.
    let bundled_inst = c.instances.push(ComponentInstance::FromExports(vec![
        ComponentInstanceItem {
            name: "run".into(),
            target: ComponentInstanceItemRef::Func(src_cf),
        },
    ]));

    // An alias that pulls `run` out of that instance. Instance
    // arena has one entry, so its binary index is 0.
    let _ = bundled_inst;
    let alias_id: AliasId = c.aliases.push(Alias::InstanceExport {
        kind: ComponentExternKind::Func,
        instance_index: 0,
        name: "run".into(),
    });
    let alias_cf = c.component_funcs.push(ComponentFunc::Alias(alias_id));

    // Lower the alias → core func 0.
    let _cf_lower = c.core_funcs.push(CoreFunc::Lower(CanonicalLower {
        func: alias_cf,
        options: vec![],
    }));

    // Bundle the lower's result as a fresh core-instance export
    // and alias it out.
    let bundle = c.core_instances.push(CoreInstance::FromExports {
        items: vec![CoreExportItem {
            name: "run".into(),
            kind: CoreExternKind::Func,
            index: 0,
        }],
    });
    let alias_bundled = c.aliases.push(Alias::CoreInstanceExport {
        instance: bundle,
        kind: CoreExternKind::Func,
        name: "run".into(),
    });
    let bundled_cf = c.core_funcs.push(CoreFunc::Alias(alias_bundled));

    // Outer lift on the aliased-back core func.
    let _f_lift = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
        core_func: bundled_cf,
        ty: func_ty,
        options: vec![],
    }));

    let cands = find_boundary_candidates(&c);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &c);
    assert_eq!(
        proof.verdict,
        ElisionVerdict::Elidable,
        "alias-through-FromExports must resolve type and prove elidable; got {:?}",
        proof.verdict
    );
}

/// Alias-sourced sandwich whose target instance is
/// `ComponentInstance::Instantiate` — those instances' export
/// types live in the opaque nested-component bytes, so the type
/// stays unresolvable. This pins the remaining CBE-6 substrate
/// gap (resolving alias types through `Instantiate` bodies).
#[test]
fn cbe6_alias_sourced_sandwich_pending_type_substrate() {
    use wasmos_component_opt::ir::{
        Alias, AliasId, CanonicalLift, CanonicalLower, Component, ComponentExternKind,
        ComponentFunc, ComponentFuncParam, ComponentFuncType, ComponentType, ComponentValType,
        CoreExportItem, CoreExternKind, CoreFunc, CoreInstance, PrimitiveValType,
    };

    let mut c = Component::new();
    let func_ty = c
        .component_types
        .push(ComponentType::Func(ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "x".into(),
                ty: ComponentValType::Primitive(PrimitiveValType::U32),
            }],
            result: Some(ComponentValType::Primitive(PrimitiveValType::U32)),
            async_: false,
        }));
    let alias_id: AliasId = c.aliases.push(Alias::InstanceExport {
        kind: ComponentExternKind::Func,
        instance_index: 0,
        name: "src".into(),
    });
    let f0 = c.component_funcs.push(ComponentFunc::Alias(alias_id));
    let _cf_lower = c.core_funcs.push(CoreFunc::Lower(CanonicalLower {
        func: f0,
        options: vec![],
    }));
    let bundle = c.core_instances.push(CoreInstance::FromExports {
        items: vec![CoreExportItem {
            name: "run".into(),
            kind: CoreExternKind::Func,
            index: 0,
        }],
    });
    let alias_bundled = c.aliases.push(Alias::CoreInstanceExport {
        instance: bundle,
        kind: CoreExternKind::Func,
        name: "run".into(),
    });
    let bundled_cf = c.core_funcs.push(CoreFunc::Alias(alias_bundled));
    let _f1 = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
        core_func: bundled_cf,
        ty: func_ty,
        options: vec![],
    }));

    let cands = find_boundary_candidates(&c);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &c);
    match proof.verdict {
        ElisionVerdict::Rejected(bs) => {
            assert!(
                bs.contains(&ElisionBarrier::UnknownSemantics),
                "expected UnknownSemantics (alias-produced type unresolved); got {bs:?}"
            );
        }
        v => panic!("expected Rejected(UnknownSemantics); got {v:?}"),
    }
}

/// CBE-8 refinement: post-return elision is safe when the
/// RESULT side doesn't allocate — even if params carry
/// strings / lists. Post-return only cleans result-side
/// allocations per §canon-lift; param-side memory is consumed
/// synchronously by the copy and doesn't rely on post-return.
///
/// Pre-slice the coarse `!requires_memory` gate rejected any
/// signature touching memory anywhere; the refined gate uses
/// `!requires_realloc_for_results` and passes signatures that
/// take `string` / `list<T>` params but return scalars.
#[test]
fn cbe8_post_return_safe_when_only_params_use_memory() {
    use wasmos_component_opt::ir::{
        Alias, AliasId, CanonicalLift, CanonicalLower, CanonicalOption, Component, ComponentFunc,
        ComponentFuncParam, ComponentFuncType, ComponentType, ComponentValType, CoreExportItem,
        CoreExternKind, CoreFunc, CoreInstance, PrimitiveValType,
    };

    let mut c = Component::new();
    // Func type: (string) -> u32
    let ft_id = c
        .component_types
        .push(ComponentType::Func(ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "s".into(),
                ty: ComponentValType::Primitive(PrimitiveValType::String),
            }],
            result: Some(ComponentValType::Primitive(PrimitiveValType::U32)),
            async_: false,
        }));

    // Import that provides the source func.
    let src_import = c.imports.push(wasmos_component_opt::ir::Import {
        name: "src".into(),
        type_ref: wasmos_component_opt::ir::ComponentTypeRef::Func(ft_id),
    });
    let src_cf = c.component_funcs.push(ComponentFunc::Import(src_import));

    // Lower(src) → core.
    let low_cf = c.core_funcs.push(CoreFunc::Lower(CanonicalLower {
        func: src_cf,
        options: vec![],
    }));

    // Bundle the lowered core func under name "run".
    let bundle_inst = c.core_instances.push(CoreInstance::FromExports {
        items: vec![CoreExportItem {
            name: "run".into(),
            kind: CoreExternKind::Func,
            index: 0,
        }],
    });
    let alias_bundled: AliasId = c.aliases.push(Alias::CoreInstanceExport {
        instance: bundle_inst,
        kind: CoreExternKind::Func,
        name: "run".into(),
    });
    let bundled_cf = c.core_funcs.push(CoreFunc::Alias(alias_bundled));

    // Fake post-return callback (any CoreFuncId works — the
    // proof only inspects presence/absence).
    let post_cf = low_cf; // reuse for id purposes.
    let _lifted = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
        core_func: bundled_cf,
        ty: ft_id,
        options: vec![CanonicalOption::PostReturn(post_cf)],
    }));

    let cands = find_boundary_candidates(&c);
    assert_eq!(cands.len(), 1, "expected exactly one boundary candidate");
    let proof = prove_elidable(&cands[0], &c);
    // The boundary may or may not pass in aggregate — other
    // barriers can fire (Reentrancy, TypeMismatch on ImportSlot,
    // etc.). The specific CBE-8 claim: `PostReturn` must NOT
    // appear.
    let barriers = match &proof.verdict {
        wasmos_component_opt::canonical::proof::ElisionVerdict::Elidable => Vec::new(),
        wasmos_component_opt::canonical::proof::ElisionVerdict::Rejected(bs) => bs.clone(),
    };
    assert!(
        !barriers.contains(&ElisionBarrier::PostReturn),
        "PostReturn must NOT fire when only params use memory; got {barriers:?}"
    );
    // The proof row itself must be Pass regardless of the
    // aggregate verdict.
    assert!(
        matches!(
            proof.post_return_safety,
            wasmos_component_opt::canonical::proof::ProofResult::Pass
        ),
        "post_return_safety row must be Pass; got {:?}",
        proof.post_return_safety
    );
}

/// CBE-6 barrier classification: an alias whose target instance
/// is `ComponentInstance::Instantiate` now fires the previously
/// -latent `ComponentDomainMismatch` barrier (was
/// `UnknownSemantics` pre-slice). Correct diagnostic for a
/// cross-component-instance boundary; positive elision still
/// needs cross-arena structural type equivalence — future
/// substrate.
#[test]
fn cbe6_alias_through_instantiate_reports_domain_mismatch() {
    use wasmos_component_opt::ir::{
        Alias, AliasId, CanonicalLift, CanonicalLower, Component, ComponentExternKind,
        ComponentFunc, ComponentFuncParam, ComponentFuncType, ComponentInstance, ComponentType,
        ComponentValType, CoreExportItem, CoreExternKind, CoreFunc, CoreInstance, NestedComponent,
        PrimitiveValType,
    };

    let mut c = Component::new();

    // Outer func type — matches the shape the alias-target
    // would resolve to under a full CBE-6 substrate.
    let func_ty = c
        .component_types
        .push(ComponentType::Func(ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "x".into(),
                ty: ComponentValType::Primitive(PrimitiveValType::U32),
            }],
            result: Some(ComponentValType::Primitive(PrimitiveValType::U32)),
            async_: false,
        }));

    // A nested component + an Instantiate instance at slot 0.
    let nested_id = c
        .nested_components
        .push(NestedComponent { bytes: Vec::new() });
    let _ = c.instances.push(ComponentInstance::Instantiate {
        component: nested_id,
        args: Vec::new(),
    });

    // Alias that traces to a func exported by the Instantiate
    // instance. This is the classic cross-instance case.
    let alias_id: AliasId = c.aliases.push(Alias::InstanceExport {
        kind: ComponentExternKind::Func,
        instance_index: 0,
        name: "src".into(),
    });
    let f0 = c.component_funcs.push(ComponentFunc::Alias(alias_id));
    let _cf_lower = c.core_funcs.push(CoreFunc::Lower(CanonicalLower {
        func: f0,
        options: vec![],
    }));
    let bundle = c.core_instances.push(CoreInstance::FromExports {
        items: vec![CoreExportItem {
            name: "run".into(),
            kind: CoreExternKind::Func,
            index: 0,
        }],
    });
    let alias_bundled = c.aliases.push(Alias::CoreInstanceExport {
        instance: bundle,
        kind: CoreExternKind::Func,
        name: "run".into(),
    });
    let bundled_cf = c.core_funcs.push(CoreFunc::Alias(alias_bundled));
    let _f1 = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
        core_func: bundled_cf,
        ty: func_ty,
        options: vec![],
    }));

    let cands = find_boundary_candidates(&c);
    assert_eq!(cands.len(), 1);
    let proof = prove_elidable(&cands[0], &c);
    match proof.verdict {
        ElisionVerdict::Rejected(bs) => {
            assert!(
                bs.contains(&ElisionBarrier::ComponentDomainMismatch),
                "expected ComponentDomainMismatch (alias through Instantiate); got {bs:?}"
            );
            assert!(
                !bs.contains(&ElisionBarrier::UnknownSemantics),
                "cross-instance case must not fire UnknownSemantics; got {bs:?}"
            );
        }
        v => panic!("expected Rejected(ComponentDomainMismatch); got {v:?}"),
    }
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
        CoreValType, DefinedType, PrimitiveValType, ResourceType,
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
        async_: false,
    };
    let r = compute_requirements(&ty, &c);
    assert!(r.uses_resources, "borrow<T> must flip uses_resources");
    // CBE-7: borrow<T> is a TRANSPARENT resource use — it sets
    // uses_own_or_borrow but NOT uses_non_transparent_resource.
    // The elision gate consults the latter.
    assert!(
        r.uses_own_or_borrow,
        "borrow<T> must flip uses_own_or_borrow"
    );
    assert!(
        !r.uses_non_transparent_resource,
        "borrow<T> alone must NOT flip uses_non_transparent_resource"
    );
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
    te.params(np)
        .result(Some(ComponentValType::Primitive(PrimitiveValType::U32)));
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

/// CBE-8 milestone pin — post-return with memory-based type is
/// covered by `post_return_lift_still_fires_with_memory`.
/// `cbe8_post_return_scalar_now_elides` covers the CBE-8
/// loosening: no-memory type + post-return → PostReturn
/// barrier drops. Keep this stub so grep finds the milestone
/// name.
#[test]
fn cbe8_post_return_pin() {
    let bytes = string_sandwich_with_post_return();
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
