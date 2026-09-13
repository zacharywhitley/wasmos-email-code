//! End-to-end pairing tests: use the embedded bytes to construct
//! `wasmos-component-opt`'s `BinaryenComponentOptimizer` and
//! exercise the surface it exposes — optimize, analyze,
//! optimize_with_report + explicit passes. Runtime warrant against
//! regressions in the embed<->opt contract AND the profile/passes
//! + analyzer additions.

use wasm_encoder::{
    CodeSection, ExportKind, ExportSection, Function, FunctionSection, Module, TypeSection,
    ValType,
};
use wasmos_binaryen_component_embed::BYTES;
use wasmos_component_opt::core_opt::{
    BinaryenComponentOptimizer, CoreOptConfig, CoreOptLevel, CoreOptimizer,
};

/// Hand-built module: `(module (func (export "f") (result i32)
///   (i32.add (i32.const 41) (i32.const 1))))`. Binaryen's Oz
/// should constant-fold to a single `i32.const 42`.
fn foldable_module() -> Vec<u8> {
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
}

/// Match `wasmos-component-opt`'s golden helper — refresh via
/// `UPDATE_GOLDEN=1 cargo test -p wasmos-binaryen-component-embed`.
/// Trailing whitespace + final-newline normalization keeps diffs
/// stable across editors.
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

fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.lines() {
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[test]
fn binaryen_oz_output_wat_snapshot() -> anyhow::Result<()> {
    // WAT-form snapshot of the Binaryen-optimized foldable
    // module. Pins Binaryen's output shape against version-bump
    // regressions on the vendored artifact — a Binaryen change
    // that alters constant-folding output (or reorders sections)
    // shows up as a mismatch here and the reviewer decides
    // whether to accept it via `UPDATE_GOLDEN=1`.
    let opt = BinaryenComponentOptimizer::from_bytes(BYTES)?;
    let module = foldable_module();
    let cfg = CoreOptConfig {
        level: CoreOptLevel::Oz,
        ..CoreOptConfig::default()
    };
    let optimized = opt.optimize(&module, &cfg)?;
    let wat = wasmprinter::print_bytes(&optimized).expect("wasmprinter");
    assert_golden("binaryen_oz_foldable", &wat);
    Ok(())
}

#[test]
fn embedded_component_optimizes_trivial_core_module() -> anyhow::Result<()> {
    let opt = BinaryenComponentOptimizer::from_bytes(BYTES)?;
    let module = foldable_module();
    let cfg = CoreOptConfig {
        level: CoreOptLevel::Oz,
        ..CoreOptConfig::default()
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

/// Empty module (no functions, no memory) — used to exercise the
/// analyzer-gated skip fast-path.
fn empty_module() -> Vec<u8> {
    Module::new().finish()
}

#[test]
fn embedded_component_skips_optimize_when_analyzer_finds_no_functions() -> anyhow::Result<()> {
    let opt = BinaryenComponentOptimizer::from_bytes(BYTES)?;
    let module = empty_module();
    let cfg = CoreOptConfig {
        level: CoreOptLevel::Oz,
        ..CoreOptConfig::default()
    };
    // Skip path: the analyzer reports 0 functions + no memory, so
    // `optimize` returns the input bytes unchanged.
    let out = opt.optimize(&module, &cfg)?;
    assert_eq!(
        out, module,
        "analyzer-gated skip should have returned the input unchanged"
    );
    Ok(())
}

#[test]
fn embedded_component_analyzes_module() -> anyhow::Result<()> {
    let opt = BinaryenComponentOptimizer::from_bytes(BYTES)?;
    let module = foldable_module();
    let a = opt.analyze(&module)?;
    // One function, one export, no globals/tables/memory.
    assert_eq!(a.num_functions, 1, "num_functions");
    assert_eq!(a.num_exports, 1, "num_exports");
    assert_eq!(a.num_globals, 0, "num_globals");
    assert_eq!(a.num_tables, 0, "num_tables");
    assert!(!a.has_memory, "has_memory");
    Ok(())
}

#[test]
fn embedded_component_optimize_with_report_returns_per_pass_data() -> anyhow::Result<()> {
    let opt = BinaryenComponentOptimizer::from_bytes(BYTES)?;
    let module = foldable_module();
    // Use a single well-known constant-folding pass so the report
    // has exactly one entry and the assertions stay tight. The
    // WIT contract requires an explicit pass list for
    // optimize_with_report.
    let passes = vec!["precompute".to_string()];
    let cfg = CoreOptConfig {
        level: CoreOptLevel::Oz,
        ..CoreOptConfig::default()
    };
    let report = opt.optimize_with_report(&module, &cfg, &passes)?;
    assert!(!report.wasm.is_empty(), "report wasm empty");
    assert_eq!(report.passes.len(), 1, "expected one pass entry");
    let p = &report.passes[0];
    assert_eq!(p.name, "precompute");
    assert!(p.bytes_in > 0);
    assert!(p.bytes_out > 0);
    Ok(())
}

#[test]
fn embedded_component_respects_explicit_passes_via_cfg() -> anyhow::Result<()> {
    let opt = BinaryenComponentOptimizer::from_bytes(BYTES)?;
    let module = foldable_module();
    // Passing an explicit pass list via CoreOptConfig — the
    // binaryen backend picks it up. `precompute` folds the add.
    let cfg = CoreOptConfig {
        level: CoreOptLevel::Oz,
        passes: vec!["precompute".to_string()],
        ..CoreOptConfig::default()
    };
    let out = opt.optimize(&module, &cfg)?;
    assert!(!out.is_empty(), "empty output from explicit-passes optimize");
    Ok(())
}
