//! M10 R1 microbench: aggregate `flags` throughput under both
//! adapter policies.
//!
//! Named `aggregate_record_generated` for continuity with the M10
//! R1 exit-criterion checklist even though the concrete fixture is
//! `09-flags-enum` — the naming pins the shape category (aggregate)
//! rather than the specific type. `06-record` cannot be used here
//! because its `translate(point) -> point` result spills to memory
//! (`[f32, f32]` > `MAX_FLAT_RESULTS = 1`), which the R1 eligibility
//! gate defers to R2. A flags-typed export is the smallest fixture
//! that (a) reaches the aggregate branch of the generator (Phase-1's
//! aggregate-gen work) and (b) still qualifies for the flat-form
//! adapter body.
//!
//! Compares:
//! - `AdapterPolicy::Disabled` — the pre-M10 interpreter-only path.
//! - `AdapterPolicy::AutoCompile` — the R1 path with generation +
//!   compilation enabled.
//!
//! Per-call latency stays interpreter-dominated in R1 (import wiring
//! for the target func is R2); the observability counters attest that
//! the generator was in fact exercised for this shape.

extern crate alloc;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::{AdapterPolicy, Runtime};

const CALLS_PER_TRIAL: usize = 30_000;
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

fn run_trial(policy: AdapterPolicy) -> (u128, usize, usize) {
    let bytes = std::fs::read(fixture_path("09-flags-enum")).expect("read 09-flags-enum");
    let component = parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    rt.set_adapter_policy(policy);
    let mut inst = rt.instantiate(Arc::new(component)).expect("instantiate");

    // The fixture's `set-perm` takes a single flags value packed into
    // one i32 slot. `ComponentValue::Flags` carries the labels that
    // are set; all three (`read`, `write`, `exec`) are lit here so
    // every bit position exercises the flat-passthrough path.
    let flags_arg = ComponentValue::Flags(alloc::vec![
        "read".to_string(),
        "write".to_string(),
        "exec".to_string(),
    ]);

    // Warm-up.
    for _ in 0..500 {
        let _ = inst
            .call_export(
                rt.engine_mut(),
                "set-perm",
                std::slice::from_ref(&flags_arg),
            )
            .expect("warmup");
    }

    let start = Instant::now();
    for _ in 0..CALLS_PER_TRIAL {
        let _ = inst
            .call_export(
                rt.engine_mut(),
                "set-perm",
                std::slice::from_ref(&flags_arg),
            )
            .expect("call");
    }
    let elapsed_ns = start.elapsed().as_nanos();

    (
        elapsed_ns,
        inst.adapter_available_call_count(),
        inst.adapter_generated_count(),
    )
}

fn bench_aggregate_record_generated() {
    println!("== aggregate 09-flags-enum set-perm(flags) ==");
    for policy in [AdapterPolicy::Disabled, AdapterPolicy::AutoCompile] {
        let mut totals: Vec<u128> = Vec::with_capacity(TRIALS);
        let mut last_available = 0usize;
        let mut last_generated = 0usize;
        for _ in 0..TRIALS {
            let (elapsed, available, generated) = run_trial(policy);
            totals.push(elapsed);
            last_available = available;
            last_generated = generated;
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
             adapter_generated_count={last_generated} \
             adapter_available_hits={last_available}"
        );
    }
}

fn main() {
    bench_aggregate_record_generated();
}
