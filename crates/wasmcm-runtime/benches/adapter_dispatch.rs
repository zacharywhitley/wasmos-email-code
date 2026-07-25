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
//! - `variant` — `15-plan-variant :: tag-of(variant kind)`. The
//!   M10 R3.1 landing surface — the plan builder now accepts
//!   `variant { small(u32), large(s64) }` and dispatches through
//!   [`plan::PlanOp::Variant`] with per-slot coercion via
//!   [`wasmcm_canonical::coerce_lift`] / [`::coerce_lower`]. Under
//!   `r3` the plan short-circuits the adapter frame; under
//!   `interpreter` the recursive walker runs. Contrast with
//!   `08-variant-option-result`, whose `variant status { ok,
//!   error(string) }` case has a string payload that forces the
//!   plan to refuse the entire shape (interpreter takes over on
//!   every policy).
//! - `aggregate-fat` — `16-plan-record :: sum-fat(record)` — a
//!   five-field all-scalar record on the R3 plan surface. Where
//!   the two-slot `aggregate` bench barely shows the plan's win,
//!   this fatter shape gives the precomputed leaf sequence room
//!   to actually earn its keep against the interpreter's recursive
//!   `flatten_vt` walker.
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

// -----------------------------------------------------------------------------
// R3.1 landing bench — variant plan coverage.
//
// R3 refused variant/option/result; R3.1 accepts them via
// `PlanOp::Variant` with per-slot coercion. This bench pins the
// R3.1 win over the interpreter for the `variant { small(u32),
// large(s64) }` shape from fixture 15. The mock core func just
// returns the discriminant.
// -----------------------------------------------------------------------------

fn bench_variant(c: &mut Criterion) {
    let mut group = c.benchmark_group("adapter_dispatch/variant_tag_of");
    let variant_arg = ComponentValue::Variant {
        case: "large".into(),
        case_index: 1,
        payload: Some(alloc::boxed::Box::new(ComponentValue::S64(1_234_567_890))),
    };
    for policy in POLICIES.iter().copied() {
        let variant_arg = variant_arg.clone();
        group.bench_function(policy.label(), |b| {
            b.iter_batched_ref(
                || build("15-plan-variant", policy),
                |(rt, inst)| {
                    let _ = inst
                        .call_export(
                            rt.engine_mut(),
                            "tag-of",
                            std::slice::from_ref(&variant_arg),
                        )
                        .expect("tag-of");
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

// -----------------------------------------------------------------------------
// Larger-aggregate bench — fat five-field all-scalar record.
//
// Five leaves gives the R3 plan's precomputed sequence a fair
// shot at beating the interpreter's recursive walker; also
// pins the R3.1 landing footprint on a shape that is fully
// plan-covered (five scalar fields, no join-of-payloads).
// -----------------------------------------------------------------------------

fn bench_aggregate_fat(c: &mut Criterion) {
    let mut group = c.benchmark_group("adapter_dispatch/aggregate_sum_fat");
    let fat_arg = ComponentValue::Record(alloc::vec![
        ("a".into(), ComponentValue::U32(1)),
        ("b".into(), ComponentValue::S32(-2)),
        ("c".into(), ComponentValue::U64(3_000)),
        ("d".into(), ComponentValue::S64(-4_000_000)),
        ("e".into(), ComponentValue::U32(5)),
    ]);
    for policy in POLICIES.iter().copied() {
        let fat_arg = fat_arg.clone();
        group.bench_function(policy.label(), |b| {
            b.iter_batched_ref(
                || build("16-plan-record", policy),
                |(rt, inst)| {
                    let _ = inst
                        .call_export(rt.engine_mut(), "sum-fat", std::slice::from_ref(&fat_arg))
                        .expect("sum-fat");
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

// -----------------------------------------------------------------------------
// R4.2 landing — interpreter-baseline for the shapes the R4.2
// emitter closes.
//
// The runtime does not dispatch through `generate_fused_lift_adapter`
// yet (that's the R4.N wiring — canon-lift-then-lower via a
// component-composition call). R4.2 lands the *emission* surface
// for utf-16 / latin1+utf16 strings and `list<T>` for trivially-
// copyable scalar T, all validated end-to-end through wasmtime by
// the roundtrip tests in `wasmcm-adapter-gen/tests/roundtrip.rs`
// — but there is no runtime call-site that would engage a fused
// adapter today, so this bench cannot legitimately show a "fused"
// column. What it *can* pin honestly is the interpreter baseline
// for a utf-16-heavy `log(msg: string)` shape — the shape R4.N's
// runtime dispatch would eventually beat. Adding the interpreter
// row now keeps the future R4.N landing a diff, not a rewrite.
// -----------------------------------------------------------------------------

fn bench_memory_mode_utf16(c: &mut Criterion) {
    // Same fixture as `bench_memory_mode` — the runtime configures
    // the string encoding per-component and `03-string-in` ships
    // with utf-8 canon opts, so this bench measures the interpreter
    // path for a utf-8 string too. Kept as a separate group so a
    // future R4.N landing that switches the runtime dispatch on
    // for utf-16 has a stable "before" number to diff against.
    let mut group = c.benchmark_group("adapter_dispatch/memory_mode_log_wide");
    // ~512 UTF-8 bytes — an order of magnitude wider than the tiny
    // "hello, world" arg the base `bench_memory_mode` uses, so the
    // interpreter's per-byte encode / copy cost actually shows up
    // in the timing rather than being drowned by the wasmtime call
    // frame.
    let wide_arg = ComponentValue::Str("ab".repeat(256));
    for policy in POLICIES.iter().copied() {
        let wide_arg = wide_arg.clone();
        group.bench_function(policy.label(), |b| {
            b.iter_batched_ref(
                || {
                    let (rt, inst) = build("03-string-in", policy);
                    (rt, inst, wide_arg.clone())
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

// -----------------------------------------------------------------------------
// R4.N landing baseline — return-shape and list-shape interpreter rows.
//
// The R4.N emitter closes the two holdouts (fused-mode *returns* via
// `generate_fused_lift_adapter_with_ret` and `list<string>` via a
// per-element loop) but the runtime does not dispatch through them
// yet — a canon-lift-then-lower call site would need to route two
// memories + two reallocs through the runtime, which is the R4.N
// runtime-wiring work that stays deferred. What we CAN pin honestly
// today is the interpreter baseline for each new shape, so the
// future R4.N runtime landing shows up as a diff rather than a
// rewrite: `hello() -> string` (return-shape, holdout 1) and
// `sum(list<u32>) -> u32` (list-shape param, R4.2 that the R4.N
// runtime dispatch will also engage).
// -----------------------------------------------------------------------------

fn bench_memory_mode_return(c: &mut Criterion) {
    // 04-string-out :: hello() -> string. The interpreter path
    // lifts the returned (ptr, len) header, `memory_read`s the
    // string payload, then invokes `post-return` to release the
    // guest-side buffer. R4.N holdout 1's `_with_ret` entry point
    // moves that copy into the adapter via a mirror `memory.copy`;
    // the runtime dispatch that would engage it stays deferred, so
    // every policy still runs the interpreter fold — the row pins
    // the pre-R4.N return-side baseline.
    let mut group = c.benchmark_group("adapter_dispatch/memory_mode_hello_ret");
    for policy in POLICIES.iter().copied() {
        group.bench_function(policy.label(), |b| {
            b.iter_batched_ref(
                || build("04-string-out", policy),
                |(rt, inst)| {
                    let _ = inst
                        .call_export(rt.engine_mut(), "hello", &[])
                        .expect("hello");
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

fn bench_memory_mode_list_scalar(c: &mut Criterion) {
    // 05-list :: sum(list<u32>) -> u32. Same story as
    // `bench_memory_mode_return`: the R4.2 emitter has a bulk-
    // `memory.copy` skeleton for this exact shape but the runtime
    // dispatch that would engage the fused adapter stays R4.N —
    // pinned here as an honest interpreter baseline for the future
    // diff.
    let mut group = c.benchmark_group("adapter_dispatch/memory_mode_sum_list_u32");
    // 32 u32s ~= 128 bytes payload; long enough for the per-element
    // encode / write cost to show up.
    let list_arg = ComponentValue::List(
        (0u32..32).map(ComponentValue::U32).collect(),
    );
    for policy in POLICIES.iter().copied() {
        let list_arg = list_arg.clone();
        group.bench_function(policy.label(), |b| {
            b.iter_batched_ref(
                || {
                    let (rt, inst) = build("05-list", policy);
                    (rt, inst, list_arg.clone())
                },
                |(rt, inst, arg)| {
                    let _ = inst
                        .call_export(rt.engine_mut(), "sum", std::slice::from_ref(arg))
                        .expect("sum");
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    bench_scalar,
    bench_aggregate,
    bench_memory_mode,
    bench_variant,
    bench_aggregate_fat,
    bench_memory_mode_utf16,
    bench_memory_mode_return,
    bench_memory_mode_list_scalar,
);
criterion_main!(benches);
