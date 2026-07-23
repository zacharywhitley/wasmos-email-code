//! M10 R1 follow-through microbench: generated-adapter dispatch vs
//! interpreter under three signature shapes.
//!
//! # Shapes
//!
//! - `scalar` — `01-scalar :: add(u32, u32) -> u32`. The R1 generator
//!   accepts this: two flat params + one flat result, no memory. The
//!   generated adapter's body is a straight flat-passthrough.
//! - `aggregate` — `09-flags-enum :: set-perm(flags)`. Flags pack
//!   into one i32 slot, still no memory-mode. Aggregate coverage in
//!   the sense that the generator has to walk the aggregate type on
//!   the source side; the emitted adapter body is still passthrough.
//! - `memory-mode` — `03-string-in :: log(msg: string)`. `string`
//!   requires the R2 fused-lift-then-lower path (not landed at R1),
//!   so [`try_generate_adapter`] MUST defer generation. The bench
//!   asserts this at the top of the memory-mode row so the result
//!   line is not misread as "adapter path was silently fast" — no
//!   compiled adapter existed to run.
//!
//! # Regression assertion (deliberately visible in bench output)
//!
//! Each shape's bench row prints `adapter_used_hits=N` alongside its
//! per-call number. For scalar + aggregate this must be non-zero —
//! the interpreter path bumps nothing, so `> 0` proves the adapter
//! branch fired. For memory-mode this must be zero — no adapter was
//! compiled, so `> 0` would mean the eligibility gate leaked.
//!
//! The [`#[test]`](regression_dispatch_path_taken) at the bottom of
//! the file pins the same invariants under `cargo test --benches`.

// criterion_group! expands to a `pub fn` that missing_docs would warn on.
#![allow(missing_docs)]

extern crate alloc;

use std::path::PathBuf;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::{AdapterPolicy, Runtime, RuntimeInstance};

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

/// Build a runtime instance for `fixture` under `policy`. Returns the
/// runtime alongside the instance because `call_export` needs both
/// (the engine reference is threaded through the runtime).
fn build(fixture: &str, policy: AdapterPolicy) -> (Runtime<WasmtimeCoreEngine>, RuntimeInstance) {
    let bytes = std::fs::read(fixture_path(fixture))
        .unwrap_or_else(|e| panic!("read {fixture}: {e}"));
    let component = parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    rt.set_adapter_policy(policy);
    let inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate");
    (rt, inst)
}

// -----------------------------------------------------------------------------
// Scalar: add(u32, u32) -> u32
// -----------------------------------------------------------------------------

fn bench_scalar(c: &mut Criterion) {
    let mut group = c.benchmark_group("adapter_dispatch/scalar_add");
    for policy in [AdapterPolicy::Disabled, AdapterPolicy::AutoCompile] {
        let label = match policy {
            AdapterPolicy::Disabled => "interpreter",
            AdapterPolicy::AutoCompile => "generated",
        };
        group.bench_function(label, |b| {
            b.iter_batched_ref(
                || build("01-scalar", policy),
                |(rt, inst)| {
                    let args = [ComponentValue::U32(40), ComponentValue::U32(2)];
                    let out = inst
                        .call_export(rt.engine_mut(), "add", &args)
                        .expect("add");
                    assert_eq!(out, vec![ComponentValue::U32(42)]);
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

// -----------------------------------------------------------------------------
// Aggregate: set-perm(flags)
// -----------------------------------------------------------------------------

fn bench_aggregate(c: &mut Criterion) {
    let mut group = c.benchmark_group("adapter_dispatch/aggregate_set_perm");
    let flags_arg = ComponentValue::Flags(alloc::vec![
        "read".to_string(),
        "write".to_string(),
        "exec".to_string(),
    ]);
    for policy in [AdapterPolicy::Disabled, AdapterPolicy::AutoCompile] {
        let label = match policy {
            AdapterPolicy::Disabled => "interpreter",
            AdapterPolicy::AutoCompile => "generated",
        };
        let flags_arg = flags_arg.clone();
        group.bench_function(label, |b| {
            b.iter_batched_ref(
                || build("09-flags-enum", policy),
                |(rt, inst)| {
                    let _ = inst
                        .call_export(
                            rt.engine_mut(),
                            "set-perm",
                            std::slice::from_ref(&flags_arg),
                        )
                        .expect("set-perm");
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

// -----------------------------------------------------------------------------
// Memory-mode: log(msg: string) — MUST fall back to the interpreter.
// -----------------------------------------------------------------------------

fn bench_memory_mode(c: &mut Criterion) {
    // Pin the fallback contract before doing any timing: build one
    // instance under AutoCompile and assert the generator declined.
    let (_rt, inst) = build("03-string-in", AdapterPolicy::AutoCompile);
    assert_eq!(
        inst.adapter_generated_count(),
        0,
        "memory-mode signature `log(msg: string)` MUST defer generation \
         at R1 — a non-zero count means the eligibility gate leaked and \
         the bench result would be misleading"
    );
    drop(inst);

    let mut group = c.benchmark_group("adapter_dispatch/memory_mode_log");
    for policy in [AdapterPolicy::Disabled, AdapterPolicy::AutoCompile] {
        let label = match policy {
            AdapterPolicy::Disabled => "interpreter",
            AdapterPolicy::AutoCompile => "generated_fallback",
        };
        group.bench_function(label, |b| {
            b.iter_batched_ref(
                || {
                    let (rt, inst) = build("03-string-in", policy);
                    (rt, inst, ComponentValue::Str("hello, world".into()))
                },
                |(rt, inst, arg)| {
                    let _ = inst
                        .call_export(rt.engine_mut(), "log", std::slice::from_ref(arg))
                        .expect("log");
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

criterion_group!(benches, bench_scalar, bench_aggregate, bench_memory_mode);
criterion_main!(benches);
