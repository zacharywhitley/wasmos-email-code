//! End-to-end pairing tests: use the embedded bytes to construct
//! `wasmos-component-opt`'s `BinaryenComponentOptimizer` and
//! exercise the surface it exposes — optimize, analyze,
//! optimize_with_report + explicit passes. Runtime warrant against
//! regressions in the embed<->opt contract AND the profile/passes
//! + analyzer additions.

use wasm_encoder::{
    CodeSection, ExportKind, ExportSection, Function, FunctionSection, MemArg, MemorySection,
    MemoryType, Module, TypeSection, ValType,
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

/// A meatier fixture than `foldable_module`: one page of linear
/// memory, an exported entry that writes a constant to address 0
/// and reads it back through a local (giving `precompute` / `dce`
/// something to fold), plus a second function that is never
/// referenced by any export or call — `remove-unused-module-elements`
/// should strip it under Oz. The memory is exported so Binaryen
/// cannot dead-store-eliminate the write.
fn heap_touching_module() -> Vec<u8> {
    let mut m = Module::new();
    // Two functions, both `() -> i32`.
    let mut ts = TypeSection::new();
    ts.ty().function([], [ValType::I32]);
    m.section(&ts);
    let mut fs = FunctionSection::new();
    fs.function(0);
    fs.function(0);
    m.section(&fs);
    // One page of linear memory.
    let mut ms = MemorySection::new();
    ms.memory(MemoryType {
        minimum: 1,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    m.section(&ms);
    // Export only func 0 + the memory. Func 1 is unreachable from
    // any export — the DCE pass under Oz should strip it entirely.
    let mut es = ExportSection::new();
    es.export("run", ExportKind::Func, 0);
    es.export("memory", ExportKind::Memory, 0);
    m.section(&es);
    let mut cs = CodeSection::new();
    let mem = MemArg {
        offset: 0,
        align: 2,
        memory_index: 0,
    };
    // Func 0: one i32 local. Store 42 at addr 0, reload it into
    // the local, return the local. `precompute` should collapse
    // the round-trip; the exported memory keeps the store visible
    // so Binaryen cannot drop it.
    let mut f0 = Function::new([(1, ValType::I32)]);
    f0.instructions()
        .i32_const(0)
        .i32_const(42)
        .i32_store(mem)
        .i32_const(0)
        .i32_load(mem)
        .local_set(0)
        .local_get(0)
        .end();
    cs.function(&f0);
    // Func 1: dead-code — nothing exports or calls it.
    let mut f1 = Function::new([]);
    f1.instructions().i32_const(7).end();
    cs.function(&f1);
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
fn binaryen_oz_heap_touching_wat_snapshot() -> anyhow::Result<()> {
    // Wider WAT-form snapshot: a module that declares linear
    // memory, does a store/load round-trip through an i32 local,
    // and carries a dead second function. Under Oz the vendored
    // Binaryen must (a) keep the exported memory + the round-trip
    // observable through the memory export, (b) fold the local
    // round-trip via `precompute`, and (c) strip the unreachable
    // function via `remove-unused-module-elements`. Any of those
    // regressing on a Binaryen version bump shows up here as a
    // golden diff — reviewer decides whether to refresh via
    // `UPDATE_GOLDEN=1`.
    let opt = BinaryenComponentOptimizer::from_bytes(BYTES)?;
    let module = heap_touching_module();
    let cfg = CoreOptConfig {
        level: CoreOptLevel::Oz,
        ..CoreOptConfig::default()
    };
    let optimized = opt.optimize(&module, &cfg)?;
    let wat = wasmprinter::print_bytes(&optimized).expect("wasmprinter");
    assert_golden("binaryen_oz_heap_touching", &wat);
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
    assert!(
        !out.is_empty(),
        "empty output from explicit-passes optimize"
    );
    Ok(())
}

#[test]
fn embedded_component_fixpoint_knob_routes_and_falls_through() -> anyhow::Result<()> {
    // Runtime warrant for the `.core_opt_fixpoint(N)` facade knob
    // (commit e04deb4b) exercised at the `optimize()` layer that
    // the CLI + facade both go through. Two assertions:
    //
    // 1. `fixpoint_iterations: Some(N)` + non-empty `passes` routes
    //    through `optimize-until-fixpoint` and returns validated
    //    output. On a module Binaryen has already folded flat
    //    (single `i32.const`) iteration 2 stops on
    //    byte-size stability — the fixpoint path is what fires
    //    even so, the output just doesn't shrink further.
    //
    // 2. `fixpoint_iterations: Some(N)` + EMPTY `passes` MUST NOT
    //    enter the fixpoint path. The WIT contract forbids an
    //    empty pass list on `optimize-until-fixpoint`; the backend
    //    would return an error. Verify the facade knob's
    //    documented "no-op without an explicit pass list" behaviour
    //    is honoured — falls through to the standard one-shot
    //    `optimize` call and returns valid output.
    let opt = BinaryenComponentOptimizer::from_bytes(BYTES)?;
    let module = foldable_module();

    // Case 1: fixpoint fires with a non-empty pass list.
    let cfg_fp = CoreOptConfig {
        level: CoreOptLevel::Oz,
        passes: vec!["precompute".to_string(), "vacuum".to_string()],
        fixpoint_iterations: Some(4),
        ..CoreOptConfig::default()
    };
    let out_fp = opt.optimize(&module, &cfg_fp)?;
    assert!(!out_fp.is_empty(), "fixpoint path returned empty bytes");
    wasmos_component_opt::validate_binary(&out_fp).expect("fixpoint output validates");

    // Case 2: fixpoint requested but no explicit passes → fall
    // through to the standard one-shot path (analyzer-gated skip
    // does NOT fire here — the fixture has one function).
    let cfg_no_passes = CoreOptConfig {
        level: CoreOptLevel::Oz,
        passes: Vec::new(),
        fixpoint_iterations: Some(4),
        ..CoreOptConfig::default()
    };
    let out_fallthrough = opt.optimize(&module, &cfg_no_passes)?;
    assert!(
        !out_fallthrough.is_empty(),
        "fall-through path returned empty bytes"
    );
    wasmos_component_opt::validate_binary(&out_fallthrough).expect("fall-through output validates");
    // The default -O pipeline shrinks the folded add, matching
    // `embedded_component_optimizes_trivial_core_module`. A regress
    // where an empty pass list accidentally reached the fixpoint
    // call would surface as a WIT-side error before we got here.
    assert!(
        out_fallthrough.len() < module.len(),
        "fall-through path should still shrink under -Oz ({} → {})",
        module.len(),
        out_fallthrough.len()
    );

    Ok(())
}
