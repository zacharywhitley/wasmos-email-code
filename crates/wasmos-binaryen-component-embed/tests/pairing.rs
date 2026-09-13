//! End-to-end pairing test: use the embedded bytes to construct
//! `wasmos-component-opt`'s `BinaryenComponentOptimizer` and run a
//! trivial core module through it. Runtime warrant against
//! regressions in the embed<->opt contract.

use wasm_encoder::{
    CodeSection, ExportKind, ExportSection, Function, FunctionSection, Module, TypeSection,
    ValType,
};
use wasmos_binaryen_component_embed::BYTES;
use wasmos_component_opt::core_opt::{
    BinaryenComponentOptimizer, CoreOptConfig, CoreOptLevel, CoreOptimizer,
};

#[test]
fn embedded_component_optimizes_trivial_core_module() -> anyhow::Result<()> {
    let opt = BinaryenComponentOptimizer::from_bytes(BYTES)?;
    // Hand-built module: (module (func (export "f") (result i32)
    //   (i32.add (i32.const 41) (i32.const 1))))
    // Binaryen's Oz should constant-fold to a single i32.const 42.
    let module = {
        let mut m = Module::new();
        let mut ts = TypeSection::new();
        ts.ty().function([], [ValType::I32]);
        m.section(&ts);
        let mut fs = FunctionSection::new();
        fs.function(0);
        m.section(&fs);
        let mut es = ExportSection::new();
        es.export("f", ExportKind::Func, 0);
        m.section(&es);
        let mut cs = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().i32_const(41).i32_const(1).i32_add().end();
        cs.function(&f);
        m.section(&cs);
        m.finish()
    };
    let cfg = CoreOptConfig {
        level: CoreOptLevel::Oz,
        extra_args: Vec::new(),
    };
    let optimized = opt.optimize(&module, &cfg)?;
    assert!(!optimized.is_empty(), "optimizer returned empty bytes");
    assert!(
        optimized.len() < module.len(),
        "Oz should shrink the folded add ({} bytes in, {} bytes out)",
        module.len(),
        optimized.len()
    );
    Ok(())
}
