//! Regression pin for the ImportSlot / ExportSlot un-opaque
//! path in DCE.
//!
//! History: un-opaquing `ImportSlot` (in commit that adds this
//! test) exposed a latent writer bug — `translate_val_type` in
//! `writer/mod.rs` emitted `ComponentValType::Type(id.index())`
//! using the raw ARENA index, which held only while DCE never
//! actually compacted anything (opaque-guards blocked it). Once
//! ImportSlot became compactible, arena index diverged from
//! binary type-space position after any drop, producing off-by-
//! N inner refs on emitted Func types and rejections like
//! `ascribed type of export is not compatible with item's type
//! — expected list, found borrow` from wasmparser.
//!
//! The fix (same commit) routes those inner refs through
//! `translate_val_type_via_map` so they consult
//! `component_type_idx`. This test builds a small fixture
//! mirroring the failing shape (Type-kind imports + explicit
//! types + Type-kind exports + Func types that reference the
//! ExportSlots) and confirms round-trip through DCE stays
//! byte-valid.

use wasmos_component_opt::passes::{DeadEntityElimination, Pass, PassContext};
use wasmos_component_opt::{encode, parse, validate_binary};

use wasm_encoder::{
    ComponentBuilder, ComponentExportKind, ComponentTypeRef as CTR, ComponentValType,
    PrimitiveValType as PVT, TypeBounds,
};

fn build_import_slot_shape() -> Vec<u8> {
    let mut c = ComponentBuilder::default();

    // 1) Import a fresh resource type — projects ImportSlot 0.
    let _ = c.import("res", CTR::Type(TypeBounds::SubResource));

    // 2) Define `borrow<0>` — component-type slot 1.
    let (borrow_ty, dt_enc) = c.type_defined(None);
    dt_enc.borrow(0);

    // 3) Define a func type `(x: borrow<0>) -> u32` — slot 2.
    let (func_ty, mut ft_enc) = c.type_function(None);
    ft_enc
        .params([("x", ComponentValType::Type(borrow_ty))])
        .result(Some(ComponentValType::Primitive(PVT::U32)));

    // 4) Import a function of that type + export it under a
    //    fresh name.
    let f = c.import("call", CTR::Func(func_ty));
    c.export("call", ComponentExportKind::Func, f, None);

    // 5) Add a few dead types DCE should be free to drop.
    let (_dead_a, d1) = c.type_defined(None);
    d1.primitive(PVT::U64);
    let (_dead_b, d2) = c.type_defined(None);
    d2.list(ComponentValType::Primitive(PVT::U8));

    c.finish()
}

/// Bisect: run the FULL -O2 pipeline (Optimizer with
/// recurse_nested(false)) on each nested subcomponent of an
/// artifact and dump the failing ones. Requires ARTIFACT env var.
#[test]
#[ignore]
fn bisect_pipeline_failure() {
    let path = std::env::var("ARTIFACT").expect("ARTIFACT env var");
    let bytes = std::fs::read(&path).expect("read");
    let dump_dir = std::path::PathBuf::from("/tmp/dce_bisect");
    let _ = std::fs::create_dir_all(&dump_dir);

    fn walk(bytes: &[u8], name: &str, depth: usize, dump_dir: &std::path::Path) {
        let opt = wasmos_component_opt::Optimizer::new()
            .level(wasmos_component_opt::OptLevel::O2)
            .explain(false)
            .recurse_nested(false);
        match opt.optimize_with_stats(bytes) {
            Ok((out, _)) => {
                if let Err(e) = validate_binary(&out) {
                    eprintln!("  {name} (depth {depth}): validate err — {e}");
                    let orig = dump_dir.join(format!("{name}.orig.wasm"));
                    let post = dump_dir.join(format!("{name}.post.wasm"));
                    let _ = std::fs::write(&orig, bytes);
                    let _ = std::fs::write(&post, &out);
                    eprintln!("    dumped: {}, {}", orig.display(), post.display());
                }
            }
            Err(e) => {
                eprintln!("  {name} (depth {depth}): opt err — {e}");
                let orig = dump_dir.join(format!("{name}.opt-err.wasm"));
                let _ = std::fs::write(&orig, bytes);
                eprintln!("    dumped: {}", orig.display());
            }
        }
        if let Ok(ir) = parse(bytes) {
            for (i, (_, nested)) in ir.nested_components.iter().enumerate() {
                if !nested.bytes.is_empty() {
                    walk(&nested.bytes, &format!("{name}.n{i}"), depth + 1, dump_dir);
                }
            }
        }
    }
    walk(&bytes, "root", 0, &dump_dir);
}

#[test]
fn dce_roundtrip_with_import_slot_and_dead_types() {
    let bytes = build_import_slot_shape();
    validate_binary(&bytes).expect("shape input validates");

    let mut ir = parse(&bytes).expect("shape parses");
    // Sanity: at least one ImportSlot exists.
    assert!(
        ir.component_types.iter().any(|(_, t)| matches!(
            t,
            wasmos_component_opt::ir::ComponentType::ImportSlot(_)
        )),
        "fixture must contain ImportSlot"
    );

    let mut pass = DeadEntityElimination;
    let mut ctx = PassContext::new().with_explain(true);
    let _r = pass.run(&mut ir, &mut ctx).expect("DCE runs");

    let out = encode(&ir).expect("shape encodes post-DCE");
    validate_binary(&out).expect(
        "post-DCE output validates — regression against \
         translate_val_type using raw arena index",
    );
}
