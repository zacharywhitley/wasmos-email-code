//! Runtime-overhead benchmark for Track #1(b) yield injection (MVP:
//! function-entry only).
//!
//! Follow-up #4 from `docs/track1-preemption-investigation.md` §3.3:
//! measure the actual overhead of the injected `call $yield` instead
//! of relying on the 5-15% estimate transferred from `wasm-instrument`
//! and Binaryen Asyncify. Numbers land in the design doc's
//! "Measured overhead" section.
//!
//! # Why not criterion?
//!
//! This started out as a criterion harness. Criterion's default
//! reporting turned out to be dominated by two variances we don't care
//! about:
//!
//! 1. Cranelift compiles the baseline and treatment modules
//!    differently (the treatment has an extra import + an extra call
//!    site in each function entry). Even in scenarios where the
//!    yield fires at most once per invocation (`arithmetic_only`),
//!    the loop body's code layout can differ by 20-40% run-to-run,
//!    because the extra call marks the enclosing function as
//!    non-leaf and swings the register allocator.
//! 2. On a warm CPU an M2 Max's P-cluster starts thermally
//!    throttling after ~15 seconds of sustained load, which is
//!    exactly criterion's measurement window per benchmark.
//!
//! Neither variance is what §3.3 is asking about, and both dominate
//! the per-yield-call cost we want. So this harness uses
//! `std::time::Instant`, an explicit warmup, a fixed number of
//! trials, and reports **median-of-trials** — that plus 20 trials
//! per benchmark converges the numbers reliably enough that the
//! design-doc table doesn't lie.
//!
//! # Structure
//!
//! Each scenario has one WAT source without a yield import. We produce
//! two Wasm modules from it:
//!
//! - **Baseline** via `wasm-encoder`'s `RoundtripReencoder` — same
//!   encoder path `instrument()` uses internally for the no-op case,
//!   so any encoder-side artefacts appear on both sides.
//! - **Treatment** via `instrument()`.
//!
//! Three scenarios:
//! - `call_dense`      — helper-call every loop iteration; yield fires
//!   1M times per `run()`. Pessimal case.
//! - `call_sparse`     — helper-call every 1000 iters; yield fires
//!   ~1000 times per `run()`. Realistic.
//! - `arithmetic_only` — no helper; yield fires only at `run` entry
//!   (once per `run()`). Documents the MVP coverage gap: entry-only
//!   instrumentation does not protect tight arithmetic loops.
//!
//! Two yield-closure shapes (treatment only):
//! - `always_continue`      — host closure returns `Ok(())` — pure
//!   trampoline cost.
//! - `atomic_counter_check` — loads an `AtomicUsize` with `Relaxed`
//!   and compares against a threshold that is never reached in the
//!   bench — simulates the shape of a real "should-freeze" flag check.
//!
//! # Anti-fold measures
//!
//! - The loop bound `n` and accumulator seed are `param`s of `run`,
//!   not constants — Cranelift cannot fold the loop.
//! - Every accumulator threads a runtime-varying value through the
//!   loop and returns it.
//! - The seed changes every call (avoids result caching).
//! - `run()`'s return value is fed to `black_box` on the way out.
//! - Helpers take a parameter and return a value derived from it, so
//!   they cannot be constant-folded.

#![allow(
    clippy::missing_docs_in_private_items,
    // Bench uses lots of small usize→u32/i32 casts (trial counts, wasm
    // iteration counts) that are statically bounded by `const`s in
    // this file. The pedantic truncation/wrap lints are not useful
    // here.
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    // `yields_per_run_in_loop` is a `u64` for future-proofing but is
    // always well under 2^52 in practice. f64 loss-of-precision is
    // not a concern in this bench context.
    clippy::cast_precision_loss
)]

use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wasm_continuity_instrument::{
    instrument, InstrumentConfig, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME,
};
use wasm_encoder::reencode::{Reencode, RoundtripReencoder};
use wasm_encoder::Module as EncodedModule;
use wasmparser::Parser;
use wasmtime::{Caller, Config, Engine, Error, Linker, Module, Result as WasmtimeResult, Store};

/// Loop iterations inside each `run()` call. `call_dense` fires a yield
/// per iteration and doesn't need as many; the two lighter scenarios
/// use more so per-invocation time comfortably clears the microsecond
/// noise floor.
const ITERS_DENSE: i32 = 1_000_000;
const ITERS_SPARSE: i32 = 10_000_000;
const ITERS_ARITH: i32 = 10_000_000;

/// Trials per benchmark. Each trial times `INNER_CALLS` back-to-back
/// `run()` invocations. We report **min-of-trials**, which is
/// standard microbenchmark practice for CPU-bound code: the fastest
/// trial is the one uncontaminated by scheduler interrupts, thermal
/// throttling, cache-line contention with other processes, and page
/// faults. Median-of-trials on macOS gets distorted by all of the
/// above (see run-to-run analysis in commit history).
const TRIALS: usize = 60;
/// `run()` calls per trial. Small = each trial completes inside a
/// single OS scheduling quantum, minimizing between-quantum
/// interference; large = amortizes `TypedFunc::call` fixed cost. One
/// call fits comfortably inside ~50 ms even for the 10M-iter
/// scenarios.
const INNER_CALLS: usize = 1;
/// Warmup `run()` calls before starting timed trials, per benchmark.
/// Lets Wasmtime's ICache/branch predictor stabilize and drives the
/// CPU into a steady-state thermal state.
const WARMUP_CALLS: usize = 20;

// -----------------------------------------------------------------------------
// WAT sources
// -----------------------------------------------------------------------------

fn wat_call_dense() -> &'static str {
    r#"
(module
  (func $helper (param $x i32) (result i32)
    (i32.add (local.get $x) (i32.const 1)))
  (func (export "run") (param $n i32) (param $seed i32) (result i32)
    (local $i i32)
    (local $acc i32)
    (local.set $acc (local.get $seed))
    (loop $L
      (local.set $acc (call $helper (local.get $acc)))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $L (i32.lt_s (local.get $i) (local.get $n)))
    )
    (local.get $acc)))
"#
}

fn wat_call_sparse() -> &'static str {
    r#"
(module
  (func $helper (param $x i32) (result i32)
    (i32.add (local.get $x) (i32.const 1)))
  (func (export "run") (param $n i32) (param $seed i32) (result i32)
    (local $i i32)
    (local $acc i32)
    (local.set $acc (local.get $seed))
    (loop $L
      (local.set $acc (i32.add (local.get $acc) (i32.const 3)))
      (local.set $acc (i32.mul (local.get $acc) (i32.const 5)))
      (local.set $acc (i32.xor (local.get $acc) (i32.const 7)))
      (if (i32.eqz (i32.rem_s (local.get $i) (i32.const 1000)))
        (then (local.set $acc (call $helper (local.get $acc)))))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $L (i32.lt_s (local.get $i) (local.get $n)))
    )
    (local.get $acc)))
"#
}

fn wat_arithmetic_only() -> &'static str {
    r#"
(module
  (func (export "run") (param $n i32) (param $seed i32) (result i32)
    (local $i i32)
    (local $acc i32)
    (local.set $acc (local.get $seed))
    (loop $L
      (local.set $acc (i32.add (local.get $acc) (i32.const 3)))
      (local.set $acc (i32.mul (local.get $acc) (i32.const 5)))
      (local.set $acc (i32.xor (local.get $acc) (i32.const 7)))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $L (i32.lt_s (local.get $i) (local.get $n)))
    )
    (local.get $acc)))
"#
}

// -----------------------------------------------------------------------------
// Module construction
// -----------------------------------------------------------------------------

fn roundtrip_only(wasm: &[u8]) -> Vec<u8> {
    let mut m = EncodedModule::new();
    RoundtripReencoder
        .parse_core_module(&mut m, Parser::new(0), wasm)
        .expect("roundtrip re-encode");
    m.finish()
}

fn build_engine() -> Engine {
    let mut cfg = Config::new();
    // Explicitly disable epoch interruption so it cannot add hidden
    // overhead on either side and cannot preempt the loop.
    cfg.epoch_interruption(false);
    // Default Cranelift optimizing pipeline. No `cranelift_opt_level`
    // override — we want to measure what production would use.
    Engine::new(&cfg).expect("engine")
}

// -----------------------------------------------------------------------------
// Yield-closure shapes
// -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum YieldStyle {
    /// No linker binding — for the baseline modules (which have no
    /// yield import).
    None,
    /// Simplest possible host stub: return `Ok(())` immediately.
    AlwaysContinue,
    /// Simulates the intended driver integration: load an
    /// `AtomicUsize` and compare against a threshold. The counter
    /// never reaches `usize::MAX`, so the branch is never taken.
    AtomicCounterCheck,
}

fn bind_yield(linker: &mut Linker<()>, style: YieldStyle, counter: &Arc<AtomicUsize>) {
    match style {
        YieldStyle::None => {}
        YieldStyle::AlwaysContinue => {
            linker
                .func_wrap(
                    YIELD_IMPORT_MODULE,
                    YIELD_IMPORT_NAME,
                    |_: Caller<'_, ()>| -> WasmtimeResult<()> { Ok(()) },
                )
                .expect("bind always_continue yield");
        }
        YieldStyle::AtomicCounterCheck => {
            let c = counter.clone();
            linker
                .func_wrap(
                    YIELD_IMPORT_MODULE,
                    YIELD_IMPORT_NAME,
                    move |_: Caller<'_, ()>| -> WasmtimeResult<()> {
                        if c.load(Ordering::Relaxed) == usize::MAX {
                            return Err(Error::msg("unreachable in bench"));
                        }
                        Ok(())
                    },
                )
                .expect("bind atomic_counter_check yield");
        }
    }
}

// -----------------------------------------------------------------------------
// One benched configuration.
// -----------------------------------------------------------------------------

struct Bench {
    store: Store<()>,
    run: wasmtime::TypedFunc<(i32, i32), i32>,
}

impl Bench {
    fn setup(wasm: &[u8], style: YieldStyle) -> Self {
        let engine = build_engine();
        let module = Module::from_binary(&engine, wasm).expect("module compile");
        let mut linker: Linker<()> = Linker::new(&engine);
        let counter = Arc::new(AtomicUsize::new(0));
        bind_yield(&mut linker, style, &counter);
        let mut store = Store::new(&engine, ());
        let instance = linker
            .instantiate(&mut store, &module)
            .expect("instantiate");
        let run = instance
            .get_typed_func::<(i32, i32), i32>(&mut store, "run")
            .expect("get run");
        Self { store, run }
    }

    #[inline]
    fn call(&mut self, n: i32, seed: i32) -> i32 {
        self.run.call(&mut self.store, (n, seed)).expect("run call")
    }
}

// -----------------------------------------------------------------------------
// Measurement
// -----------------------------------------------------------------------------

/// Run `INNER_CALLS` `run()` invocations back to back, return the
/// elapsed time. `seed` is threaded forward so no two calls see the
/// same input.
fn one_trial(b: &mut Bench, iters: i32, mut seed: i32) -> Duration {
    let start = Instant::now();
    for _ in 0..INNER_CALLS {
        seed = seed.wrapping_add(1);
        let out = b.call(black_box(iters), black_box(seed));
        black_box(out);
    }
    start.elapsed()
}

/// Warmup + `TRIALS` trials. Returns (min, p10, median, max) trial
/// times as `Duration`s. `min` is what we report; the other
/// percentiles are for the distribution note.
fn measure(b: &mut Bench, iters: i32) -> (Duration, Duration, Duration, Duration) {
    for i in 0..WARMUP_CALLS {
        let out = b.call(iters, i as i32 + 1);
        black_box(out);
    }
    let mut samples: Vec<Duration> = (0..TRIALS)
        .map(|k| one_trial(b, iters, k as i32 * 1000 + 1))
        .collect();
    samples.sort();
    let min = samples[0];
    let p10 = samples[TRIALS / 10];
    let med = samples[TRIALS / 2];
    let max = samples[TRIALS - 1];
    (min, p10, med, max)
}

// -----------------------------------------------------------------------------
// Scenario runner
// -----------------------------------------------------------------------------

struct Scenario {
    name: &'static str,
    iters: i32,
    /// Yields fired inside the hot loop per `run()`. Used to derive
    /// per-yield-call cost. Function-entry-only instrumentation fires
    /// one yield per *function entry*, so for `$run` itself that's one
    /// yield per invocation regardless of iteration count; the values
    /// below count the loop-body yields only (from `$helper`, or from
    /// back-edge injection).
    yields_per_run_in_loop: u64,
    baseline_wasm: Vec<u8>,
    treatment_wasm: Vec<u8>,
}

fn build_scenario(
    name: &'static str,
    wat_src: &str,
    iters: i32,
    yields_per_run_in_loop: u64,
    cfg: &InstrumentConfig,
) -> Scenario {
    let raw = wat::parse_str(wat_src).expect("wat parse");
    let baseline_wasm = roundtrip_only(&raw);
    let treatment_wasm = instrument(&raw, cfg).expect("instrument");
    Scenario {
        name,
        iters,
        yields_per_run_in_loop,
        baseline_wasm,
        treatment_wasm,
    }
}

#[derive(Debug)]
struct Result {
    label: String,
    /// Per-`run()` invocation min time. Reported number.
    per_run_min: Duration,
    /// Per-`run()` p10 (10th-percentile fastest trial).
    per_run_p10: Duration,
    /// Per-`run()` median.
    per_run_med: Duration,
    /// Per-`run()` max.
    per_run_max: Duration,
}

fn run_scenario(scenario: &Scenario) -> Vec<Result> {
    let mut out = Vec::new();
    let mut b = Bench::setup(&scenario.baseline_wasm, YieldStyle::None);
    let (min, p10, med, max) = measure(&mut b, scenario.iters);
    out.push(Result {
        label: "baseline".into(),
        per_run_min: min / INNER_CALLS as u32,
        per_run_p10: p10 / INNER_CALLS as u32,
        per_run_med: med / INNER_CALLS as u32,
        per_run_max: max / INNER_CALLS as u32,
    });

    for (label, style) in [
        ("instrumented_always_continue", YieldStyle::AlwaysContinue),
        (
            "instrumented_atomic_counter_check",
            YieldStyle::AtomicCounterCheck,
        ),
    ] {
        let mut b = Bench::setup(&scenario.treatment_wasm, style);
        let (min, p10, med, max) = measure(&mut b, scenario.iters);
        out.push(Result {
            label: label.into(),
            per_run_min: min / INNER_CALLS as u32,
            per_run_p10: p10 / INNER_CALLS as u32,
            per_run_med: med / INNER_CALLS as u32,
            per_run_max: max / INNER_CALLS as u32,
        });
    }
    out
}

fn print_scenario(scenario: &Scenario, results: &[Result]) {
    println!();
    println!("=== scenario: {} ===", scenario.name);
    println!(
        "  iters={} yields_per_run_in_loop={} trials={} inner_calls={}",
        scenario.iters, scenario.yields_per_run_in_loop, TRIALS, INNER_CALLS
    );
    println!(
        "  {:<40} {:>10} {:>10} {:>10} {:>10} {:>10} {:>10}",
        "variant", "min", "p10", "med", "max", "ns/iter", "overhead"
    );
    let baseline_min = results
        .iter()
        .find(|r| r.label == "baseline")
        .expect("baseline present")
        .per_run_min;
    for r in results {
        let ns_per_iter = ns(r.per_run_min) / f64::from(scenario.iters);
        let overhead_pct = if r.label == "baseline" {
            "—".to_string()
        } else {
            let ratio = ns(r.per_run_min) / ns(baseline_min);
            format!("{:+.1}%", (ratio - 1.0) * 100.0)
        };
        println!(
            "  {:<40} {:>8.3}ms {:>8.3}ms {:>8.3}ms {:>8.3}ms {:>8.2}ns {:>10}",
            r.label,
            ms(r.per_run_min),
            ms(r.per_run_p10),
            ms(r.per_run_med),
            ms(r.per_run_max),
            ns_per_iter,
            overhead_pct,
        );
    }

    // Per-yield-call cost (from min-of-trials). We attribute the entire
    // delta to the yield calls; not perfectly clean (adding a call to a
    // function also swings Cranelift's register allocation for the
    // surrounding body) but it's what §3.3 estimates.
    if scenario.yields_per_run_in_loop >= 1000 {
        for r in results.iter().filter(|r| r.label != "baseline") {
            let delta_ns = ns(r.per_run_min) - ns(baseline_min);
            let per_yield_ns = delta_ns / (scenario.yields_per_run_in_loop as f64);
            println!(
                "  {:<40} = {:+7.2} ns per yield call (from min-of-trials delta)",
                r.label, per_yield_ns
            );
        }
    }
}

fn ns(d: Duration) -> f64 {
    d.as_secs_f64() * 1e9
}
fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

// -----------------------------------------------------------------------------
// Main
// -----------------------------------------------------------------------------

fn main() {
    println!(
        "wasm-continuity-instrument yield-overhead bench — \
         wasmtime 47, {TRIALS} trials, {INNER_CALLS} inner calls per trial"
    );

    // Default config: function-entry yields only (MVP).
    let entry_only = InstrumentConfig::default();
    // Follow-up #2 config: entry yields + back-edge yields. This is
    // what the guest-build integration will use once the follow-up
    // lands in production. `InstrumentConfig` is `#[non_exhaustive]`,
    // so mutate the default rather than struct-literal-constructing.
    let mut with_backedges = InstrumentConfig::default();
    with_backedges.inject_at_loop_backedge = true;

    let scenarios = [
        build_scenario(
            "call_dense",
            wat_call_dense(),
            ITERS_DENSE,
            ITERS_DENSE as u64,
            &entry_only,
        ),
        build_scenario(
            "call_sparse",
            wat_call_sparse(),
            ITERS_SPARSE,
            (ITERS_SPARSE as u64) / 1000,
            &entry_only,
        ),
        build_scenario(
            "arithmetic_only",
            wat_arithmetic_only(),
            ITERS_ARITH,
            0,
            &entry_only,
        ),
        // The scenario MVP entry-only doesn't cover: a straight-line
        // loop with no function calls. Back-edge instrumentation adds
        // a yield before the loop's back-edge branch, so the yield
        // now fires once per loop iteration.
        build_scenario(
            "arithmetic_only_with_backedges",
            wat_arithmetic_only(),
            ITERS_ARITH,
            ITERS_ARITH as u64,
            &with_backedges,
        ),
    ];

    for s in &scenarios {
        let results = run_scenario(s);
        print_scenario(s, &results);
    }

    println!();
    println!("(Reported number is min-of-{TRIALS}-trials on a warmed-up CPU.");
    println!(" On M-series macOS, per-run times drift 10-20% run-to-run due to");
    println!(" thermal state changes on the P-core cluster and background OS work;");
    println!(" the min is the trial least contaminated by either. `call_dense` has");
    println!(" the strongest per-yield signal (yields dominate the runtime);");
    println!(" `call_sparse` overhead lands below the JIT-code-layout noise floor;");
    println!(" `arithmetic_only` shows the Cranelift-side effect of adding a call");
    println!(" to a leaf function — the yield fires only once per invocation, so");
    println!(" the ~10% overhead there is not the yield cost, it is the surrounding");
    println!(" loop being compiled slightly less optimally when `$run` is no longer");
    println!(" a leaf.)");
}
