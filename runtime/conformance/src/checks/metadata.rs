//! `metadata.*` checks — runtime identity + the three independent
//! version dimensions (ADR section 11, 14, 38).

use wasmos_runtime_api::Runtime;

use crate::report::{ConformanceReport, Outcome};

/// Run every metadata check against `runtime` and append to `report`.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    reports_nonzero_api_version(runtime, report);
    reports_nonempty_implementation_name(runtime, report);
    reports_nonempty_implementation_version(runtime, report);
    reports_nonempty_adapter_identity(runtime, report);
    reports_component_model_capability(runtime, report);
    reports_wasi_p2_capability(runtime, report);
    reports_wasi_http_capability(runtime, report);
    reports_profiling_capability(runtime, report);
    reports_pooling_allocator_capability(runtime, report);
    reports_shared_memory_capability(runtime, report);
}

fn reports_nonzero_api_version<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let outcome = if runtime.metadata().api_version.get() >= 1 {
        Outcome::Passed
    } else {
        Outcome::Failed(format!(
            "api_version must be >= 1 (starts at 1 per ADR section 11.1); got {}",
            runtime.metadata().api_version
        ))
    };
    report.record("metadata.reports_nonzero_api_version", outcome);
}

fn reports_nonempty_implementation_name<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let outcome = if !runtime.metadata().implementation.is_empty() {
        Outcome::Passed
    } else {
        Outcome::Failed("implementation name is empty".to_string())
    };
    report.record("metadata.reports_nonempty_implementation_name", outcome);
}

fn reports_nonempty_implementation_version<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let outcome = if !runtime.metadata().implementation_version.is_empty() {
        Outcome::Passed
    } else {
        Outcome::Failed("implementation_version is empty".to_string())
    };
    report.record("metadata.reports_nonempty_implementation_version", outcome);
}

fn reports_nonempty_adapter_identity<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let outcome = if !runtime.metadata().adapter.is_empty() {
        Outcome::Passed
    } else {
        Outcome::Failed("adapter identity is empty".to_string())
    };
    report.record("metadata.reports_nonempty_adapter_identity", outcome);
}

fn reports_component_model_capability<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let cap = wasmos_runtime_api::capability::well_known::WASM_COMPONENT_MODEL;
    // wasm:component-model is universal across the Phase 0
    // wasmtime-based inventory but IS legitimately absent from
    // core-Wasm-only adapters (WAMR Path A per Phase 6.11 recon;
    // browser subsets; other embedded runtimes). ADR-0029 §13's
    // capability-negotiation contract makes partial-capability
    // adapters first-class citizens — a runtime that omits the
    // CM capability is asserting "I don't support component
    // model", not failing. Skip cleanly; consumers who need CM
    // guard on the capability at construction time.
    let outcome = if runtime.metadata().capabilities().contains(&cap) {
        Outcome::Passed
    } else {
        Outcome::Skipped(
            "runtime does not declare wasm:component-model — permitted for core-Wasm-only \
             adapters (WAMR, browser subsets); consumers that need CM guard on the capability"
                .to_string(),
        )
    };
    report.record("metadata.reports_component_model_capability", outcome);
}

fn reports_wasi_http_capability<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let cap = wasmos_runtime_api::capability::well_known::WASI_HTTP;
    // wasi:http is not universally required — a runtime that doesn't
    // wire wasmtime-wasi-http (or a non-wasmtime runtime that doesn't
    // ship an http implementation) may legitimately omit it. Skip
    // cleanly when absent; PASS when declared.
    let outcome = if runtime.metadata().capabilities().contains(&cap) {
        Outcome::Passed
    } else {
        Outcome::Skipped(
            "runtime does not declare wasi:http — permitted (not universally required); the \
             capability model lets consumers test presence before use"
                .to_string(),
        )
    };
    report.record("metadata.reports_wasi_http_capability", outcome);
}

fn reports_profiling_capability<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    // wasmos:profiling is optional. Runtimes that don't ship a
    // profiler surface (bare-metal, browser, etc.) omit it. Adapter-
    // level implementations that DO honour ProfilingStrategy but
    // treat all variants as no-op MAY declare it — the semantic
    // contract is "the caller-provided ProfilingStrategy reached
    // the adapter's config path", not "profiler output is produced".
    let cap = wasmos_runtime_api::capability::well_known::WASMOS_PROFILING;
    let outcome = if runtime.metadata().capabilities().contains(&cap) {
        Outcome::Passed
    } else {
        Outcome::Skipped(
            "runtime does not declare wasmos:profiling — permitted (optional)".to_string(),
        )
    };
    report.record("metadata.reports_profiling_capability", outcome);
}

fn reports_pooling_allocator_capability<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // wasmos:pooling-allocator is optional. Runtimes that don't
    // build the pooling-allocator feature (or have no equivalent
    // pooling story) omit it; consumers who want pooling test
    // upfront and pick a supported adapter.
    let cap = wasmos_runtime_api::capability::well_known::WASMOS_POOLING_ALLOCATOR;
    let outcome = if runtime.metadata().capabilities().contains(&cap) {
        Outcome::Passed
    } else {
        Outcome::Skipped(
            "runtime does not declare wasmos:pooling-allocator — permitted (optional)".to_string(),
        )
    };
    report.record("metadata.reports_pooling_allocator_capability", outcome);
}

fn reports_shared_memory_capability<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    // wasmos:shared-memory is optional. Runtimes that don't build
    // the `threads` feature (or don't ship a shared-memory story)
    // omit it. Girder's TVM shared-region and wasmos's
    // host-invocation are the Phase 0 consumers; a runtime that
    // omits this capability cannot host either.
    let cap = wasmos_runtime_api::capability::well_known::WASMOS_SHARED_MEMORY;
    let outcome = if runtime.metadata().capabilities().contains(&cap) {
        Outcome::Passed
    } else {
        Outcome::Skipped(
            "runtime does not declare wasmos:shared-memory — permitted (optional; girder + wasmos \
             are the Phase 0 consumers)"
                .to_string(),
        )
    };
    report.record("metadata.reports_shared_memory_capability", outcome);
}

fn reports_wasi_p2_capability<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let cap = wasmos_runtime_api::capability::well_known::WASI_P2;
    // wasi:p2 is universal across the Phase 0 wasmtime-based
    // inventory but IS legitimately absent from adapters that
    // don't wire wasip2 (WAMR core-only per Phase 6.11 recon;
    // future wasip3-only edge builds; embedded runtimes without
    // a WASI-p2 surface at all). Same rationale as
    // `reports_component_model_capability` above — the
    // capability-negotiation contract makes absence a
    // first-class declaration, not a failure. Skip cleanly;
    // consumers who need wasi:p2 guard on the capability.
    let outcome = if runtime.metadata().capabilities().contains(&cap) {
        Outcome::Passed
    } else {
        Outcome::Skipped(
            "runtime does not declare wasi:p2 — permitted for adapters that don't wire wasip2 \
             (WAMR core-only, future wasip3-only builds, embedded runtimes); consumers that need \
             wasi:p2 guard on the capability"
                .to_string(),
        )
    };
    report.record("metadata.reports_wasi_p2_capability", outcome);
}
