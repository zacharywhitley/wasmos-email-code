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

pub use report::{Check, ConformanceReport, Outcome};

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
    let mut report = ConformanceReport::new(runtime.metadata().clone());

    checks::metadata::run(runtime, &mut report).await;
    checks::capabilities::run(runtime, &mut report).await;
    checks::compilation::run(runtime, &mut report).await;
    checks::compile_cache::run(runtime, &mut report).await;
    checks::instantiation::run(runtime, &mut report).await;
    checks::invocation::run(runtime, &mut report).await;
    checks::limits::run(runtime, &mut report).await;
    checks::shared_memory::run(runtime, &mut report).await;
    checks::cargo_component_fixture::run(runtime, &mut report).await;
    checks::component_metadata::run(runtime, &mut report).await;
    checks::boundary::run(runtime, &mut report).await;

    report
}
