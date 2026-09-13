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

use wasmos_component_opt::canonical::{
    ElisionVerdict, find_boundary_candidates, prove_elidable,
};
use wasmos_component_opt::{OptLevel, Optimizer, parse};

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
        Ok(v) => v.split(':').filter(|s| !s.is_empty()).map(PathBuf::from).collect(),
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
        Ok(v) => v.split(':').filter(|s| !s.is_empty()).map(PathBuf::from).collect(),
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

    // Two pipelines: plain `-O2` (component-level passes only) and
    // `-O2 --core-opt Oz` (adds Binaryen wasm-opt on every embedded
    // core module). Deferred.md's landed-numbers reference the
    // second; the first is a floor for what CBE + dedup + fusion
    // alone can do.
    let opt_plain = Optimizer::new().level(OptLevel::O2);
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
            let pct = (grand_core.total_after as f64
                - grand_core.total_before as f64)
                / (grand_core.total_before as f64)
                * 100.0;
            eprintln!("    aggregate:   {:+.2}%", pct);
        }
    }
}
