// Smoke test for the binaryen-component backend. Requires:
//   - crate built with `--features binaryen-component`
//   - `BINARYEN_COMPONENT` env var (or the default path below) pointing
//     at binaryen_component.wasm.
//
// Feeds a hand-built core module through the in-process Binaryen
// optimizer and prints byte-size deltas.
#[cfg(feature = "binaryen-component")]
fn main() -> anyhow::Result<()> {
    use wasm_encoder::{
        CodeSection, ExportKind, ExportSection, Function, FunctionSection, Module,
        TypeSection, ValType,
    };
    use wasmos_component_opt::core_opt::{
        BinaryenComponentOptimizer, CoreOptConfig, CoreOptLevel, CoreOptimizer,
    };

    let path = std::env::var("BINARYEN_COMPONENT").unwrap_or_else(|_| {
        "/Users/zacharywhitley/git/binaryan-wasm/build/binaryen_component.wasm".into()
    });
    let bytes = std::fs::read(&path)?;
    println!("component: {} ({} bytes)", path, bytes.len());
    let opt = BinaryenComponentOptimizer::from_bytes(&bytes)?;
    // Hand-build a trivial core module:
    //   (module (func (export "f") (result i32)
    //     (i32.add (i32.const 41) (i32.const 1))))
    // Binaryen's Oz should fold the add to i32.const 42.
    let trivial = {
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
        f.instructions()
            .i32_const(41)
            .i32_const(1)
            .i32_add()
            .end();
        cs.function(&f);
        m.section(&cs);
        m.finish()
    };
    println!("input: {} bytes", trivial.len());
    let cfg = CoreOptConfig {
        level: CoreOptLevel::Oz,
        ..CoreOptConfig::default()
    };
    let optimized = opt.optimize(&trivial, &cfg)?;
    println!("optimized: {} bytes ({:+} bytes)",
        optimized.len(),
        optimized.len() as i64 - trivial.len() as i64);
    Ok(())
}

#[cfg(not(feature = "binaryen-component"))]
fn main() {
    eprintln!(
        "binaryen_smoke: rebuild with `--features binaryen-component` to run this."
    );
    std::process::exit(1);
}
