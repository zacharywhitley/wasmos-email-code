//! Corpus benchmark: run the -O2 pipeline (and optionally
//! `--core-opt`) across every `*.wasm` file in a directory,
//! validate the output, and tabulate size deltas.
//!
//! Usage:
//!     cargo run --release --example corpus_bench -- <dir> [--core-opt]
//!
//! Any component-model artifact under `<dir>` is passed through
//! the same pipeline the CLI invokes for `optimize --level 2`
//! (plus core-opt when the flag is present) and the top-level
//! output is re-validated through `wasmparser::Validator`.
//! Rows land sorted by descending delta.
//!
//! Not a test (no assertions) — it's a repeatable harness for
//! the "how big are the practical size wins today?" question.

use std::path::PathBuf;

use anyhow::{Context, Result};
use wasmos_component_opt::core_opt::{
    CoreOptConfig, CoreOptLevel, CoreOptimizer, ExternalCoreOptimizer,
};
use wasmos_component_opt::passes::{
    AliasCleanup, CrossComponentDedup, DeadEntityElimination, DuplicateModuleElimination,
    FuseIdentityAdapters, Pipeline, TypeDedupByAlias, TypeDeduplication, UnusedImportElimination,
};
use wasmos_component_opt::{Component, PassContext, encode, parse, validate_binary};

fn build_pipeline() -> Pipeline {
    // Mirror `passes::pipeline_for(OptLevel::O2)` — the CLI's
    // `--level 2` regime, but built from public API pieces so this
    // example doesn't rely on the internal helper.
    let mut p = Pipeline::new();
    p.add(AliasCleanup);
    p.add(FuseIdentityAdapters);
    p.add(DeadEntityElimination);
    p.add(UnusedImportElimination);
    p.add(TypeDeduplication);
    p.add(TypeDedupByAlias);
    p.add(DuplicateModuleElimination);
    p.add(CrossComponentDedup);
    p
}

fn optimize_bytes(bytes: &[u8], core_opt: bool) -> Result<Vec<u8>> {
    optimize_bytes_inner(bytes, core_opt, /*top_level=*/ true)
}

fn optimize_bytes_inner(bytes: &[u8], core_opt: bool, top_level: bool) -> Result<Vec<u8>> {
    let mut component = parse(bytes)?;
    let mut pipeline = build_pipeline();
    let mut ctx = PassContext::default();
    pipeline.run_fixed_point(&mut component, &mut ctx, 16)?;

    // Recurse into nested BEFORE running core-opt at the current
    // level — matches the CLI ordering (main.rs::optimize_bytes).
    // Nested failures fall back to a core-opt-only pass on that
    // nested so wasm-opt still runs on its embedded modules.
    recurse_optimize(&mut component, core_opt)?;

    if core_opt {
        let optimizer = ExternalCoreOptimizer::wasm_opt();
        let cfg = CoreOptConfig {
            level: CoreOptLevel::O2,
            extra_args: Vec::new(),
        };
        let _ = wasmos_component_opt::core_opt::optimize_all_modules(
            &mut component,
            &optimizer as &dyn CoreOptimizer,
            &cfg,
        )?;
    }

    let out = encode(&component)?;
    // Only the top-level output is validated. Nested
    // subcomponents viewed in isolation can legitimately fail
    // wasmparser — their outer aliases reach out to types that
    // exist only in the enclosing parent's scope.
    if top_level {
        validate_binary(&out)?;
    }
    Ok(out)
}

fn recurse_optimize(c: &mut Component, core_opt: bool) -> Result<()> {
    for (_id, nested) in c.nested_components.iter_mut() {
        match optimize_bytes_inner(&nested.bytes, core_opt, false) {
            Ok(optimized) => nested.bytes = optimized,
            Err(_e) => {
                // Reader coverage gaps at deeper nesting fall
                // through. If core-opt is requested, try the
                // pipeline-free path so wasm-opt still hits the
                // embedded modules even when we can't fully
                // re-emit this subcomponent structurally.
                if core_opt {
                    if let Ok(new) = core_opt_only(&nested.bytes) {
                        nested.bytes = new;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Fallback: parse, run core-opt on every core module, recurse
/// into further nested components applying the same, re-encode.
/// No component-model passes; no per-level validation.
fn core_opt_only(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut component = parse(bytes)?;
    let optimizer = ExternalCoreOptimizer::wasm_opt();
    let cfg = CoreOptConfig {
        level: CoreOptLevel::O2,
        extra_args: Vec::new(),
    };
    let _ = wasmos_component_opt::core_opt::optimize_all_modules(
        &mut component,
        &optimizer as &dyn CoreOptimizer,
        &cfg,
    )?;
    for (_id, nested) in component.nested_components.iter_mut() {
        if let Ok(new) = core_opt_only(&nested.bytes) {
            nested.bytes = new;
        }
    }
    Ok(encode(&component)?)
}

#[derive(Clone)]
struct Row {
    name: String,
    original: usize,
    optimized: usize,
    validates: bool,
}

impl Row {
    fn delta(&self) -> i64 {
        self.original as i64 - self.optimized as i64
    }
    fn pct(&self) -> f64 {
        if self.original == 0 {
            0.0
        } else {
            100.0 * (self.delta() as f64) / (self.original as f64)
        }
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = args.next().context("usage: corpus_bench <dir> [--core-opt]")?;
    let core_opt = args.any(|a| a == "--core-opt");

    let dir = PathBuf::from(dir);
    if !dir.is_dir() {
        anyhow::bail!("not a directory: {}", dir.display());
    }

    let mut wasm_files: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("wasm"))
        .collect();
    wasm_files.sort();

    println!(
        "corpus_bench: {} artifact(s) under {} — mode: {}",
        wasm_files.len(),
        dir.display(),
        if core_opt { "-O2 + --core-opt" } else { "-O2 only" }
    );

    let mut rows: Vec<Row> = Vec::new();
    let mut total_before: u64 = 0;
    let mut total_after: u64 = 0;

    for path in &wasm_files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                println!("  {name}: SKIP (read failed: {e})");
                continue;
            }
        };
        let original = bytes.len();
        total_before += original as u64;

        match optimize_bytes(&bytes, core_opt) {
            Ok(out) => {
                let optimized = out.len();
                total_after += optimized as u64;
                rows.push(Row {
                    name,
                    original,
                    optimized,
                    validates: true,
                });
            }
            Err(e) => {
                total_after += original as u64;
                println!("  {name}: FAIL ({e:#})");
                rows.push(Row {
                    name,
                    original,
                    optimized: original,
                    validates: false,
                });
            }
        }
    }

    rows.sort_by(|a, b| b.delta().cmp(&a.delta()));

    println!();
    println!(
        "{:<55}  {:>12}  {:>12}  {:>10}  {:>6}  {}",
        "artifact", "original", "optimized", "delta", "%", "validates"
    );
    for r in &rows {
        println!(
            "{:<55}  {:>12}  {:>12}  {:>+10}  {:>5.1}%  {}",
            trunc(&r.name, 55),
            r.original,
            r.optimized,
            -r.delta(),
            r.pct(),
            if r.validates { "ok" } else { "INVALID" }
        );
    }

    let total_delta = total_before as i64 - total_after as i64;
    let total_pct = if total_before > 0 {
        100.0 * (total_delta as f64) / (total_before as f64)
    } else {
        0.0
    };
    println!();
    println!(
        "total: {} original → {} optimized ({:+} bytes, {:.1}%)",
        total_before, total_after, -total_delta, total_pct
    );

    Ok(())
}

fn trunc(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}…", &s[..n - 1])
    }
}
