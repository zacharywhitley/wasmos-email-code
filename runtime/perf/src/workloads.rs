//! Roadmap-post-second-adapter §D2 Slice 2 — dedicated perf
//! workloads on top of the cross-adapter perf harness.
//!
//! **Why this exists.** Slice 1's runtime perf-report times the
//! conformance suite through each adapter. The suite is designed
//! for correctness (short setup, sparse work) — it under-samples
//! the hot-path cost that matters when a real workload runs. This
//! module adds three narrow workloads that each isolate one
//! perf-relevant primitive:
//!
//! - [`time_compute_workload`] — a tight arithmetic loop. Measures
//!   the interpret-vs-JIT dispatch cost with minimal marshalling.
//! - [`time_marshal_workload`] — repeated host→guest→host calls on
//!   a scalar-in / scalar-out export. Measures per-call boundary
//!   overhead (argv marshalling, wasm-runtime call setup).
//! - [`time_startup_workload`] — N successive
//!   compile+instantiate+call+drop cycles. Measures per-instance
//!   setup cost (module parse, linker wire, memory alloc).
//!
//! All three are pure core-Wasm workloads (no CM, no WASI) so
//! they run on every runtime that satisfies
//! [`wasmos_runtime_api::Runtime`] + supports the core-Wasm
//! primitive (v48, edge, wamr). wamr-cm is CM-only and does not
//! run these — a follow-on can add component-shaped mirrors of
//! the same three profiles when a CM fixture set exists.
//!
//! ## What's NOT here (deferred to Slice 3 reporting)
//!
//! The workloads return raw [`Duration`] values; the pretty
//! reporting (per-workload cross-adapter table + winning-adapter
//! summary) lives in `main.rs`.

use std::time::{Duration, Instant};

use wasmos_runtime_api::{
    CompileOptions, ComponentSource, CoreValue, ExecutionContext, Runtime, RuntimeResult,
};

/// How many arithmetic iterations the compute-heavy workload runs
/// inside its exported entry. 5 million i32.add ops keeps the
/// dev-build runtime under ~100ms on modern hardware while giving
/// the JIT enough room to matter vs an interpreter.
const COMPUTE_ITERATIONS: i32 = 5_000_000;

/// How many host→guest calls the marshaling-heavy workload issues
/// per timed run. Keeps the total in the tens-of-ms range.
const MARSHAL_CALLS: usize = 10_000;

/// How many compile+instantiate+call+drop cycles the startup-cost
/// workload issues per timed run.
const STARTUP_CYCLES: usize = 10;

/// A single workload's timing result.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WorkloadTiming {
    /// Wall-clock time from workload start to completion.
    pub total: Duration,
}

/// Return WAT bytes for the compute-heavy workload — a tight loop
/// that sums `0..iterations` and returns the total.
///
/// Shape: `export "compute" (func (param i32) (result i32))`
/// where the param is the iteration count. Two locals ($i, $sum);
/// each iteration adds $i to $sum and increments $i. All-i32; no
/// memory, no imports.
fn compute_wat() -> String {
    r#"
        (module
          (func (export "compute") (param $iters i32) (result i32)
            (local $i i32)
            (local $sum i32)
            (local.set $i (i32.const 0))
            (local.set $sum (i32.const 0))
            (block $break
              (loop $continue
                (br_if $break (i32.ge_s (local.get $i) (local.get $iters)))
                (local.set $sum (i32.add (local.get $sum) (local.get $i)))
                (local.set $i (i32.add (local.get $i) (i32.const 1)))
                (br $continue)))
            (local.get $sum)))
    "#
    .to_string()
}

/// Return WAT bytes for the marshaling-heavy workload — a trivial
/// `add(i32, i32) -> i32` export driven from the host in a tight
/// loop. Measures per-call marshalling cost.
fn marshal_wat() -> String {
    r#"
        (module
          (func (export "add") (param i32 i32) (result i32)
            local.get 0
            local.get 1
            i32.add))
    "#
    .to_string()
}

/// Return WAT bytes for the startup-cost workload — a minimal
/// module with one no-arg export. The perf cost of interest is
/// compile+instantiate+call+drop, not the export body itself.
fn startup_wat() -> String {
    r#"
        (module
          (func (export "noop") (result i32)
            i32.const 0))
    "#
    .to_string()
}

fn parse_wat(wat: &str, label: &str) -> Vec<u8> {
    wat::parse_str(wat).unwrap_or_else(|e| {
        panic!("perf workloads: wat::parse_str failed for {label}: {e}")
    })
}

fn source_from_bytes(bytes: Vec<u8>) -> ComponentSource {
    ComponentSource::Bytes {
        bytes: bytes.into(),
        name: None,
    }
}

/// Time the compute-heavy workload on `runtime`.
///
/// - Compile the fixture once.
/// - Instantiate once.
/// - Call `compute(COMPUTE_ITERATIONS)` once.
/// - Return the elapsed wall-clock time (includes the call cost,
///   not compile or instantiate — those are pre-work).
pub(crate) async fn time_compute_workload<R: Runtime>(
    runtime: &R,
) -> RuntimeResult<WorkloadTiming> {
    let bytes = parse_wat(&compute_wat(), "compute");
    let module = runtime
        .compile_module(source_from_bytes(bytes), CompileOptions::default())
        .await?;
    let mut instance = runtime
        .instantiate_module(&module, ExecutionContext::new())
        .await?;
    let args = [CoreValue::I32(COMPUTE_ITERATIONS)];
    let start = Instant::now();
    let _out = instance.call_function("compute", &args).await?;
    let total = start.elapsed();
    Ok(WorkloadTiming { total })
}

/// Time the marshaling-heavy workload on `runtime`.
///
/// - Compile + instantiate the fixture once.
/// - Loop `MARSHAL_CALLS` iterations of `add(a, b)`.
/// - Measure the loop wall-clock — dominated by per-call
///   marshalling overhead since the export body is one i32.add.
pub(crate) async fn time_marshal_workload<R: Runtime>(
    runtime: &R,
) -> RuntimeResult<WorkloadTiming> {
    let bytes = parse_wat(&marshal_wat(), "marshal");
    let module = runtime
        .compile_module(source_from_bytes(bytes), CompileOptions::default())
        .await?;
    let mut instance = runtime
        .instantiate_module(&module, ExecutionContext::new())
        .await?;
    let start = Instant::now();
    for i in 0..MARSHAL_CALLS {
        #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
        let args = [CoreValue::I32(i as i32), CoreValue::I32(1)];
        let _out = instance.call_function("add", &args).await?;
    }
    let total = start.elapsed();
    Ok(WorkloadTiming { total })
}

/// Time the startup-cost workload on `runtime`.
///
/// - Loop `STARTUP_CYCLES` iterations of compile → instantiate →
///   call `noop` → drop the instance. Compile isn't inside the
///   loop for a reason: real workloads reuse a compiled module
///   across many instances, so measuring compile+instantiate
///   together would over-attribute cost to per-instance work.
///   Instead we compile once outside the loop; per-iteration cost
///   is instantiate + one call + drop.
pub(crate) async fn time_startup_workload<R: Runtime>(
    runtime: &R,
) -> RuntimeResult<WorkloadTiming> {
    let bytes = parse_wat(&startup_wat(), "startup");
    let module = runtime
        .compile_module(source_from_bytes(bytes), CompileOptions::default())
        .await?;
    let start = Instant::now();
    for _ in 0..STARTUP_CYCLES {
        let mut instance = runtime
            .instantiate_module(&module, ExecutionContext::new())
            .await?;
        let _out = instance.call_function("noop", &[]).await?;
        drop(instance);
    }
    let total = start.elapsed();
    Ok(WorkloadTiming { total })
}

/// One adapter's timings across all three workloads. Missing
/// entries (`None`) mean the adapter's `compile_module` or
/// `instantiate_module` returned `CapabilityUnavailable` — the
/// adapter simply doesn't support core-Wasm, which is a legitimate
/// answer we surface as an absence in the report rather than a
/// zero timing (a zero would compare unfavourably).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct WorkloadTimings {
    pub compute: Option<WorkloadTiming>,
    pub marshal: Option<WorkloadTiming>,
    pub startup: Option<WorkloadTiming>,
}

/// Run all three workloads on `runtime`, tolerating
/// `CapabilityUnavailable` on any single workload by leaving that
/// slot as `None`. Other errors propagate — a real failure inside
/// a workload run indicates a regression we want to see, not
/// suppress.
pub(crate) async fn time_all_workloads<R: Runtime>(
    runtime: &R,
) -> RuntimeResult<WorkloadTimings> {
    let compute = maybe_time(time_compute_workload(runtime).await)?;
    let marshal = maybe_time(time_marshal_workload(runtime).await)?;
    let startup = maybe_time(time_startup_workload(runtime).await)?;
    Ok(WorkloadTimings {
        compute,
        marshal,
        startup,
    })
}

/// Fold `CapabilityUnavailable` (a legitimate "this adapter
/// doesn't support core-Wasm") into `None` while propagating every
/// other error.
fn maybe_time(
    result: RuntimeResult<WorkloadTiming>,
) -> RuntimeResult<Option<WorkloadTiming>> {
    match result {
        Ok(t) => Ok(Some(t)),
        Err(e) => {
            if matches!(
                &e,
                wasmos_runtime_api::RuntimeError::CapabilityUnavailable(_),
            ) {
                Ok(None)
            } else {
                Err(e)
            }
        }
    }
}

/// Workload identifier used in report tables. Kept as a plain
/// discriminant so the reporter can pattern-match without pulling
/// in serde.
#[derive(Debug, Clone, Copy)]
pub(crate) enum WorkloadKind {
    Compute,
    Marshal,
    Startup,
}

impl WorkloadKind {
    pub const ALL: &'static [Self] = &[Self::Compute, Self::Marshal, Self::Startup];

    /// Short human-readable label for report tables.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Compute => "compute",
            Self::Marshal => "marshal",
            Self::Startup => "startup",
        }
    }

    /// A one-line description printed as a legend under the workload
    /// table — reminds a reader what each row measures.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Compute => "tight i32.add loop x5M iterations (interp vs JIT dispatch)",
            Self::Marshal => "10K host→guest add(i32,i32) calls (per-call marshalling)",
            Self::Startup => "10 instantiate+call+drop cycles (per-instance setup cost)",
        }
    }

    /// Extract this workload's timing from a `WorkloadTimings` row.
    pub const fn pick(self, t: &WorkloadTimings) -> Option<WorkloadTiming> {
        match self {
            Self::Compute => t.compute,
            Self::Marshal => t.marshal,
            Self::Startup => t.startup,
        }
    }
}
