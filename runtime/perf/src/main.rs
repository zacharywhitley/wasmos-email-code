//! Cross-adapter perf harness for the wasmos-runtime abstraction.
//!
//! Runs `wasmos_runtime_conformance::run_conformance` through each
//! adapter (LTS wasmtime v48 + edge) N times, measures wall-clock
//! per run via `std::time::Instant`, prints a comparison table
//! with mean / min / max per adapter and the LTS-vs-edge delta.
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
//! either adapter's instance/import machinery.
//!
//! ## Motivating context
//!
//! Phase 6.9 tvm-wasm recon flagged a potential
//! `CoreImports` vtable-vs-monomorphised perf concern on
//! `raw_linker.rs`'s 104 `func_wrap` closures. This harness lands
//! the measurement machinery for that class of question — if the
//! tvm-wasm migration surfaces a >10% regression, the numbers
//! come from here.

use std::time::{Duration, Instant};

use wasmos_runtime_api::RuntimeConfig;
use wasmos_runtime_conformance::run_conformance;
use wasmos_runtime_wasmtime_edge::WasmtimeEdgeRuntime;
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// How many times to run the suite per adapter. 5 is enough for a
/// stable mean without making the CLI feel slow; override via env
/// (`WASMOS_PERF_RUNS=20`) for finer-grained numbers.
fn runs_from_env() -> usize {
    std::env::var("WASMOS_PERF_RUNS").ok().and_then(|s| s.parse().ok()).unwrap_or(5)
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
    println!(" done");
    println!();

    let v48_times = measure_adapter("wasmtime v48 (LTS)", runs, time_v48_suite).await?;
    let edge_times = measure_adapter("wasmtime edge",       runs, time_edge_suite).await?;

    print_summary(&v48_times, &edge_times);
    Ok(())
}

/// Run one adapter's suite N times, collecting per-run durations.
/// The `run_one` fn closes over the adapter type since the two
/// `WasmtimeXRuntime` types don't share a trait bound the way
/// tokio-friendly generics do.
async fn measure_adapter<F, Fut>(
    label: &str,
    runs: usize,
    run_one: F,
) -> Result<Vec<Duration>, Box<dyn std::error::Error>>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<Duration, Box<dyn std::error::Error>>>,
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

async fn time_v48_suite() -> Result<Duration, Box<dyn std::error::Error>> {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())?;
    let start = Instant::now();
    let report = run_conformance(&runtime).await;
    let elapsed = start.elapsed();
    // Fail fast if the suite itself regresses — a perf number for a
    // broken suite is meaningless.
    assert!(
        report.all_passed(),
        "v48 conformance suite has failures — fix those first ({} failed / {} skipped)",
        report.failed_count(),
        report.skipped_count(),
    );
    Ok(elapsed)
}

async fn time_edge_suite() -> Result<Duration, Box<dyn std::error::Error>> {
    let runtime = WasmtimeEdgeRuntime::new(RuntimeConfig::default())?;
    let start = Instant::now();
    let report = run_conformance(&runtime).await;
    let elapsed = start.elapsed();
    assert!(
        report.all_passed(),
        "edge conformance suite has failures — fix those first ({} failed / {} skipped)",
        report.failed_count(),
        report.skipped_count(),
    );
    Ok(elapsed)
}

/// Emit a two-column table with min/mean/max per adapter + the
/// LTS-vs-edge delta. Formatting matches what a maintainer wants
/// to glance at during a PR review.
fn print_summary(v48: &[Duration], edge: &[Duration]) {
    println!();
    println!("=========================================================");
    println!("{:<12}  {:>10}  {:>10}  {:>10}", "adapter", "min", "mean", "max");
    println!("{}", "-".repeat(57));
    print_row("v48 (LTS)", v48);
    print_row("edge",       edge);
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
        format!("{sign}{}", format_duration(Duration::from_nanos(delta_ns.unsigned_abs() as u64))),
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
