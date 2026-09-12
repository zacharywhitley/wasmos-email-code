//! Corpus benchmark: run the -O2 pipeline across every `*.wasm`
//! file in a directory, validate the output, tabulate size
//! deltas — with optional core-opt (wasm-opt on embedded core
//! modules) and strip-custom (name / producers / debug custom
//! sections) toggles.
//!
//! ```
//! cargo run --release --example corpus_bench -- <dir> [flags…]
//!
//! Flags:
//!   --core-opt         Run wasm-opt on every embedded core module.
//!                      Needs `wasm-opt` on PATH.
//!   --strip            Shorthand for --strip-names --strip-producers
//!                      --strip-debug.
//!   --strip-names      Strip name/component-name custom sections.
//!   --strip-producers  Strip producers custom sections.
//!   --strip-debug      Strip .debug.* custom sections.
//!   --matrix           Run all four combinations (base / +core /
//!                      +strip / +both) and tabulate each mode.
//!                      Overrides individual toggles.
//!   --json <path>      Write the results as JSON to <path>. When
//!                      combined with --baseline, diffs against
//!                      that prior JSON file too.
//!   --baseline <path>  Load a prior --json output and print a
//!                      diff column (delta-of-delta) for each row.
//! ```
//!
//! Not a test (no assertions) — a repeatable harness for the
//! "how big are the practical size wins today?" question.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use wasmos_component_opt::core_opt::{
    CoreOptConfig, CoreOptLevel, CoreOptimizer, ExternalCoreOptimizer,
};
use wasmos_component_opt::passes::{
    AliasCleanup, CrossComponentDedup, DeadEntityElimination, DuplicateModuleElimination,
    FuseIdentityAdapters, Pipeline, StripCustom, StripCustomConfig, TypeDedupByAlias,
    TypeDeduplication, UnusedImportElimination,
};
use wasmos_component_opt::{Component, PassContext, encode, parse, validate_binary};

#[derive(Clone, Copy)]
struct Mode {
    core_opt: bool,
    strip: StripCustomConfig,
}

impl Mode {
    fn label(&self) -> &'static str {
        let s = self.strip.strip_names || self.strip.strip_producers || self.strip.strip_debug;
        match (self.core_opt, s) {
            (false, false) => "-O2",
            (true, false) => "-O2 +core-opt",
            (false, true) => "-O2 +strip",
            (true, true) => "-O2 +core-opt +strip",
        }
    }
}

fn build_pipeline(strip: StripCustomConfig) -> Pipeline {
    let mut p = Pipeline::new();
    let strip_any =
        strip.strip_names || strip.strip_producers || strip.strip_debug || strip.strip_all_custom;
    if strip_any {
        p.add(StripCustom(strip));
    }
    // Mirror `passes::pipeline_for(OptLevel::O2)`.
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

fn optimize_bytes(bytes: &[u8], mode: Mode) -> Result<Vec<u8>> {
    optimize_bytes_inner(bytes, mode, /*top_level=*/ true)
}

fn optimize_bytes_inner(bytes: &[u8], mode: Mode, top_level: bool) -> Result<Vec<u8>> {
    let mut component = parse(bytes)?;
    let _ = top_level; // reserved for potential per-level logging
    let mut pipeline = build_pipeline(mode.strip);
    let mut ctx = PassContext::default();
    pipeline.run_fixed_point(&mut component, &mut ctx, 16)?;

    // Recurse into nested BEFORE running core-opt at the current
    // level — matches the CLI ordering (main.rs::optimize_bytes).
    // Nested failures fall back to a core-opt-only pass on that
    // nested so wasm-opt still runs on its embedded modules.
    recurse_optimize(&mut component, mode)?;

    if mode.core_opt {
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

fn recurse_optimize(c: &mut Component, mode: Mode) -> Result<()> {
    for (_id, nested) in c.nested_components.iter_mut() {
        match optimize_bytes_inner(&nested.bytes, mode, false) {
            Ok(optimized) => nested.bytes = optimized,
            Err(_e) => {
                if mode.core_opt {
                    if let Ok(new) = core_opt_only(&nested.bytes) {
                        nested.bytes = new;
                    }
                }
            }
        }
    }
    Ok(())
}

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

fn run_mode(mode: Mode, wasm_files: &[PathBuf]) -> (Vec<Row>, u64, u64) {
    let mut rows: Vec<Row> = Vec::new();
    let mut total_before: u64 = 0;
    let mut total_after: u64 = 0;
    for path in wasm_files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("  {name}: SKIP (read failed: {e})");
                continue;
            }
        };
        let original = bytes.len();
        total_before += original as u64;
        match optimize_bytes(&bytes, mode) {
            Ok(out) => {
                total_after += out.len() as u64;
                rows.push(Row {
                    name,
                    original,
                    optimized: out.len(),
                    validates: true,
                });
            }
            Err(e) => {
                total_after += original as u64;
                eprintln!("  {name}: FAIL ({e:#})");
                rows.push(Row {
                    name,
                    original,
                    optimized: original,
                    validates: false,
                });
            }
        }
    }
    (rows, total_before, total_after)
}

fn print_rows(mode: Mode, rows: &mut [Row], total_before: u64, total_after: u64) {
    rows.sort_by(|a, b| b.delta().cmp(&a.delta()));
    println!();
    println!("=== mode: {} ===", mode.label());
    println!(
        "{:<55}  {:>12}  {:>12}  {:>10}  {:>6}  {}",
        "artifact", "original", "optimized", "delta", "%", "validates"
    );
    for r in rows.iter() {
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
    println!(
        "total: {} original → {} optimized ({:+} bytes, {:.1}%)",
        total_before, total_after, -total_delta, total_pct
    );
}

fn print_matrix_summary(runs: &[(Mode, u64, u64)]) {
    println!();
    println!("=== matrix summary ===");
    println!(
        "{:<24}  {:>14}  {:>14}  {:>12}  {:>6}",
        "mode", "original", "optimized", "delta", "%"
    );
    for (mode, before, after) in runs {
        let delta = *before as i64 - *after as i64;
        let pct = if *before > 0 {
            100.0 * (delta as f64) / (*before as f64)
        } else {
            0.0
        };
        println!(
            "{:<24}  {:>14}  {:>14}  {:>+12}  {:>5.1}%",
            mode.label(),
            before,
            after,
            -delta,
            pct
        );
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct JsonRow {
    name: String,
    original: usize,
    optimized: usize,
    delta: i64,
    pct: f64,
    validates: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct JsonModeResult {
    mode: String,
    core_opt: bool,
    strip_names: bool,
    strip_producers: bool,
    strip_debug: bool,
    total_before: u64,
    total_after: u64,
    total_delta: i64,
    total_pct: f64,
    rows: Vec<JsonRow>,
}

#[derive(Serialize, Deserialize, Clone)]
struct JsonReport {
    dir: String,
    n_artifacts: usize,
    modes: Vec<JsonModeResult>,
}

fn mode_to_json(mode: Mode, rows: &[Row], before: u64, after: u64) -> JsonModeResult {
    let total_delta = before as i64 - after as i64;
    let total_pct = if before > 0 {
        100.0 * (total_delta as f64) / (before as f64)
    } else {
        0.0
    };
    JsonModeResult {
        mode: mode.label().to_string(),
        core_opt: mode.core_opt,
        strip_names: mode.strip.strip_names,
        strip_producers: mode.strip.strip_producers,
        strip_debug: mode.strip.strip_debug,
        total_before: before,
        total_after: after,
        total_delta,
        total_pct,
        rows: rows
            .iter()
            .map(|r| JsonRow {
                name: r.name.clone(),
                original: r.original,
                optimized: r.optimized,
                delta: r.delta(),
                pct: r.pct(),
                validates: r.validates,
            })
            .collect(),
    }
}

fn print_diff(prior: &JsonReport, now: &JsonReport) {
    println!();
    println!("=== diff vs baseline ===");
    let prior_by_mode: BTreeMap<&str, &JsonModeResult> =
        prior.modes.iter().map(|m| (m.mode.as_str(), m)).collect();
    for cur in &now.modes {
        let Some(prev) = prior_by_mode.get(cur.mode.as_str()) else {
            println!("mode {} — new (no baseline row)", cur.mode);
            continue;
        };
        let dd = cur.total_delta - prev.total_delta;
        let sign = if dd > 0 {
            "+"
        } else if dd < 0 {
            "-"
        } else {
            " "
        };
        println!(
            "{:<24}  prior delta {:>+12} B  now {:>+12} B  ({}{} B change)",
            cur.mode,
            -prev.total_delta,
            -cur.total_delta,
            sign,
            dd.abs()
        );
        // Per-artifact diffs
        let prev_rows: BTreeMap<&str, &JsonRow> =
            prev.rows.iter().map(|r| (r.name.as_str(), r)).collect();
        for r in &cur.rows {
            if let Some(pr) = prev_rows.get(r.name.as_str()) {
                let d = r.delta - pr.delta;
                if d != 0 {
                    println!(
                        "    {:<50}  {:>+10}  vs  {:>+10}  ({:>+10})",
                        trunc(&r.name, 50),
                        -pr.delta,
                        -r.delta,
                        -d
                    );
                }
            } else {
                println!("    {:<50}  NEW  {:>+10}", trunc(&r.name, 50), -r.delta);
            }
        }
    }
}

fn parse_json_flag<'a>(flags: &'a [String], name: &str) -> Option<&'a str> {
    let mut it = flags.iter();
    while let Some(f) = it.next() {
        if f == name {
            return it.next().map(String::as_str);
        }
        if let Some(v) = f.strip_prefix(&format!("{name}=")) {
            return Some(v);
        }
    }
    None
}

fn main() -> Result<()> {
    let mut it = std::env::args().skip(1);
    let dir = it.next().context("usage: corpus_bench <dir> [flags…]")?;
    let flags: Vec<String> = it.collect();
    let dir = PathBuf::from(dir);
    if !dir.is_dir() {
        anyhow::bail!("not a directory: {}", dir.display());
    }
    let has = |f: &str| flags.iter().any(|s| s == f);
    let matrix = has("--matrix");
    let core_opt = has("--core-opt");
    let strip_all = has("--strip");
    let strip = StripCustomConfig {
        strip_names: strip_all || has("--strip-names"),
        strip_producers: strip_all || has("--strip-producers"),
        strip_debug: strip_all || has("--strip-debug"),
        strip_all_custom: false,
    };
    let json_out = parse_json_flag(&flags, "--json").map(PathBuf::from);
    let baseline_path = parse_json_flag(&flags, "--baseline").map(PathBuf::from);

    let mut wasm_files: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("wasm"))
        .collect();
    wasm_files.sort();
    println!(
        "corpus_bench: {} artifact(s) under {}",
        wasm_files.len(),
        dir.display()
    );

    let mut json_modes: Vec<JsonModeResult> = Vec::new();

    if matrix {
        let strip_all_cfg = StripCustomConfig {
            strip_names: true,
            strip_producers: true,
            strip_debug: true,
            strip_all_custom: false,
        };
        let modes = [
            Mode {
                core_opt: false,
                strip: StripCustomConfig::default(),
            },
            Mode {
                core_opt: true,
                strip: StripCustomConfig::default(),
            },
            Mode {
                core_opt: false,
                strip: strip_all_cfg,
            },
            Mode {
                core_opt: true,
                strip: strip_all_cfg,
            },
        ];
        let mut runs: Vec<(Mode, u64, u64)> = Vec::new();
        for mode in modes {
            let (mut rows, before, after) = run_mode(mode, &wasm_files);
            print_rows(mode, &mut rows, before, after);
            runs.push((mode, before, after));
            json_modes.push(mode_to_json(mode, &rows, before, after));
        }
        print_matrix_summary(&runs);
    } else {
        let mode = Mode { core_opt, strip };
        let (mut rows, before, after) = run_mode(mode, &wasm_files);
        print_rows(mode, &mut rows, before, after);
        json_modes.push(mode_to_json(mode, &rows, before, after));
    }

    let report = JsonReport {
        dir: dir.display().to_string(),
        n_artifacts: wasm_files.len(),
        modes: json_modes,
    };

    if let Some(baseline) = baseline_path {
        let prior_bytes = std::fs::read(&baseline)
            .with_context(|| format!("reading baseline {}", baseline.display()))?;
        let prior: JsonReport = serde_json::from_slice(&prior_bytes)
            .with_context(|| format!("parsing baseline JSON at {}", baseline.display()))?;
        print_diff(&prior, &report);
    }

    if let Some(out) = json_out {
        let serialized = serde_json::to_string_pretty(&report)?;
        std::fs::write(&out, serialized)
            .with_context(|| format!("writing JSON output to {}", out.display()))?;
        println!("\nJSON written to {}", out.display());
    }

    Ok(())
}

fn trunc(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}…", &s[..n - 1])
    }
}
