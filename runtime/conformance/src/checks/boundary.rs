//! `boundary.*` checks — architectural-invariant surfaces at the API
//! layer (opaque handles, error-taxonomy shape, capability rejection).

use wasmos_runtime_api::capability::well_known::WASMOS_FUEL;
use wasmos_runtime_api::{
    ComponentSource, Runtime, RuntimeCapabilities, RuntimeConfig, RuntimeError,
};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every boundary check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    error_msg_constructor_reports_unspecified_runtime(runtime, report);
    empty_capability_set_is_satisfied_by_anything(runtime, report);
    // `constructor_rejects_missing_capabilities` is an
    // adapter-constructor check, not a `Runtime` trait method check.
    // The conformance suite proper can't run it against `&R` — but
    // it's important, so the adapter's own tests exercise it.
    // See runtime/wasmtime/v48/tests/end_to_end.rs.
    compiled_component_name_is_stable_across_calls(runtime, report).await;
}

fn error_msg_constructor_reports_unspecified_runtime<R: Runtime>(
    _runtime: &R,
    report: &mut ConformanceReport,
) {
    // Not runtime-behaviour, but the api crate contract this suite
    // is specifying — belongs here because the "ad-hoc error" path
    // is what all six inventory repos need as a drop-in for
    // `wasmtime::Error::msg`. If the shape drifts, catch it here.
    let err = RuntimeError::msg("test");
    let outcome = match err {
        RuntimeError::Internal(inner) => {
            if &*inner.runtime == "unspecified" && &*inner.message == "test" {
                Outcome::Passed
            } else {
                Outcome::Failed(format!(
                    "RuntimeError::msg should tag runtime=unspecified message=<text>; got runtime={}, message={}",
                    inner.runtime, inner.message
                ))
            }
        }
        other => Outcome::Failed(format!(
            "RuntimeError::msg should be Internal variant; got {other:?}"
        )),
    };
    report.record(
        "boundary.error_msg_constructor_reports_unspecified_runtime",
        outcome,
    );
}

fn empty_capability_set_is_satisfied_by_anything<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // If required-caps is empty, any runtime satisfies. This is the
    // invariant callers rely on when they don't declare
    // required_capabilities on RuntimeConfig — the default `None`
    // must never gate.
    let empty = RuntimeCapabilities::new();
    let outcome = if runtime.metadata().capabilities().satisfies(&empty) {
        Outcome::Passed
    } else {
        Outcome::Failed("runtime.capabilities.satisfies(empty) returned false".to_string())
    };
    report.record(
        "boundary.empty_capability_set_is_satisfied_by_anything",
        outcome,
    );
}

async fn compiled_component_name_is_stable_across_calls<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // A CompiledComponent's name() must not change between calls —
    // otherwise diagnostics + tracing lose their anchor. Cheap
    // property; expensive to debug if it silently drifts.
    let source = ComponentSource::Bytes {
        bytes: fixtures::empty_component(),
        name: Some("stable".into()),
    };
    let component = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => c,
        Err(e) => {
            report.record(
                "boundary.compiled_component_name_is_stable_across_calls",
                Outcome::Skipped(format!("compile prerequisite failed: {e}")),
            );
            return;
        }
    };
    let first = component.name().to_string();
    let second = component.name().to_string();
    let outcome = if first == second && first == "stable" {
        Outcome::Passed
    } else {
        Outcome::Failed(format!(
            "name() should be stable and preserve source; got {first:?}, then {second:?}"
        ))
    };
    report.record(
        "boundary.compiled_component_name_is_stable_across_calls",
        outcome,
    );
}

/// Not called from `run` — this is a static-runtime-property check
/// callable outside the suite when the concrete constructor type is
/// available. Kept adjacent to the boundary checks for logical
/// grouping; adapter test suites invoke it directly.
#[allow(dead_code)]
pub fn constructor_rejects_missing_capabilities_shape() {
    // This function documents the shape adapter-constructor tests
    // should follow. The suite proper can't call it because it
    // takes `&R: Runtime`, not `R::new`. See
    // runtime/wasmtime/v48/tests/end_to_end.rs
    // `constructor_rejects_missing_capabilities` for the actual test.
    let _ = RuntimeConfig {
        required_capabilities: Some(RuntimeCapabilities::from_iter([WASMOS_FUEL])),
        ..Default::default()
    };
}
