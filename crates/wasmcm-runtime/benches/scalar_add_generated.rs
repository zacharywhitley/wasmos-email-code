//! M10 R1 microbench: scalar `add(u32, u32) -> u32` throughput
//! under both adapter policies.
//!
//! Compares:
//! - `AdapterPolicy::Disabled` — the pre-M10 interpreter-only path.
//! - `AdapterPolicy::AutoCompile` — the R1 path, which generates +
//!   compiles a canon-lift adapter at bind time and (in a later
//!   round) will invoke it at call time. Today the call still routes
//!   through the interpreter, so the observed per-call latency is
//!   effectively identical; the delta shows up as a per-instance
//!   compile cost paid once at [`Runtime::instantiate`].
//!
//! Emits a compact one-line-per-policy summary to stdout so a manual
//! comparison run (or a `bench-vs-main` script) can diff two commits'
//! output without setting up criterion. Not a stability benchmark:
//! numbers are wall-clock and vary run-to-run, so the harness prints
//! both an aggregate mean and per-run min/max.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::{AdapterPolicy, Runtime};

const CALLS_PER_TRIAL: usize = 50_000;
const TRIALS: usize = 5;

fn fixture_path(name: &str) -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .join("tests")
        .join("fixtures")
        .join(name)
        .join("component.wasm")
}

fn run_trial(policy: AdapterPolicy) -> (u128, usize) {
    let bytes = std::fs::read(fixture_path("01-scalar")).expect("read 01-scalar");
    let component = parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    rt.set_adapter_policy(policy);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate");

    // Steady-state warm-up: a few calls to prime any lazy state in
    // the underlying engine before the timing loop.
    for _ in 0..1_000 {
        let _ = inst
            .call_export(
                rt.engine_mut(),
                "add",
                &[ComponentValue::U32(1), ComponentValue::U32(2)],
            )
            .expect("warmup");
    }

    let start = Instant::now();
    for i in 0..CALLS_PER_TRIAL {
        #[allow(clippy::cast_possible_truncation)]
        let a = ComponentValue::U32(i as u32);
        #[allow(clippy::cast_possible_truncation)]
        let b = ComponentValue::U32((i as u32).wrapping_mul(3));
        let _ = inst
            .call_export(rt.engine_mut(), "add", &[a, b])
            .expect("call");
    }
    let elapsed_ns = start.elapsed().as_nanos();

    let available = inst.adapter_available_call_count();
    (elapsed_ns, available)
}

fn bench_scalar_add_generated() {
    println!("== scalar add(u32, u32) -> u32 ==");
    for policy in [AdapterPolicy::Disabled, AdapterPolicy::AutoCompile] {
        let mut totals: Vec<u128> = Vec::with_capacity(TRIALS);
        let mut last_available = 0usize;
        for _ in 0..TRIALS {
            let (elapsed, available) = run_trial(policy);
            totals.push(elapsed);
            last_available = available;
        }
        totals.sort_unstable();
        let min = totals[0];
        let max = totals[TRIALS - 1];
        let sum: u128 = totals.iter().sum();
        let mean = sum / TRIALS as u128;
        #[allow(clippy::cast_precision_loss)]
        let per_call_ns = mean as f64 / CALLS_PER_TRIAL as f64;
        println!(
            "  policy={policy:?} trials={TRIALS} calls_per_trial={CALLS_PER_TRIAL} \
             mean_ns={mean} min_ns={min} max_ns={max} per_call_ns={per_call_ns:.1} \
             adapter_available_hits={last_available}"
        );
    }
}

fn main() {
    bench_scalar_add_generated();
}
