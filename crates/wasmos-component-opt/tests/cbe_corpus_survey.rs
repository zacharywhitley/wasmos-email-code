//! CBE corpus survey — walks a directory of real Wasm Component
//! Model artifacts, recurses through every nested subcomponent,
//! and reports per-artifact (candidates found, elidable proved,
//! barrier-breakdown counts). Applies to any wasmos workload,
//! not just cognition.
//!
//! Ignored by default — run with:
//!
//! ```text
//! CBE_SURVEY_ROOTS=<colon-separated dirs> cargo test -p wasmos-component-opt \
//!     --test cbe_corpus_survey -- --ignored --nocapture
//! ```
//!
//! Defaults to `tests/e2e-fixtures` + `../../dist` when the env
//! var is unset. Every candidate is proven; rejection reasons
//! are counted per-barrier so we can see WHICH obligation
//! dominates in real artifacts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wasmos_component_opt::canonical::{find_boundary_candidates, prove_elidable, ElisionVerdict};
use wasmos_component_opt::{parse, OptLevel, Optimizer};

#[derive(Default, Debug)]
struct ArtifactStats {
    subcomponents_visited: usize,
    total_candidates: usize,
    elidable: usize,
    rejected: usize,
    per_barrier: BTreeMap<String, usize>,
}

fn walk(bytes: &[u8], stats: &mut ArtifactStats) {
    let ir = match parse(bytes) {
        Ok(ir) => ir,
        Err(_) => return,
    };
    stats.subcomponents_visited += 1;
    let cands = find_boundary_candidates(&ir);
    for cand in &cands {
        stats.total_candidates += 1;
        let proof = prove_elidable(cand, &ir);
        match &proof.verdict {
            ElisionVerdict::Elidable => stats.elidable += 1,
            ElisionVerdict::Rejected(bs) => {
                stats.rejected += 1;
                for b in bs {
                    *stats.per_barrier.entry(b.to_string()).or_default() += 1;
                }
            }
        }
    }
    // Recurse into nested subcomponents.
    for (_id, nested) in ir.nested_components.iter() {
        if !nested.bytes.is_empty() {
            walk(&nested.bytes, stats);
        }
    }
}

fn survey_dir(root: &Path) -> Vec<(PathBuf, ArtifactStats)> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(_) => return out,
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map_or(false, |x| x == "wasm"))
        .collect();
    paths.sort();
    for p in paths {
        let bytes = match std::fs::read(&p) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let mut s = ArtifactStats::default();
        walk(&bytes, &mut s);
        out.push((p, s));
    }
    out
}

#[test]
#[ignore]
fn cbe_corpus_survey() {
    let roots: Vec<PathBuf> = match std::env::var("CBE_SURVEY_ROOTS") {
        Ok(v) => v
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        Err(_) => {
            let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let fixtures = crate_dir.join("tests").join("e2e-fixtures");
            let dist = crate_dir
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.join("dist"));
            let mut v = vec![fixtures];
            if let Some(d) = dist {
                v.push(d);
            }
            v
        }
    };

    let mut grand = ArtifactStats::default();
    let mut per_artifact: Vec<(PathBuf, ArtifactStats)> = Vec::new();

    for root in &roots {
        eprintln!("=== root: {} ===", root.display());
        let rows = survey_dir(root);
        if rows.is_empty() {
            eprintln!("  (no .wasm files)");
        }
        for (path, s) in rows {
            eprintln!(
                "  {:60}  {} subcomponents  {} candidates  {} elidable  {} rejected",
                path.file_name().and_then(|s| s.to_str()).unwrap_or("?"),
                s.subcomponents_visited,
                s.total_candidates,
                s.elidable,
                s.rejected,
            );
            if !s.per_barrier.is_empty() {
                for (b, n) in &s.per_barrier {
                    eprintln!("      barrier {b}: {n}");
                }
            }
            grand.subcomponents_visited += s.subcomponents_visited;
            grand.total_candidates += s.total_candidates;
            grand.elidable += s.elidable;
            grand.rejected += s.rejected;
            for (b, n) in &s.per_barrier {
                *grand.per_barrier.entry(b.clone()).or_default() += n;
            }
            per_artifact.push((path, s));
        }
    }

    eprintln!();
    eprintln!("=== corpus grand total ===");
    eprintln!("  artifacts:            {}", per_artifact.len());
    eprintln!("  subcomponents visited: {}", grand.subcomponents_visited);
    eprintln!("  total candidates:      {}", grand.total_candidates);
    eprintln!("  elidable:              {}", grand.elidable);
    eprintln!("  rejected:              {}", grand.rejected);
    if !grand.per_barrier.is_empty() {
        eprintln!("  barrier breakdown:");
        for (b, n) in &grand.per_barrier {
            eprintln!("    {b}: {n}");
        }
    }
}

// ============================================================================
// Pipeline size-delta survey — measure which optimizations actually pay off
// on real Component Model workloads. Complements the CBE-specific counts
// above by giving the empirical "does -O2 shrink this artifact?" answer per
// file. Uses the same CBE_SURVEY_ROOTS env-var contract.
//
// Skipped by default; run with:
// ```text
// CBE_SURVEY_ROOTS=<paths> cargo test -p wasmos-component-opt \
//     --test cbe_corpus_survey pipeline_size_delta -- --ignored --nocapture
// ```
// ============================================================================

#[derive(Default, Debug)]
struct PipelineStats {
    successes: usize,
    failures: usize,
    total_before: u64,
    total_after: u64,
}

#[test]
#[ignore]
fn pipeline_size_delta_survey() {
    let roots: Vec<PathBuf> = match std::env::var("CBE_SURVEY_ROOTS") {
        Ok(v) => v
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        Err(_) => {
            let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let fixtures = crate_dir.join("tests").join("e2e-fixtures");
            let dist = crate_dir
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.join("dist"));
            let mut v = vec![fixtures];
            if let Some(d) = dist {
                v.push(d);
            }
            v
        }
    };

    // Two pipelines: plain `-O2` (component-level passes only,
    // wasm-opt auto-enable suppressed) and `-O2 --core-opt Oz`
    // (adds Binaryen wasm-opt on every embedded core module).
    // Deferred.md's landed-numbers reference the second; the
    // first is a floor for what CBE + dedup + fusion alone can do.
    let opt_plain = Optimizer::new().disable_auto_wasm_opt().level(OptLevel::O2);
    let with_wasm_opt = std::process::Command::new("wasm-opt")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let opt_core = if with_wasm_opt {
        Some(
            Optimizer::new()
                .level(OptLevel::O2)
                .wasm_opt()
                .core_opt_level(wasmos_component_opt::core_opt::CoreOptLevel::Oz),
        )
    } else {
        None
    };
    let mut grand = PipelineStats::default();
    let mut grand_core = PipelineStats::default();
    if !with_wasm_opt {
        eprintln!("(wasm-opt not on PATH — skipping the --core-opt column)");
    }

    for root in &roots {
        eprintln!("=== root: {} ===", root.display());
        let entries = match std::fs::read_dir(root) {
            Ok(e) => e,
            Err(_) => {
                eprintln!("  (unreadable)");
                continue;
            }
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map_or(false, |x| x == "wasm"))
            .collect();
        paths.sort();
        if paths.is_empty() {
            eprintln!("  (no .wasm files)");
            continue;
        }
        for p in paths {
            let bytes = match std::fs::read(&p) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let before = bytes.len() as u64;
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("?");
            let plain_result = opt_plain.optimize(&bytes);
            let core_result = opt_core.as_ref().map(|o| o.optimize(&bytes));
            match &plain_result {
                Ok(out) => {
                    let after = out.len() as u64;
                    grand.successes += 1;
                    grand.total_before += before;
                    grand.total_after += after;
                }
                Err(_) => {
                    grand.failures += 1;
                }
            }
            if let Some(Ok(out)) = &core_result {
                let after = out.len() as u64;
                grand_core.successes += 1;
                grand_core.total_before += before;
                grand_core.total_after += after;
            } else if let Some(Err(_)) = &core_result {
                grand_core.failures += 1;
            }
            let plain_col = match &plain_result {
                Ok(out) => {
                    let after = out.len() as u64;
                    let pct = if before > 0 {
                        (after as f64 - before as f64) / (before as f64) * 100.0
                    } else {
                        0.0
                    };
                    format!("{:>10} ({:+.2}%)", after, pct)
                }
                Err(e) => format!("FAILED: {}", e),
            };
            let core_col = match &core_result {
                Some(Ok(out)) => {
                    let after = out.len() as u64;
                    let pct = if before > 0 {
                        (after as f64 - before as f64) / (before as f64) * 100.0
                    } else {
                        0.0
                    };
                    format!("{:>10} ({:+.2}%)", after, pct)
                }
                Some(Err(e)) => format!("FAILED: {}", e),
                None => String::from("-"),
            };
            eprintln!(
                "  {:55}  {:>10}  |  {:<25}  |  {}",
                name, before, plain_col, core_col
            );
        }
    }

    eprintln!();
    eprintln!("=== corpus grand total ===");
    eprintln!("  plain -O2:");
    eprintln!("    successes:   {}", grand.successes);
    eprintln!("    failures:    {}", grand.failures);
    eprintln!(
        "    bytes:       {} → {}",
        grand.total_before, grand.total_after
    );
    if grand.total_before > 0 {
        let pct = (grand.total_after as f64 - grand.total_before as f64)
            / (grand.total_before as f64)
            * 100.0;
        eprintln!("    aggregate:   {:+.2}%", pct);
    }
    if opt_core.is_some() {
        eprintln!("  -O2 --core-opt Oz:");
        eprintln!("    successes:   {}", grand_core.successes);
        eprintln!("    failures:    {}", grand_core.failures);
        eprintln!(
            "    bytes:       {} → {}",
            grand_core.total_before, grand_core.total_after
        );
        if grand_core.total_before > 0 {
            let pct = (grand_core.total_after as f64 - grand_core.total_before as f64)
                / (grand_core.total_before as f64)
                * 100.0;
            eprintln!("    aggregate:   {:+.2}%", pct);
        }
    }
}

// ============================================================================
// Per-pass activity survey — which component-level passes actually fire on
// real corpus artifacts, and how much do they contribute? Reads the
// `RunStats::pass_log` from an explain-enabled `-O2` run and aggregates by
// pass name across the whole corpus.
// ============================================================================

#[derive(Default, Debug)]
struct PassActivity {
    artifacts_touched: std::collections::BTreeSet<String>,
    invocations: usize,
    entities_removed: usize,
}

fn parse_removed(msg: &str) -> Option<usize> {
    // Log lines look like "changed: removed N entities".
    let idx = msg.find("removed ")?;
    let rest = &msg[idx + "removed ".len()..];
    let n_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    rest[..n_end].parse::<usize>().ok()
}

fn is_skipped(msg: &str) -> bool {
    msg.starts_with("skipped:")
}

#[test]
#[ignore]
fn per_pass_activity_survey() {
    let roots: Vec<PathBuf> = match std::env::var("CBE_SURVEY_ROOTS") {
        Ok(v) => v
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        Err(_) => {
            let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            vec![crate_dir.join("tests").join("e2e-fixtures")]
        }
    };

    // Explain-enabled -O2 (no core-opt — we care about the
    // component-level passes only here). The optimizer recurses
    // into nested subcomponents but its facade discards the
    // nested `RunStats`, so we recurse MANUALLY here: parse
    // the outer, run the optimizer on the outer, then walk
    // each nested subcomponent's bytes with the same optimizer
    // to capture its pass log too.
    let opt = Optimizer::new().level(OptLevel::O2).explain(true);
    let mut per_pass: std::collections::BTreeMap<String, PassActivity> =
        std::collections::BTreeMap::new();
    let mut artifacts = 0usize;

    fn walk_and_optimize(
        bytes: &[u8],
        opt: &Optimizer,
        outer_name: &str,
        per_pass: &mut std::collections::BTreeMap<String, PassActivity>,
        local: &mut std::collections::BTreeMap<String, (usize, usize)>,
    ) {
        // Optimize this level with the pipeline and collect its
        // pass_log. `.recurse_nested(false)` so we control the
        // recursion ourselves and don't lose sub_stats.
        let opt_no_recurse = Optimizer::new()
            .disable_auto_wasm_opt()
            .level(OptLevel::O2)
            .explain(true)
            .recurse_nested(false);
        match opt_no_recurse.optimize_with_stats(bytes) {
            Ok((_out, stats)) => {
                for entry in &stats.pass_log {
                    if let Some(n) = parse_removed(&entry.message) {
                        let e = local.entry(entry.pass.clone()).or_default();
                        e.0 += 1;
                        e.1 += n;
                    }
                }
            }
            Err(e) => {
                eprintln!("    [{outer_name}] optimize err: {e}");
            }
        }
        // Recurse: parse the raw bytes just to enumerate nested
        // subcomponents. We use the ORIGINAL bytes for the
        // recursion — the optimized outer's nested.bytes may
        // have been rewritten to reference the enclosing scope
        // and no longer parse standalone.
        let _ = outer_name;
        let ir = match wasmos_component_opt::parse(bytes) {
            Ok(ir) => ir,
            Err(_) => return,
        };
        for (_id, nested) in ir.nested_components.iter() {
            if !nested.bytes.is_empty() {
                walk_and_optimize(&nested.bytes, opt, outer_name, per_pass, local);
            }
        }
    }

    for root in &roots {
        eprintln!("=== root: {} ===", root.display());
        let entries = match std::fs::read_dir(root) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map_or(false, |x| x == "wasm"))
            .collect();
        paths.sort();
        for p in paths {
            let bytes = match std::fs::read(&p) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("?")
                .to_string();
            let mut local: std::collections::BTreeMap<String, (usize, usize)> =
                std::collections::BTreeMap::new();
            walk_and_optimize(&bytes, &opt, &name, &mut per_pass, &mut local);
            artifacts += 1;
            if local.is_empty() {
                eprintln!("  {name}: no pass fired at any nesting depth");
            } else {
                eprintln!("  {name}:");
                for (pass, (inv, rm)) in &local {
                    eprintln!("    {pass}: {inv} invocation(s), {rm} entities removed");
                    let entry = per_pass.entry(pass.clone()).or_default();
                    entry.artifacts_touched.insert(name.clone());
                    entry.invocations += inv;
                    entry.entities_removed += rm;
                }
            }
        }
    }

    eprintln!();
    eprintln!("=== per-pass aggregate ({} artifacts) ===", artifacts);
    // Sort by entities_removed descending — the most impactful
    // pass surfaces first.
    let mut rows: Vec<(&String, &PassActivity)> = per_pass.iter().collect();
    rows.sort_by(|a, b| b.1.entities_removed.cmp(&a.1.entities_removed));
    for (pass, act) in rows {
        eprintln!(
            "  {pass}: {} artifact(s), {} invocation(s), {} entities removed",
            act.artifacts_touched.len(),
            act.invocations,
            act.entities_removed,
        );
    }
    if per_pass.is_empty() {
        eprintln!("  (no component-level passes fired on any artifact)");
    }
}

// ============================================================================
// Rejection-reason survey — surface each pass's `skipped: …` diagnostic
// note per artifact and aggregate the categories. Distinguishes "the
// detector is too conservative" from "the pattern doesn't exist" for
// each zero-firing pass.
// ============================================================================

#[test]
#[ignore]
fn pass_rejection_reason_survey() {
    let roots: Vec<PathBuf> = match std::env::var("CBE_SURVEY_ROOTS") {
        Ok(v) => v
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        Err(_) => {
            let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            vec![crate_dir.join("tests").join("e2e-fixtures")]
        }
    };

    // Aggregate: pass name -> reason line -> artifact count
    let mut agg: std::collections::BTreeMap<String, std::collections::BTreeMap<String, usize>> =
        std::collections::BTreeMap::new();

    fn walk_and_collect(
        bytes: &[u8],
        agg: &mut std::collections::BTreeMap<String, std::collections::BTreeMap<String, usize>>,
    ) {
        let opt_no_recurse = Optimizer::new()
            .disable_auto_wasm_opt()
            .level(OptLevel::O2)
            .explain(true)
            .recurse_nested(false);
        if let Ok((_out, stats)) = opt_no_recurse.optimize_with_stats(bytes) {
            for entry in &stats.pass_log {
                if is_skipped(&entry.message) {
                    let pass_map = agg.entry(entry.pass.clone()).or_default();
                    *pass_map.entry(entry.message.clone()).or_default() += 1;
                }
            }
        }
        if let Ok(ir) = wasmos_component_opt::parse(bytes) {
            for (_id, nested) in ir.nested_components.iter() {
                if !nested.bytes.is_empty() {
                    walk_and_collect(&nested.bytes, agg);
                }
            }
        }
    }

    let mut artifacts = 0usize;
    for root in &roots {
        let entries = match std::fs::read_dir(root) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map_or(false, |x| x == "wasm"))
            .collect();
        paths.sort();
        for p in paths {
            let bytes = match std::fs::read(&p) {
                Ok(b) => b,
                Err(_) => continue,
            };
            walk_and_collect(&bytes, &mut agg);
            artifacts += 1;
        }
    }

    eprintln!();
    eprintln!(
        "=== pass rejection reasons ({} artifacts + all nested) ===",
        artifacts
    );
    for (pass, reasons) in &agg {
        let total: usize = reasons.values().sum();
        eprintln!("  {pass}: {total} skip event(s)");
        // Sort reasons by count descending
        let mut rows: Vec<(&String, &usize)> = reasons.iter().collect();
        rows.sort_by(|a, b| b.1.cmp(a.1));
        for (reason, count) in rows.iter().take(10) {
            eprintln!("    ×{count}: {reason}");
        }
        if reasons.len() > 10 {
            eprintln!("    ({} additional distinct reason(s))", reasons.len() - 10);
        }
    }
    if agg.is_empty() {
        eprintln!("  (no skip diagnostics recorded — passes either fired or were silent)");
    }
}

// ============================================================================
// Per-module tree-shake survey — consumes `CoreOptStats.per_module`
// (added by the coverage-widening slice) to report how many exports
// each embedded core module started with, how many survived the
// component-level tree-shake, and the resulting byte deltas.
//
// Runs with `wasm-opt` on PATH only — the tree-shake path is fed
// bytes to wasm-opt so an absent binary makes the whole run a no-op.
// Skipped otherwise with a printed note.
// ============================================================================

#[test]
#[ignore]
fn tree_shake_per_module_survey() {
    use wasmos_component_opt::core_opt::CoreOptLevel;

    let roots: Vec<PathBuf> = match std::env::var("CBE_SURVEY_ROOTS") {
        Ok(v) => v
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        Err(_) => {
            let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            vec![crate_dir.join("tests").join("e2e-fixtures")]
        }
    };

    let have_wasm_opt = std::process::Command::new("wasm-opt")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !have_wasm_opt {
        eprintln!("(wasm-opt not on PATH — tree-shake survey skipped)");
        return;
    }

    // Aggregate across artifacts.
    let mut total_modules = 0usize;
    let mut total_shaken = 0usize;
    let mut total_exports_before: u64 = 0;
    let mut total_exports_after: u64 = 0;
    let mut total_bytes_before: u64 = 0;
    let mut total_bytes_after: u64 = 0;

    for root in &roots {
        eprintln!("=== root: {} ===", root.display());
        let entries = match std::fs::read_dir(root) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map_or(false, |x| x == "wasm"))
            .collect();
        paths.sort();
        for p in paths {
            let bytes = match std::fs::read(&p) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let opt = Optimizer::new()
                .level(OptLevel::O2)
                .wasm_opt()
                .core_opt_level(CoreOptLevel::Oz);
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("?");
            match opt.optimize_with_stats(&bytes) {
                Ok((_out, stats)) => {
                    let Some(core) = stats.core_opt else {
                        eprintln!("  {name}: core-opt stats absent");
                        continue;
                    };
                    if core.per_module.is_empty() {
                        eprintln!("  {name}: no per-module data");
                        continue;
                    }
                    let mut n_shrunk = 0usize;
                    for m in &core.per_module {
                        if let (Some(b), Some(a)) = (m.exports_before, m.exports_after) {
                            total_exports_before += b as u64;
                            total_exports_after += a as u64;
                            if a < b {
                                n_shrunk += 1;
                            }
                        }
                        total_bytes_before += m.bytes_before as u64;
                        total_bytes_after += m.bytes_after as u64;
                    }
                    total_modules += core.modules_touched;
                    total_shaken += core.modules_tree_shaken;
                    eprintln!(
                        "  {name}: {} modules, {} shaken, {} export-shrunk",
                        core.modules_touched, core.modules_tree_shaken, n_shrunk
                    );
                }
                Err(e) => eprintln!("  {name}: opt err: {e}"),
            }
        }
    }

    eprintln!();
    eprintln!("=== per-module tree-shake aggregate ===");
    eprintln!("  modules_touched:      {}", total_modules);
    eprintln!("  modules_tree_shaken:  {}", total_shaken);
    eprintln!(
        "  exports before → after: {} → {} ({} dropped)",
        total_exports_before,
        total_exports_after,
        total_exports_before.saturating_sub(total_exports_after)
    );
    eprintln!(
        "  bytes before → after: {} → {}",
        total_bytes_before, total_bytes_after
    );
}

// ============================================================================
// Writer per-inner-decl survey — consumes the `WriterStats`
// per-inner-decl counters (added by the coverage-widening slice)
// to confirm the writer flip for Func/Defined/Instance/Component
// inner types stays on the structural path across the whole
// corpus. `inner_*_raw_fallback` counts should be 0 on well-formed
// input; any non-zero row identifies a shape that failed the
// structural emit and fell back to `raw` bytes.
// ============================================================================

#[test]
#[ignore]
fn writer_inner_decl_survey() {
    use wasmos_component_opt::{
        encode, parse as parse_component, reset_writer_stats, take_writer_stats,
    };

    let roots: Vec<PathBuf> = match std::env::var("CBE_SURVEY_ROOTS") {
        Ok(v) => v
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        Err(_) => {
            let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            vec![crate_dir.join("tests").join("e2e-fixtures")]
        }
    };

    let mut agg = wasmos_component_opt::WriterStats::default();
    let mut artifacts = 0usize;

    for root in &roots {
        eprintln!("=== root: {} ===", root.display());
        let entries = match std::fs::read_dir(root) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map_or(false, |x| x == "wasm"))
            .collect();
        paths.sort();
        for p in paths {
            let bytes = match std::fs::read(&p) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("?");
            let ir = match parse_component(&bytes) {
                Ok(ir) => ir,
                Err(_) => continue,
            };
            reset_writer_stats();
            if encode(&ir).is_err() {
                continue;
            }
            let s = take_writer_stats();
            artifacts += 1;
            eprintln!(
                "  {name}: inst-body={} comp-body={} inner: func={}/{} def={}/{} res={} inst={}/{} comp={}/{}",
                s.instance_structural,
                s.component_structural,
                s.inner_func_structural,
                s.inner_func_raw_fallback,
                s.inner_defined_structural,
                s.inner_defined_raw_fallback,
                s.inner_resource_structural,
                s.inner_instance_structural,
                s.inner_instance_raw_fallback,
                s.inner_component_structural,
                s.inner_component_raw_fallback,
            );
            agg.instance_structural += s.instance_structural;
            agg.component_structural += s.component_structural;
            agg.inner_func_structural += s.inner_func_structural;
            agg.inner_func_raw_fallback += s.inner_func_raw_fallback;
            agg.inner_defined_structural += s.inner_defined_structural;
            agg.inner_defined_raw_fallback += s.inner_defined_raw_fallback;
            agg.inner_resource_structural += s.inner_resource_structural;
            agg.inner_instance_structural += s.inner_instance_structural;
            agg.inner_instance_raw_fallback += s.inner_instance_raw_fallback;
            agg.inner_component_structural += s.inner_component_structural;
            agg.inner_component_raw_fallback += s.inner_component_raw_fallback;
        }
    }

    eprintln!();
    eprintln!(
        "=== writer inner-decl aggregate ({} artifacts) ===",
        artifacts
    );
    eprintln!("  instance-body structural:   {}", agg.instance_structural);
    eprintln!("  component-body structural:  {}", agg.component_structural);
    eprintln!(
        "  inner Func:      {} structural, {} raw fallback",
        agg.inner_func_structural, agg.inner_func_raw_fallback
    );
    eprintln!(
        "  inner Defined:   {} structural, {} raw fallback",
        agg.inner_defined_structural, agg.inner_defined_raw_fallback
    );
    eprintln!(
        "  inner Resource:  {} structural (no fallback)",
        agg.inner_resource_structural
    );
    eprintln!(
        "  inner Instance:  {} structural, {} raw fallback",
        agg.inner_instance_structural, agg.inner_instance_raw_fallback
    );
    eprintln!(
        "  inner Component: {} structural, {} raw fallback",
        agg.inner_component_structural, agg.inner_component_raw_fallback
    );
    // Non-zero raw fallbacks are informational (not asserted) —
    // they identify shapes that still need substrate work to
    // fully model.
}
