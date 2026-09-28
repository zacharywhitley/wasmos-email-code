//! `wasmos-runtime-conformance` — runtime-independent conformance
//! suite for [`wasmos_runtime_api::Runtime`]. See ADR-0029 sections
//! 29-30 for the design.
//!
//! ## The executable specification
//!
//! This crate's public API is one function:
//!
//! ```ignore
//! pub async fn run_conformance<R: Runtime>(runtime: &R) -> ConformanceReport;
//! ```
//!
//! Every adapter — LTS wasmtime 48 today, edge wasmtime tomorrow,
//! any future WAMR or browser adapter — MUST pass this suite. The
//! primary gate for accepting a new adapter is:
//!
//! 1. Build the adapter's `Runtime` impl.
//! 2. Call `run_conformance(&adapter).await`.
//! 3. `assert!(report.all_passed())`.
//!
//! Adding a new expected behaviour to the runtime contract means
//! adding a check here first (turning the ADR change into an
//! executable expectation), then implementing it in every adapter
//! until they all pass.
//!
//! ## Category coverage
//!
//! Phase 3 lands the checks that don't need positive-path fixtures
//! (a real component that runs to `Ok`):
//!
//! - [`checks::metadata`] — runtime identity, three version
//!   dimensions, capability set.
//! - [`checks::capabilities`] — capability negotiation, `satisfies`
//!   semantics, ad-hoc capability coexistence.
//! - [`checks::compilation`] — valid empty component, valid empty
//!   module, malformed bytes, cross-runtime precompiled rejection.
//! - [`checks::instantiation`] — instantiation with + without WASI,
//!   empty guest instantiate success.
//! - [`checks::invocation`] — `call_wasi_command` on a non-Command
//!   guest → clean `MissingImport`.
//! - [`checks::boundary`] — architectural-invariant checks that
//!   surface at the API layer (opaque handle, error taxonomy shape).
//!
//! Positive-path checks (`call_wasi_command` on a guest that returns
//! `Ok`, WASI-heavy filesystem workloads, async streams, resource
//! passing) land at Phase 3b once the fixture crate `runtime/fixtures`
//! builds real cargo-component guests. Each such check goes here,
//! not into the adapter crate — the whole point of this suite is to
//! be the executable specification.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

pub mod checks;
pub mod fixtures;
pub mod report;

pub use report::{Check, ConformanceReport, Outcome, SnapshotParseError};

use wasmos_runtime_api::Runtime;

/// Run the full conformance suite against `runtime` and return a
/// structured [`ConformanceReport`]. Every check runs independently
/// — a failure in one does not skip subsequent checks, so a first
/// pass on a new adapter gets the full picture rather than a single
/// error and stop.
///
/// The function is `async` because the [`Runtime`] trait methods are.
///
/// The suite is intentionally deterministic: no clocks, no
/// randomness, no filesystem beyond the tempdirs each check may
/// allocate. This is what lets differential testing (ADR section 30)
/// compare LTS and edge outputs meaningfully.
pub async fn run_conformance<R: Runtime>(runtime: &R) -> ConformanceReport {
    let (report, _timings) = run_conformance_timed(runtime).await;
    report
}

/// Same as [`run_conformance`] but also returns per-module
/// wall-clock timing. Used by `wasmos-runtime-perf` (see
/// `runtime/perf/`) — a diagnostic surface for regression
/// bisection when [`run_conformance`]'s total-time delta
/// exposes a slowdown but the cause isn't obvious.
///
/// Timing granularity is one entry per `checks::MODULE::run`
/// (11 modules today), not per individual check. Per-check
/// timing would require touching every `checks::MODULE::run`
/// body to call a `record_timed` variant — deferred until a
/// workload asks. Module-level granularity is enough to
/// bisect "which category regressed" which is what the
/// perf-harness workflow actually needs.
///
/// The `&'static str` module names match the `Check::name`
/// dotted-prefix convention (e.g. `"invocation"` groups
/// `invocation.call_export_returns_expected_result`), so
/// consumers can cross-reference back to specific rows in
/// [`ConformanceReport::checks`].
pub async fn run_conformance_timed<R: Runtime>(
    runtime: &R,
) -> (ConformanceReport, Vec<(&'static str, std::time::Duration)>) {
    let mut report = ConformanceReport::new(runtime.metadata().clone());
    let mut timings: Vec<(&'static str, std::time::Duration)> = Vec::with_capacity(11);

    // Path B Slice 4b (2026-09-28): on wasm32-unknown-unknown,
    // `std::time::Instant::now()` panics because no OS clock
    // is wired. Record `Duration::ZERO` on wasm32 so the
    // conformance suite is callable in-browser (the perf
    // harness that reads these timings runs native-only).
    macro_rules! run_module_timed {
        ($name:literal, $module:path) => {{
            #[cfg(not(target_arch = "wasm32"))]
            let __start = std::time::Instant::now();
            $module(runtime, &mut report).await;
            #[cfg(not(target_arch = "wasm32"))]
            timings.push(($name, __start.elapsed()));
            #[cfg(target_arch = "wasm32")]
            timings.push(($name, std::time::Duration::ZERO));
        }};
    }

    run_module_timed!("metadata", checks::metadata::run);
    run_module_timed!("capabilities", checks::capabilities::run);
    run_module_timed!("compilation", checks::compilation::run);
    run_module_timed!("compile_cache", checks::compile_cache::run);
    run_module_timed!("instantiation", checks::instantiation::run);
    run_module_timed!("invocation", checks::invocation::run);
    run_module_timed!("limits", checks::limits::run);
    run_module_timed!("shared_memory", checks::shared_memory::run);
    run_module_timed!("preemption", checks::preemption::run);
    run_module_timed!(
        "cargo_component_fixture",
        checks::cargo_component_fixture::run
    );
    run_module_timed!("component_metadata", checks::component_metadata::run);
    run_module_timed!("boundary", checks::boundary::run);

    (report, timings)
}
