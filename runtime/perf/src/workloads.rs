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
    Value,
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

// ---------------------------------------------------------------------
// Component-model-shaped mirrors of the three core-Wasm workloads.
// Same profiles (compute-heavy / marshal-heavy / startup-cost) but
// driven through `compile_component` + `instantiate` + `call_export`
// so a CM-only adapter (wamr-cm) can be timed too. Each fixture
// wraps a minimal core module in a canon-lift export.
// ---------------------------------------------------------------------

/// Component wrapping [`compute_wat`]'s inner core module in a
/// `canon lift` over `compute(u32) -> u32`.
fn compute_component_wat() -> String {
    r#"
        (component
          (core module $m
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
          (core instance $i (instantiate $m))
          (func (export "compute") (param "iters" u32) (result u32)
            (canon lift (core func $i "compute"))))
    "#
    .to_string()
}

/// Component wrapping a scalar `add(u32, u32) -> u32` for the
/// marshal-heavy driver.
fn marshal_component_wat() -> String {
    r#"
        (component
          (core module $m
            (func (export "add") (param i32 i32) (result i32)
              local.get 0
              local.get 1
              i32.add))
          (core instance $i (instantiate $m))
          (func (export "add") (param "a" u32) (param "b" u32) (result u32)
            (canon lift (core func $i "add"))))
    "#
    .to_string()
}

/// Component wrapping a no-op `noop() -> u32` for the startup
/// (instantiate+call+drop) cycle driver.
fn startup_component_wat() -> String {
    r#"
        (component
          (core module $m
            (func (export "noop") (result i32)
              i32.const 0))
          (core instance $i (instantiate $m))
          (func (export "noop") (result u32)
            (canon lift (core func $i "noop"))))
    "#
    .to_string()
}

/// Compute-heavy workload on the component-model surface.
///
/// Sibling of [`time_compute_workload`]. Uses
/// `compile_component` + `instantiate` + `call_export` so a CM-only
/// adapter (wamr-cm) exercises the same profile. `Value::U32(iters)`
/// vs `CoreValue::I32(iters)` on the core-only path.
pub(crate) async fn time_compute_workload_cm<R: Runtime>(
    runtime: &R,
) -> RuntimeResult<WorkloadTiming> {
    let bytes = parse_wat(&compute_component_wat(), "compute-cm");
    let component = runtime
        .compile_component(source_from_bytes(bytes), CompileOptions::default())
        .await?;
    let mut instance = runtime
        .instantiate(&component, ExecutionContext::new())
        .await?;
    #[allow(clippy::cast_sign_loss)]
    let args = [Value::U32(COMPUTE_ITERATIONS as u32)];
    let start = Instant::now();
    let _out = instance.call_export("compute", &args).await?;
    let total = start.elapsed();
    Ok(WorkloadTiming { total })
}

/// Marshal-heavy workload on the component-model surface.
pub(crate) async fn time_marshal_workload_cm<R: Runtime>(
    runtime: &R,
) -> RuntimeResult<WorkloadTiming> {
    let bytes = parse_wat(&marshal_component_wat(), "marshal-cm");
    let component = runtime
        .compile_component(source_from_bytes(bytes), CompileOptions::default())
        .await?;
    let mut instance = runtime
        .instantiate(&component, ExecutionContext::new())
        .await?;
    let start = Instant::now();
    for i in 0..MARSHAL_CALLS {
        #[allow(clippy::cast_possible_truncation)]
        let args = [Value::U32(i as u32), Value::U32(1)];
        let _out = instance.call_export("add", &args).await?;
    }
    let total = start.elapsed();
    Ok(WorkloadTiming { total })
}

/// Startup-cost workload on the component-model surface.
pub(crate) async fn time_startup_workload_cm<R: Runtime>(
    runtime: &R,
) -> RuntimeResult<WorkloadTiming> {
    let bytes = parse_wat(&startup_component_wat(), "startup-cm");
    let component = runtime
        .compile_component(source_from_bytes(bytes), CompileOptions::default())
        .await?;
    let start = Instant::now();
    for _ in 0..STARTUP_CYCLES {
        let mut instance = runtime
            .instantiate(&component, ExecutionContext::new())
            .await?;
        let _out = instance.call_export("noop", &[]).await?;
        drop(instance);
    }
    let total = start.elapsed();
    Ok(WorkloadTiming { total })
}

/// One adapter's timings across every workload — core-Wasm profiles
/// plus their component-model mirrors. Missing entries (`None`)
/// mean the adapter returned `CapabilityUnavailable` for that
/// workload's primitive (typically wamr-cm on the `_module` core
/// path, or an adapter that doesn't support the CM canon lift on
/// the `_cm` component path). Reported as `n/a` in the table
/// rather than confused with a zero timing.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct WorkloadTimings {
    pub compute: Option<WorkloadTiming>,
    pub marshal: Option<WorkloadTiming>,
    pub startup: Option<WorkloadTiming>,
    pub compute_cm: Option<WorkloadTiming>,
    pub marshal_cm: Option<WorkloadTiming>,
    pub startup_cm: Option<WorkloadTiming>,
}

/// Run all six workloads on `runtime`, tolerating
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
    let compute_cm = maybe_time(time_compute_workload_cm(runtime).await)?;
    let marshal_cm = maybe_time(time_marshal_workload_cm(runtime).await)?;
    let startup_cm = maybe_time(time_startup_workload_cm(runtime).await)?;
    Ok(WorkloadTimings {
        compute,
        marshal,
        startup,
        compute_cm,
        marshal_cm,
        startup_cm,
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
/// in serde. Each core-Wasm profile has a matching `_Cm`
/// component-model variant added in D2's CM-shaped mirror slice
/// (2026-09-26).
#[derive(Debug, Clone, Copy)]
pub(crate) enum WorkloadKind {
    Compute,
    Marshal,
    Startup,
    ComputeCm,
    MarshalCm,
    StartupCm,
}

impl WorkloadKind {
    pub const ALL: &'static [Self] = &[
        Self::Compute,
        Self::Marshal,
        Self::Startup,
        Self::ComputeCm,
        Self::MarshalCm,
        Self::StartupCm,
    ];

    /// Short human-readable label for report tables.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Compute => "compute",
            Self::Marshal => "marshal",
            Self::Startup => "startup",
            Self::ComputeCm => "compute-cm",
            Self::MarshalCm => "marshal-cm",
            Self::StartupCm => "startup-cm",
        }
    }

    /// A one-line description printed as a legend under the workload
    /// table — reminds a reader what each row measures.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Compute => "tight i32.add loop x5M iterations (interp vs JIT dispatch)",
            Self::Marshal => "10K host→guest add(i32,i32) calls (per-call marshalling)",
            Self::Startup => "10 instantiate+call+drop cycles (per-instance setup cost)",
            Self::ComputeCm => {
                "same compute loop, exercised through canon lift + component boundary"
            }
            Self::MarshalCm => {
                "10K CM-boundary add(u32,u32) calls (canon lift/lower marshalling)"
            }
            Self::StartupCm => "10 component instantiate+call+drop cycles",
        }
    }

    /// Extract this workload's timing from a `WorkloadTimings` row.
    pub const fn pick(self, t: &WorkloadTimings) -> Option<WorkloadTiming> {
        match self {
            Self::Compute => t.compute,
            Self::Marshal => t.marshal,
            Self::Startup => t.startup,
            Self::ComputeCm => t.compute_cm,
            Self::MarshalCm => t.marshal_cm,
            Self::StartupCm => t.startup_cm,
        }
    }
}
