//! M10 R3 (ADR-007) dispatch microbench.
//!
//! Compares three call-time policies across three signature shapes:
//!
//! - `interpreter` — [`AdapterPolicy::Disabled`]. No adapter, no
//!   plan; every call walks
//!   [`wasmcm_runtime::marshal::lower_flat_value`] / `lift_flat_value`
//!   recursively over the [`FuncType`]. Pre-M10 baseline.
//! - `r2_wire` — [`AdapterPolicy::AutoCompile`] with the R3 plan
//!   **disabled** via [`Runtime::set_marshal_plan_enabled(false)`].
//!   The compiled adapter is bound and dispatched (so
//!   `adapter_used_count` bumps) but the runtime's marshaller is
//!   still the recursive walker. Isolates the compiled-adapter wire's
//!   contribution from the plan's.
//! - `r3` — [`AdapterPolicy::AutoCompile`] with the plan enabled (the
//!   default). The plan short-circuits past the adapter frame for the
//!   R3 covered surface (see ADR-007 §Consequences), calling
//!   `core_func` directly. Per-call cost = plan-execute (~10ns) +
//!   engine.call(core_func).
//!
//! Shapes:
//!
//! - `scalar` — `01-scalar :: add(u32, u32) -> u32`.
//! - `aggregate` — `09-flags-enum :: set-perm(flags)`.
//! - `memory-mode` — `03-string-in :: log(msg: string)`. The
//!   memory-mode signature falls back to the interpreter under every
//!   policy — the plan refuses the shape and the generator refuses
//!   the shape. All three rows should read close to the `interpreter`
//!   baseline; the `r2_wire` / `r3` labels describe the *policy*, not
//!   the effective path.
//!
//! # Regression assertions
//!
//! Pinned inline (via the top-of-`bench_memory_mode` `assert_eq!`)
//! rather than in a separate `#[test]` so criterion catches leaks in
//! the eligibility gate on every bench run.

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

/// The three call-time policies the R3 bench measures.
#[derive(Copy, Clone, Debug)]
enum Policy {
    /// Interpreter path (no adapter, no plan).
    Interpreter,
    /// Adapter compiled and dispatched; plan disabled.
    R2Wire,
    /// Adapter compiled; plan enabled (adapter short-circuited for
    /// covered arms).
    R3,
}

impl Policy {
    const fn label(self) -> &'static str {
        match self {
            Self::Interpreter => "interpreter",
            Self::R2Wire => "r2_wire",
            Self::R3 => "r3",
        }
    }
}

/// Build a runtime instance for `fixture` under `policy`.
fn build(fixture: &str, policy: Policy) -> (Runtime<WasmtimeCoreEngine>, RuntimeInstance) {
    let bytes = std::fs::read(fixture_path(fixture))
        .unwrap_or_else(|e| panic!("read {fixture}: {e}"));
    let component = parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);
    match policy {
        Policy::Interpreter => {
            rt.set_adapter_policy(AdapterPolicy::Disabled);
        }
        Policy::R2Wire => {
            rt.set_adapter_policy(AdapterPolicy::AutoCompile);
            rt.set_marshal_plan_enabled(false);
        }
        Policy::R3 => {
            rt.set_adapter_policy(AdapterPolicy::AutoCompile);
            rt.set_marshal_plan_enabled(true);
        }
    }
    let inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate");
    (rt, inst)
}

const POLICIES: &[Policy] = &[Policy::Interpreter, Policy::R2Wire, Policy::R3];

// -----------------------------------------------------------------------------
// Scalar: add(u32, u32) -> u32
// -----------------------------------------------------------------------------

fn bench_scalar(c: &mut Criterion) {
    let mut group = c.benchmark_group("adapter_dispatch/scalar_add");
    for policy in POLICIES.iter().copied() {
        group.bench_function(policy.label(), |b| {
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
    for policy in POLICIES.iter().copied() {
        let flags_arg = flags_arg.clone();
        group.bench_function(policy.label(), |b| {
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
    // Pin the fallback contract before doing any timing: even under
    // AutoCompile + plan-enabled the memory-mode signature MUST NOT
    // engage a generated adapter. The plan builder refuses the shape
    // and the generator refuses the shape.
    let (_rt, inst) = build("03-string-in", Policy::R3);
    assert_eq!(
        inst.adapter_generated_count(),
        0,
        "memory-mode signature `log(msg: string)` MUST defer generation \
         at R3 — a non-zero count means the eligibility gate leaked and \
         the bench result would be misleading"
    );
    drop(inst);

    let mut group = c.benchmark_group("adapter_dispatch/memory_mode_log");
    for policy in POLICIES.iter().copied() {
        group.bench_function(policy.label(), |b| {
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
