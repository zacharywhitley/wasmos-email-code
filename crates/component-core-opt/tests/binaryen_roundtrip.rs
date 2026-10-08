//! WP-1c integration test — the Binaryen `optimize` roundtrip.
//!
//! Build a tiny foldable core module (`(func (export "f") (result i32)
//!   (i32.add 41 1))`), submit it through `optimize_core_modules`, and
//! assert that the resulting bytes are either strictly smaller (real
//! optimization happened) or byte-identical (monotone safety net —
//! adapter not usable). Never larger.

#![cfg(feature = "runtime")]

use component_core_opt::{optimize_core_modules, BinaryenOptions};
use component_ir::{
    component::{Component, ComponentImplementation},
    features::TargetFeatures,
    metadata::Origin,
    program::{BinaryComponent, Program},
};

/// Hand-rolled `(module (func (export "f") (result i32) i32.const 41 i32.const 1 i32.add))`.
fn foldable_core_module() -> Vec<u8> {
    // Hand-code the core-module bytes rather than depending on
    // wasm-encoder — this crate's only cargo need is the runtime
    // facade.
    vec![
        // Magic + version
        0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00,
        // Type section: 1 type, () -> i32
        0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f,
        // Function section: 1 fn, type 0
        0x03, 0x02, 0x01, 0x00,
        // Export section: 1 export, "f" func 0
        0x07, 0x05, 0x01, 0x01, b'f', 0x00, 0x00,
        // Code section: 1 body
        //  size=9, 0 locals, i32.const 41 (0x29), i32.const 1 (0x01), i32.add (0x6a), end
        0x0a, 0x09, 0x01, 0x07, 0x00, 0x41, 0x29, 0x41, 0x01, 0x6a, 0x0b,
    ]
}

fn program_with_core(bytes: Vec<u8>) -> Program {
    let mut p = Program::new();
    let src = p.metadata.alloc_source("<test>".into(), 0);
    let origin = Origin::from_source(src, 0..bytes.len() as u64);
    let bid = p.store_binary(BinaryComponent {
        source: src,
        bytes: bytes.clone(),
        range: 0..bytes.len() as u64,
        parent: None,
    });
    let cid = p.components.alloc(Component {
        name: Some("foldable".into()),
        imports: Vec::new(),
        exports: Vec::new(),
        implementation: ComponentImplementation::Binary(bid),
        start: None,
        origin,
        features: TargetFeatures::empty(),
        unknown_sections: Vec::new(),
        nested: Vec::new(),
    });
    p.set_root(cid);
    p
}

#[test]
fn optimize_shrinks_or_preserves_bytes() {
    let input = foldable_core_module();
    let input_len = input.len();
    let mut program = program_with_core(input.clone());
    let count = optimize_core_modules(
        &mut program,
        &BinaryenOptions {
            level: 2,
            shrink: true,
        },
    )
    .expect("optimize_core_modules");
    let out_bytes = program.binaries.iter().next().unwrap().1.bytes.clone();
    assert!(
        out_bytes.len() <= input_len,
        "optimize produced LARGER bytes: {} -> {}",
        input_len,
        out_bytes.len(),
    );
    // Either count==0 (adapter unusable, bytes unchanged) or count>=1
    // (adapter ran and the output passed the "not empty, not identical"
    // check).
    if count > 0 {
        assert_ne!(out_bytes, input, "count>0 means bytes should differ");
        assert!(program.is_edited(), "touch_root must have been called");
    } else {
        assert_eq!(out_bytes, input, "fallback must leave bytes unchanged");
    }
}

#[test]
fn passes_through_a_component_binary_without_rewriting() {
    // Component binaries carry a different version word; the slice
    // only touches core modules.
    let bytes = vec![0x00, b'a', b's', b'm', 0x0d, 0x00, 0x01, 0x00];
    let mut program = program_with_core(bytes.clone());
    let count =
        optimize_core_modules(&mut program, &BinaryenOptions::default()).expect("optimize");
    assert_eq!(count, 0);
    let out = &program.binaries.iter().next().unwrap().1.bytes;
    assert_eq!(out, &bytes);
    assert!(!program.is_edited());
}
