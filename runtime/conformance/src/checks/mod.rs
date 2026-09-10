//! Conformance check categories.
//!
//! One submodule per category. Each exposes a
//! `pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport)`
//! that appends per-check outcomes to the report.
//!
//! Category naming follows ADR section 29 fixtures list; the granular
//! per-check names within a category are dotted (`compilation.empty_component_bytes`,
//! `capabilities.satisfies_supported`, …) so CI logs are grep-friendly.

pub mod boundary;
pub mod capabilities;
pub mod cargo_component_fixture;
pub mod compilation;
pub mod compile_cache;
pub mod component_metadata;
pub mod instantiation;
pub mod invocation;
pub mod limits;
pub mod metadata;
pub mod preemption;
pub mod shared_memory;
