//! Cross-adapter perf harness for the wasmos-runtime abstraction.
//!
//! Runs `wasmos_runtime_conformance::run_conformance` through each
//! adapter (LTS wasmtime v48 + edge; also WAMR when the `wamr`
//! feature is on) N times, measures wall-clock per run via
//! `std::time::Instant`, prints a comparison table with mean /
//! min / max per adapter and the LTS-vs-edge delta (plus a
//! LTS-vs-WAMR cross-runtime delta with the WAMR feature on).
//!
//! ## Scope
//!
//! Total-suite timing only — no per-check breakdown. Per-check
//! timing would need a hook on `ConformanceReport::record`; land
//! it in a follow-up if a workload asks. This harness is enough
//! to catch macroscopic regressions between adapters.
//!
//! ## When to run
//!
//! Not on every push (adds ~10-20s per adapter × N runs). Manual
//! trigger via `just perf-report` before merging a change that
//! touches the marshalling layer, the WitBridge blankets, or
//! either adapter's instance/import machinery. `cargo run
//! --release -p wasmos-runtime-perf --features wamr` for the
//! cross-runtime comparison — that adds ~30s of WAMR C-library
//! build time on the first build.
//!
//! ## Motivating context
//!
//! Phase 6.9 tvm-wasm recon flagged a potential
//! `CoreImports` vtable-vs-monomorphised perf concern on
//! `raw_linker.rs`'s 104 `func_wrap` closures. This harness lands
//! the measurement machinery for that class of question — if the
//! tvm-wasm migration surfaces a >10% regression, the numbers
//! come from here.
//!
//! ## WAMR row (feature-gated)
//!
//! With `--features wamr`, the harness also runs the conformance
//! suite through the WAMR adapter. WAMR is a partial-capability
//! adapter (no CM, no wasi:p2, no `SharedMemoryImports`) — about
//! 35 of the 55 checks skip cleanly with an "adapter doesn't
//! declare the capability" message. This DOES mean WAMR's total
//! suite time is not directly comparable to wasmtime's (WAMR does
//! less work), so the harness reports the WAMR row separately
//! and prints only the per-module deltas for modules where both
//! adapters actually ran checks.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_conformance::run_conformance_timed;
#[cfg(feature = "wamr")]
use wasmos_runtime_wamr::WamrRuntime;
#[cfg(feature = "wamr-cm")]
use wasmos_runtime_wamr_cm::WamrCmRuntime;
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

mod workloads;

use workloads::{time_all_workloads, WorkloadKind, WorkloadTimings};

/// How many times to run the suite per adapter. 5 is enough for a
/// stable mean without making the CLI feel slow; override via env
/// (`WASMOS_PERF_RUNS=20`) for finer-grained numbers.
fn runs_from_env() -> usize {
    std::env::var("WASMOS_PERF_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runs = runs_from_env();
    println!("wasmos-runtime perf harness — {runs} runs per adapter");
    println!("=========================================================");
    if cfg!(debug_assertions) {
        println!(
            "!! debug build detected — numbers are inflated 5-20x vs release.\n\
             For representative timings, run:  cargo run --release -p \
             wasmos-runtime-perf",
        );
        println!();
    }
    println!();

    // Warm-up run per adapter — first iteration includes lazy
    // cargo-metadata reads + fixture load; excluding it from the
    // stats gives numbers closer to steady state.
    print!("warm-up ...");
    time_v48_suite().await?;
    time_edge_suite().await?;
    #[cfg(feature = "wamr")]
    time_wamr_suite().await?;
    #[cfg(feature = "wamr-cm")]
    time_wamr_cm_suite().await?;
    println!(" done");
    println!();

    let v48_runs = measure_adapter("wasmtime v48 (LTS)", runs, time_v48_suite).await?;
    let edge_runs = measure_adapter("wasmtime edge", runs, time_edge_suite).await?;
    #[cfg(feature = "wamr")]
    let wamr_runs = measure_adapter("wamr", runs, time_wamr_suite).await?;
    #[cfg(feature = "wamr-cm")]
    let wamr_cm_runs = measure_adapter("wamr-cm", runs, time_wamr_cm_suite).await?;

    let v48_total: Vec<Duration> = v48_runs.iter().map(|r| r.total).collect();
    let edge_total: Vec<Duration> = edge_runs.iter().map(|r| r.total).collect();
    print_summary(&v48_total, &edge_total);

    // Per-module comparison — the diagnostic surface added
    // post-total-timing (see `run_conformance_timed` in
    // wasmos-runtime-conformance).
    print_module_summary(&v48_runs, &edge_runs);

    // Cross-runtime section (WAMR): only when the feature is on.
    #[cfg(feature = "wamr")]
    {
        let wamr_total: Vec<Duration> = wamr_runs.iter().map(|r| r.total).collect();
        print_cross_runtime_summary(&v48_total, &wamr_total);
        print_cross_runtime_module_summary(&v48_runs, &wamr_runs);
    }
    // Cross-runtime section (WAMR-CM): only when the feature is on.
    // Roadmap-post-second-adapter §D2 Slice 1.
    #[cfg(feature = "wamr-cm")]
    {
        let wamr_cm_total: Vec<Duration> = wamr_cm_runs.iter().map(|r| r.total).collect();
        print_cross_runtime_summary_named("wamr-cm", &v48_total, &wamr_cm_total);
        print_cross_runtime_module_summary_named("wamr-cm", &v48_runs, &wamr_cm_runs);
    }

    // Roadmap-post-second-adapter §D2 Slice 2 — workload section.
    // The suite runs above measure correctness-shaped work; these
    // narrow workloads isolate one perf profile per row so the
    // interpret-vs-JIT and per-call-marshalling cost surfaces
    // separately from the mixed-cost suite total.
    println!();
    let mut workload_runs: Vec<(&str, WorkloadTimings)> = Vec::new();
    workload_runs.push(("wasmtime v48 (LTS)", measure_workloads_v48(runs).await?));
    workload_runs.push(("wasmtime edge", measure_workloads_edge(runs).await?));
    #[cfg(feature = "wamr")]
    workload_runs.push(("wamr", measure_workloads_wamr(runs).await?));
    #[cfg(feature = "wamr-cm")]
    workload_runs.push(("wamr-cm", measure_workloads_wamr_cm(runs).await?));
    print_workload_summary(&workload_runs);
    Ok(())
}

/// One run's timing: the wall-clock total + a per-module breakdown.
/// The breakdown maps `checks::MODULE::run` labels to their elapsed
/// time. Order matches the module list in `run_conformance_timed`
/// (which is the order of `run_conformance`).
struct RunTiming {
    total: Duration,
    modules: Vec<(&'static str, Duration)>,
}

/// Run one adapter's suite N times, collecting per-run durations.
/// The `run_one` fn closes over the adapter type since the two
/// `WasmtimeXRuntime` types don't share a trait bound the way
/// tokio-friendly generics do.
async fn measure_adapter<F, Fut>(
    label: &str,
    runs: usize,
    run_one: F,
) -> Result<Vec<RunTiming>, Box<dyn std::error::Error>>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<RunTiming, Box<dyn std::error::Error>>>,
{
    print!("{label}: ");
    let mut out = Vec::with_capacity(runs);
    for _ in 0..runs {
        let dur = run_one().await?;
        out.push(dur);
        print!(".");
        use std::io::Write;
        std::io::stdout().flush().ok();
    }
    println!(" done");
    Ok(out)
}

async fn time_v48_suite() -> Result<RunTiming, Box<dyn std::error::Error>> {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())?;
    let start = Instant::now();
    let (report, modules) = run_conformance_timed(&runtime).await;
    let total = start.elapsed();
    // Fail fast if the suite itself regresses — a perf number for a
    // broken suite is meaningless. Correctness gate is FAILURES only;
    // an occasional Skip (e.g. a capability the suite advertises for
    // future work) is expected and doesn't invalidate timing —
    // the conformance/differential crates enforce the pass rate.
    assert_eq!(
        report.failed_count(),
        0,
        "v48 conformance suite has failures — fix those first ({} failed / {} skipped)",
        report.failed_count(),
        report.skipped_count(),
    );
    Ok(RunTiming { total, modules })
}

async fn time_edge_suite() -> Result<RunTiming, Box<dyn std::error::Error>> {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default())?;
    let start = Instant::now();
    let (report, modules) = run_conformance_timed(&runtime).await;
    let total = start.elapsed();
    assert_eq!(
        report.failed_count(),
        0,
        "edge conformance suite has failures — fix those first ({} failed / {} skipped)",
        report.failed_count(),
        report.skipped_count(),
    );
    Ok(RunTiming { total, modules })
}

/// WAMR variant. Assertion is weaker than v48/edge: WAMR is a
/// partial-capability adapter so ~35 of the 55 checks legitimately
/// Skip (no CM, no wasi:p2, no `SharedMemoryImports`). We require
/// zero FAILURES; skips are expected.
#[cfg(feature = "wamr")]
async fn time_wamr_suite() -> Result<RunTiming, Box<dyn std::error::Error>> {
    let runtime = WamrRuntime::try_new()?;
    let start = Instant::now();
    let (report, modules) = run_conformance_timed(&runtime).await;
    let total = start.elapsed();
    assert_eq!(
        report.failed_count(),
        0,
        "wamr conformance suite has failures — fix those first ({} failed / {} skipped)",
        report.failed_count(),
        report.skipped_count(),
    );
    Ok(RunTiming { total, modules })
}

/// Roadmap-post-second-adapter §D2 Slice 1 — WAMR-CM variant.
/// Same assertion posture as the core-Wasm `wamr` variant: WAMR-CM
/// is a partial-capability adapter (no core-Wasm, no shared memory,
/// no preemption/fuel/deadline, no WASI-preview2 pre-A1a); many
/// checks legitimately Skip. Requires zero FAILURES.
#[cfg(feature = "wamr-cm")]
async fn time_wamr_cm_suite() -> Result<RunTiming, Box<dyn std::error::Error>> {
    let runtime = WamrCmRuntime::try_new()?;
    let start = Instant::now();
    let (report, modules) = run_conformance_timed(&runtime).await;
    let total = start.elapsed();
    assert_eq!(
        report.failed_count(),
        0,
        "wamr-cm conformance suite has failures — fix those first ({} failed / {} skipped)",
        report.failed_count(),
        report.skipped_count(),
    );
    Ok(RunTiming { total, modules })
}

/// Per-module comparison table: LTS mean, edge mean, delta%, per
/// module. Sorted by |delta%| descending — the biggest divergence
/// surfaces at the top, which is what a bisector wants.
fn print_module_summary(v48: &[RunTiming], edge: &[RunTiming]) {
    println!();
    println!("=========================================================");
    println!("Per-module means (sorted by |LTS-vs-edge delta%|)");
    println!(
        "{:<28}  {:>10}  {:>10}  {:>10}",
        "module", "v48 mean", "edge mean", "delta%"
    );
    println!("{}", "-".repeat(64));

    let v48_means = aggregate_module_means(v48);
    let edge_means = aggregate_module_means(edge);

    // Collect (name, v48_mean, edge_mean, delta_pct); sort by
    // |delta_pct| desc.
    let mut rows: Vec<(&'static str, Duration, Duration, f64)> = v48_means
        .iter()
        .filter_map(|(name, v48_mean)| {
            edge_means.get(name).map(|edge_mean| {
                let delta_pct = if v48_mean.as_nanos() > 0 {
                    ((edge_mean.as_nanos() as f64 - v48_mean.as_nanos() as f64)
                        / v48_mean.as_nanos() as f64)
                        * 100.0
                } else {
                    0.0
                };
                (*name, *v48_mean, *edge_mean, delta_pct)
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b.3.abs()
            .partial_cmp(&a.3.abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    for (name, v48_m, edge_m, delta_pct) in rows {
        let sign = if delta_pct >= 0.0 { "+" } else { "" };
        // Only draw attention to modules with >20% divergence at
        // the row level — small modules (like `metadata`) can
        // easily swing 50% on noise but the absolute delta is
        // insignificant.
        let marker = if delta_pct.abs() > 20.0 && v48_m > Duration::from_millis(10) {
            "!!"
        } else {
            "  "
        };
        println!(
            "{marker} {:<25}  {:>10}  {:>10}  {:>9}",
            name,
            format_duration(v48_m),
            format_duration(edge_m),
            format!("{sign}{:.1}%", delta_pct),
        );
    }
    println!();
    println!("!! marks modules with >20% delta AND >10ms baseline —");
    println!("   candidates for bisection if the summary total-delta was flagged.");
}

/// Aggregate per-module timings across N runs → module name → mean.
fn aggregate_module_means(runs: &[RunTiming]) -> HashMap<&'static str, Duration> {
    let mut buckets: HashMap<&'static str, Vec<Duration>> = HashMap::new();
    for run in runs {
        for (name, dur) in &run.modules {
            buckets.entry(*name).or_default().push(*dur);
        }
    }
    buckets
        .into_iter()
        .map(|(name, samples)| (name, mean(&samples)))
        .collect()
}

/// Emit a two-column table with min/mean/max per adapter + the
/// LTS-vs-edge delta. Formatting matches what a maintainer wants
/// to glance at during a PR review.
fn print_summary(v48: &[Duration], edge: &[Duration]) {
    println!();
    println!("=========================================================");
    println!(
        "{:<12}  {:>10}  {:>10}  {:>10}",
        "adapter", "min", "mean", "max"
    );
    println!("{}", "-".repeat(57));
    print_row("v48 (LTS)", v48);
    print_row("edge", edge);
    println!("{}", "-".repeat(57));
    // Delta: mean(edge) - mean(v48). Negative = edge is faster.
    let d_edge = mean(edge);
    let d_v48 = mean(v48);
    let delta_ns = d_edge.as_nanos() as i128 - d_v48.as_nanos() as i128;
    let delta_pct = if d_v48.as_nanos() > 0 {
        (delta_ns as f64 / d_v48.as_nanos() as f64) * 100.0
    } else {
        0.0
    };
    let sign = if delta_ns >= 0 { "+" } else { "" };
    println!(
        "{:<12}  {:>10}  {:>10}  {:>10}",
        "delta",
        "",
        format!("{sign}{:.2}%", delta_pct),
        format!(
            "{sign}{}",
            format_duration(Duration::from_nanos(delta_ns.unsigned_abs() as u64))
        ),
    );
    println!();
    if delta_pct.abs() > 10.0 {
        println!(
            "!! LTS vs edge mean-delta >10% ({delta_pct:+.2}%). Investigate before \
             assuming a regression: (a) run more iterations (WASMOS_PERF_RUNS=20), \
             (b) check if either adapter had a recent change (git log runtime/wasmtime/), \
             (c) check machine load (kernel scheduling can skew short-suite timing)."
        );
    } else {
        println!("OK LTS vs edge mean within ±10% — adapter divergence looks normal");
    }
}

fn print_row(label: &str, samples: &[Duration]) {
    let min = *samples.iter().min().unwrap_or(&Duration::ZERO);
    let max = *samples.iter().max().unwrap_or(&Duration::ZERO);
    let mean = mean(samples);
    println!(
        "{:<12}  {:>10}  {:>10}  {:>10}",
        label,
        format_duration(min),
        format_duration(mean),
        format_duration(max),
    );
}

fn mean(samples: &[Duration]) -> Duration {
    if samples.is_empty() {
        return Duration::ZERO;
    }
    let total_nanos: u128 = samples.iter().map(|d| d.as_nanos()).sum();
    Duration::from_nanos((total_nanos / samples.len() as u128) as u64)
}

fn format_duration(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms >= 100.0 {
        format!("{ms:.0}ms")
    } else if ms >= 10.0 {
        format!("{ms:.1}ms")
    } else {
        format!("{ms:.2}ms")
    }
}

// ---------------------------------------------------------------------------
// Cross-runtime section — WAMR vs wasmtime v48 (feature-gated)
// ---------------------------------------------------------------------------

/// WAMR-vs-v48 total-time comparison. Framed as "cross-runtime"
/// rather than "delta%" because the two adapters do materially
/// different work — WAMR skips ~35 of the 55 conformance checks
/// (no CM, no wasi:p2, no shared-memory imports), so raw
/// total-time comparison compares apples to oranges. The report
/// still shows both totals so a maintainer can see the shape.
#[cfg(feature = "wamr")]
fn print_cross_runtime_summary(v48: &[Duration], wamr: &[Duration]) {
    println!();
    println!("=========================================================");
    println!("Cross-runtime — wasmtime v48 vs WAMR");
    println!(
        "{:<12}  {:>10}  {:>10}  {:>10}",
        "adapter", "min", "mean", "max"
    );
    println!("{}", "-".repeat(57));
    print_row("v48 (LTS)", v48);
    print_row("wamr", wamr);
    println!("{}", "-".repeat(57));
    println!(
        "NOTE: WAMR is a partial-capability adapter — ~35 of the 55 conformance\n\
         checks Skip cleanly on WAMR (no CM, no wasi:p2, no shared-memory\n\
         imports). Total-time comparison across adapters is therefore only\n\
         directionally meaningful; the per-module table below only compares\n\
         modules where WAMR actually ran checks."
    );
    println!();
}

/// Per-module cross-runtime table — filters to only the modules
/// where WAMR actually ran (i.e. where WAMR's mean is
/// non-trivial). Modules that WAMR skipped entirely wouldn't be
/// on WAMR's side of the map; modules where WAMR ran a tiny
/// fraction of the checks are still shown but flagged.
#[cfg(feature = "wamr")]
fn print_cross_runtime_module_summary(v48: &[RunTiming], wamr: &[RunTiming]) {
    println!();
    println!("=========================================================");
    println!("Per-module means — WAMR vs v48 (only modules WAMR ran)");
    println!(
        "{:<28}  {:>10}  {:>10}  {:>10}",
        "module", "v48 mean", "wamr mean", "delta%"
    );
    println!("{}", "-".repeat(64));

    let v48_means = aggregate_module_means(v48);
    let wamr_means = aggregate_module_means(wamr);

    // Only show modules where BOTH adapters spent time — filters
    // out entirely-skipped modules on the WAMR side. A "trivial"
    // WAMR timing (< 1ms) means WAMR ran the module but every
    // check inside skipped, so the number is measurement noise;
    // we still show it but mark those rows with `~` for
    // "meaningless comparison."
    let mut rows: Vec<(&'static str, Duration, Duration, f64, bool)> = wamr_means
        .iter()
        .filter_map(|(name, wamr_mean)| {
            v48_means.get(name).map(|v48_mean| {
                let delta_pct = if v48_mean.as_nanos() > 0 {
                    ((wamr_mean.as_nanos() as f64 - v48_mean.as_nanos() as f64)
                        / v48_mean.as_nanos() as f64)
                        * 100.0
                } else {
                    0.0
                };
                let trivial = *wamr_mean < Duration::from_millis(1);
                (*name, *v48_mean, *wamr_mean, delta_pct, trivial)
            })
        })
        .collect();
    // Sort by |delta_pct| desc (same convention as the LTS-vs-edge
    // table) so the biggest surprise is at the top.
    rows.sort_by(|a, b| {
        b.3.abs()
            .partial_cmp(&a.3.abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    for (name, v48_m, wamr_m, delta_pct, trivial) in rows {
        let sign = if delta_pct >= 0.0 { "+" } else { "" };
        let marker = if trivial {
            "~ "
        } else if delta_pct.abs() > 100.0 && v48_m > Duration::from_millis(10) {
            // WAMR being 2x+ slower (or faster!) on a substantive
            // module is worth calling out — the interpreter is
            // typically slower than wasmtime's JIT, but a huge
            // divergence in one specific module suggests something
            // pathological in the adapter or the check itself.
            "!!"
        } else {
            "  "
        };
        println!(
            "{marker} {:<25}  {:>10}  {:>10}  {:>9}",
            name,
            format_duration(v48_m),
            format_duration(wamr_m),
            format!("{sign}{:.1}%", delta_pct),
        );
    }
    println!();
    println!("~  marks modules where WAMR ran but every check skipped —");
    println!("   the WAMR timing is just per-check-skip overhead, not real work.");
    println!("!! marks substantive modules (>10ms v48 baseline) where WAMR");
    println!("   diverges >100% from wasmtime — usually expected (interpreter");
    println!("   vs JIT) but a huge outlier warrants a look.");
}

/// Roadmap §D2 Slice 1 — adapter-labeled cross-runtime summary.
/// Same shape as `print_cross_runtime_summary` (WAMR-hardcoded) but
/// accepts a name parameter so the same helper covers wamr-cm and
/// any future adapter without a per-adapter duplicate. Refactoring
/// the WAMR-specific helper to call this one is a follow-on; the
/// existing helper is left untouched for surface stability.
#[cfg(feature = "wamr-cm")]
fn print_cross_runtime_summary_named(
    adapter_label: &str,
    v48: &[Duration],
    other: &[Duration],
) {
    println!();
    println!("=========================================================");
    println!("Cross-runtime — wasmtime v48 vs {adapter_label}");
    println!(
        "{:<12}  {:>10}  {:>10}  {:>10}",
        "adapter", "min", "mean", "max"
    );
    println!("{}", "-".repeat(57));
    print_row("v48 (LTS)", v48);
    print_row(adapter_label, other);
    println!("{}", "-".repeat(57));
    println!(
        "NOTE: {adapter_label} is a partial-capability adapter — the conformance\n\
         suite Skip-counts differ from wasmtime v48/edge (no core-Wasm on\n\
         wamr-cm, no wasi:p2 pre-A1a, etc). Total-time comparison across\n\
         adapters is therefore only directionally meaningful; the per-module\n\
         table below only compares modules where {adapter_label} actually ran\n\
         checks."
    );
    println!();
}

/// Per-module cross-runtime table, adapter-labeled. Roadmap §D2 Slice 1
/// sibling of `print_cross_runtime_module_summary`.
#[cfg(feature = "wamr-cm")]
fn print_cross_runtime_module_summary_named(
    adapter_label: &str,
    v48: &[RunTiming],
    other: &[RunTiming],
) {
    println!();
    println!("=========================================================");
    println!(
        "Per-module means — {adapter_label} vs v48 (only modules {adapter_label} ran)"
    );
    println!(
        "{:<28}  {:>10}  {:>10}  {:>10}",
        "module", "v48 mean", format!("{adapter_label} mean"), "delta%"
    );
    println!("{}", "-".repeat(64));

    let v48_means = aggregate_module_means(v48);
    let other_means = aggregate_module_means(other);

    let mut rows: Vec<(&'static str, Duration, Duration, f64, bool)> = other_means
        .iter()
        .filter_map(|(name, other_mean)| {
            v48_means.get(name).map(|v48_mean| {
                let delta_pct = if v48_mean.as_nanos() > 0 {
                    ((other_mean.as_nanos() as f64 - v48_mean.as_nanos() as f64)
                        / v48_mean.as_nanos() as f64)
                        * 100.0
                } else {
                    0.0
                };
                let trivial = *other_mean < Duration::from_millis(1);
                (*name, *v48_mean, *other_mean, delta_pct, trivial)
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b.3.abs()
            .partial_cmp(&a.3.abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    for (name, v48_m, other_m, delta_pct, trivial) in rows {
        let sign = if delta_pct >= 0.0 { "+" } else { "" };
        let marker = if trivial {
            "~ "
        } else if delta_pct.abs() > 100.0 && v48_m > Duration::from_millis(10) {
            "!!"
        } else {
            "  "
        };
        println!(
            "{marker} {:<25}  {:>10}  {:>10}  {:>9}",
            name,
            format_duration(v48_m),
            format_duration(other_m),
            format!("{sign}{:.1}%", delta_pct),
        );
    }
    println!();
    println!(
        "~  marks modules where {adapter_label} ran but every check skipped —"
    );
    println!("   the timing is just per-check-skip overhead, not real work.");
    println!(
        "!! marks substantive modules (>10ms v48 baseline) where {adapter_label}"
    );
    println!("   diverges >100% from wasmtime — usually expected but worth a look.");
}

// ---------------------------------------------------------------------------
// Roadmap-post-second-adapter §D2 Slice 2 — workload timings
// ---------------------------------------------------------------------------

/// Run all three workloads on wasmtime v48 `runs` times, average
/// the per-workload wall-clocks, and return the aggregated timings.
///
/// Aggregation shape: `WorkloadTimings` here carries the mean per
/// workload rather than a single-run measurement. Slice 3 (report)
/// only reads the mean anyway; keeping raw samples around costs
/// memory and buys nothing.
async fn measure_workloads_v48(
    runs: usize,
) -> Result<WorkloadTimings, Box<dyn std::error::Error>> {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())?;
    aggregate_workload_runs(runs, &runtime).await
}

async fn measure_workloads_edge(
    runs: usize,
) -> Result<WorkloadTimings, Box<dyn std::error::Error>> {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default())?;
    aggregate_workload_runs(runs, &runtime).await
}

#[cfg(feature = "wamr")]
async fn measure_workloads_wamr(
    runs: usize,
) -> Result<WorkloadTimings, Box<dyn std::error::Error>> {
    let runtime = WamrRuntime::try_new()?;
    aggregate_workload_runs(runs, &runtime).await
}

#[cfg(feature = "wamr-cm")]
async fn measure_workloads_wamr_cm(
    runs: usize,
) -> Result<WorkloadTimings, Box<dyn std::error::Error>> {
    let runtime = WamrCmRuntime::try_new()?;
    aggregate_workload_runs(runs, &runtime).await
}

/// Common inner: run each workload `runs` times, average, tolerate
/// `CapabilityUnavailable` (records as `None` in the aggregate).
async fn aggregate_workload_runs<R: wasmos_runtime_api::Runtime>(
    runs: usize,
    runtime: &R,
) -> Result<WorkloadTimings, Box<dyn std::error::Error>> {
    let mut compute_samples: Vec<Duration> = Vec::with_capacity(runs);
    let mut marshal_samples: Vec<Duration> = Vec::with_capacity(runs);
    let mut startup_samples: Vec<Duration> = Vec::with_capacity(runs);
    let mut compute_cm_samples: Vec<Duration> = Vec::with_capacity(runs);
    let mut marshal_cm_samples: Vec<Duration> = Vec::with_capacity(runs);
    let mut startup_cm_samples: Vec<Duration> = Vec::with_capacity(runs);
    let mut any_compute_supported = false;
    let mut any_marshal_supported = false;
    let mut any_startup_supported = false;
    let mut any_compute_cm_supported = false;
    let mut any_marshal_cm_supported = false;
    let mut any_startup_cm_supported = false;
    for _ in 0..runs {
        let t = time_all_workloads(runtime).await?;
        if let Some(c) = t.compute {
            compute_samples.push(c.total);
            any_compute_supported = true;
        }
        if let Some(m) = t.marshal {
            marshal_samples.push(m.total);
            any_marshal_supported = true;
        }
        if let Some(s) = t.startup {
            startup_samples.push(s.total);
            any_startup_supported = true;
        }
        if let Some(c) = t.compute_cm {
            compute_cm_samples.push(c.total);
            any_compute_cm_supported = true;
        }
        if let Some(m) = t.marshal_cm {
            marshal_cm_samples.push(m.total);
            any_marshal_cm_supported = true;
        }
        if let Some(s) = t.startup_cm {
            startup_cm_samples.push(s.total);
            any_startup_cm_supported = true;
        }
    }
    Ok(WorkloadTimings {
        compute: any_compute_supported.then(|| workloads::WorkloadTiming {
            total: mean(&compute_samples),
        }),
        marshal: any_marshal_supported.then(|| workloads::WorkloadTiming {
            total: mean(&marshal_samples),
        }),
        startup: any_startup_supported.then(|| workloads::WorkloadTiming {
            total: mean(&startup_samples),
        }),
        compute_cm: any_compute_cm_supported.then(|| workloads::WorkloadTiming {
            total: mean(&compute_cm_samples),
        }),
        marshal_cm: any_marshal_cm_supported.then(|| workloads::WorkloadTiming {
            total: mean(&marshal_cm_samples),
        }),
        startup_cm: any_startup_cm_supported.then(|| workloads::WorkloadTiming {
            total: mean(&startup_cm_samples),
        }),
    })
}

/// Print the workload cross-adapter table (Slice 2 output).
///
/// One row per workload, one column per adapter. `n/a` in a cell
/// when the adapter returned `CapabilityUnavailable` for that
/// workload (typical for wamr-cm since it doesn't do core-Wasm).
/// A separate legend line under the table names what each
/// workload measures so a reader unfamiliar with the harness
/// doesn't have to open the source.
fn print_workload_summary(rows: &[(&str, WorkloadTimings)]) {
    println!("=========================================================");
    println!(
        "Workload timings (means across {} runs)",
        std::env::var("WASMOS_PERF_RUNS")
            .unwrap_or_else(|_| "5".to_string())
    );
    // Header: workload label + adapter columns
    print!("{:<12}", "workload");
    for (adapter, _) in rows {
        print!("  {:>13}", adapter);
    }
    println!();
    println!("{}", "-".repeat(12 + rows.len() * 15));
    for kind in WorkloadKind::ALL.iter().copied() {
        print!("{:<12}", kind.label());
        for (_, timings) in rows {
            match kind.pick(timings) {
                Some(t) => print!("  {:>13}", format_duration(t.total)),
                None => print!("  {:>13}", "n/a"),
            }
        }
        println!();
    }
    println!();
    println!("Legend:");
    for kind in WorkloadKind::ALL.iter().copied() {
        println!("  {:<9} — {}", kind.label(), kind.description());
    }
    println!();
    println!(
        "`n/a` in a cell = the adapter returned CapabilityUnavailable\n\
         for that workload (e.g. wamr-cm on core-Wasm workloads —\n\
         wamr-cm is Component-Model only)."
    );
    println!();
    print_workload_winners(rows);
}

/// Roadmap-post-second-adapter §D2 Slice 3 — print the winning
/// adapter per workload as a one-liner beneath the table. Winner
/// = smallest mean among adapters that ran the workload. Cells
/// with `None` are excluded.
///
/// The output also names the runner-up's delta% vs the winner so
/// a reader sees "how much" the winning choice is worth,
/// not just "who wins".
fn print_workload_winners(rows: &[(&str, WorkloadTimings)]) {
    println!("Winners (smallest mean per workload):");
    for kind in WorkloadKind::ALL.iter().copied() {
        let mut candidates: Vec<(&str, Duration)> = rows
            .iter()
            .filter_map(|(name, t)| kind.pick(t).map(|w| (*name, w.total)))
            .collect();
        if candidates.is_empty() {
            println!("  {:<9} — no adapter ran this workload", kind.label());
            continue;
        }
        candidates.sort_by_key(|&(_, d)| d);
        let (winner_name, winner_time) = candidates[0];
        let extra = if candidates.len() > 1 {
            let (runner_name, runner_time) = candidates[1];
            let delta_pct = if winner_time.as_nanos() > 0 {
                ((runner_time.as_nanos() as f64 - winner_time.as_nanos() as f64)
                    / winner_time.as_nanos() as f64)
                    * 100.0
            } else {
                0.0
            };
            format!(
                " ({} is {:+.1}% slower)",
                runner_name, delta_pct
            )
        } else {
            String::new()
        };
        println!(
            "  {:<9} — {} at {}{}",
            kind.label(),
            winner_name,
            format_duration(winner_time),
            extra,
        );
    }
    println!();
}
