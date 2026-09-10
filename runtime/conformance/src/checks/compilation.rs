//! `compilation.*` checks — every `Runtime::compile_component` /
//! `compile_module` shape the ADR requires.

use wasmos_runtime_api::{ComponentSource, Runtime, RuntimeError};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every compilation check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    empty_component_bytes(runtime, report).await;
    empty_module_bytes(runtime, report).await;
    malformed_bytes_yield_compilation_error(runtime, report).await;
    precompiled_cross_runtime_rejected(runtime, report).await;
}

async fn empty_component_bytes<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let source = ComponentSource::Bytes {
        bytes: fixtures::empty_component(),
        name: Some("empty".into()),
    };
    let outcome = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => {
            if c.name() == "empty" {
                Outcome::Passed
            } else {
                Outcome::Failed(format!(
                    "CompiledComponent name should preserve source name; got {:?}",
                    c.name()
                ))
            }
        }
        // Adapters without component-model (WAMR core-only,
        // browser subsets, etc.) legitimately return
        // CapabilityUnavailable here — this check inherently
        // needs CM. Skip cleanly, matching `empty_module_bytes`
        // below's core-Wasm-availability arm.
        Err(RuntimeError::CapabilityUnavailable(_)) => Outcome::Skipped(
            "runtime does not support the component model; this check compiles a component"
                .to_string(),
        ),
        Err(e) => Outcome::Failed(format!("compile of empty component failed: {e}")),
    };
    report.record("compilation.empty_component_bytes", outcome);
}

async fn empty_module_bytes<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let source = ComponentSource::Bytes {
        bytes: fixtures::empty_module(),
        name: Some("empty-module".into()),
    };
    let outcome = match runtime.compile_module(source, Default::default()).await {
        Ok(m) => {
            if m.name() == "empty-module" {
                Outcome::Passed
            } else {
                Outcome::Failed(format!("module name mismatch: {:?}", m.name()))
            }
        }
        Err(RuntimeError::CapabilityUnavailable(_)) => Outcome::Skipped(
            "runtime does not support core modules; this is allowed by the ADR".to_string(),
        ),
        Err(e) => Outcome::Failed(format!("compile of empty module failed: {e}")),
    };
    report.record("compilation.empty_module_bytes", outcome);
}

async fn malformed_bytes_yield_compilation_error<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let source = ComponentSource::Bytes {
        bytes: fixtures::malformed_bytes(),
        name: Some("garbage".into()),
    };
    let outcome = match runtime.compile_component(source, Default::default()).await {
        Ok(_) => Outcome::Failed(
            "malformed bytes compiled successfully — validation is not happening".to_string(),
        ),
        Err(RuntimeError::Compilation(_)) => Outcome::Passed,
        Err(RuntimeError::CapabilityUnavailable(_)) => Outcome::Skipped(
            "runtime does not support the component model; the malformed-bytes-rejection \
             check inherently needs CM"
                .to_string(),
        ),
        Err(other) => Outcome::Failed(format!(
            "malformed bytes should surface as RuntimeError::Compilation; got {other:?}"
        )),
    };
    report.record(
        "compilation.malformed_bytes_yield_compilation_error",
        outcome,
    );
}

async fn precompiled_cross_runtime_rejected<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let (bytes, runtime_name, runtime_version) = fixtures::precompiled_from_wrong_runtime();
    let source = ComponentSource::Precompiled {
        bytes,
        runtime: runtime_name.to_string(),
        runtime_version: runtime_version.to_string(),
        name: Some("fake".into()),
    };

    // A runtime that supports precompiled loading MUST reject the
    // wrong-runtime tag with Compilation before attempting
    // deserialise. A runtime that does NOT support precompiled MAY
    // return Compilation too (rejecting because unsupported); both
    // count as pass — the failure mode this check guards against
    // is silently accepting the wrong-runtime bytes.
    let outcome = match runtime.compile_component(source, Default::default()).await {
        Err(RuntimeError::Compilation(_)) => Outcome::Passed,
        Err(RuntimeError::CapabilityUnavailable(_)) => Outcome::Skipped(
            "runtime does not support the component model; the precompiled-cross-runtime \
             rejection check inherently needs CM"
                .to_string(),
        ),
        Err(other) => Outcome::Failed(format!(
            "wrong-runtime precompiled should surface as Compilation; got {other:?}"
        )),
        Ok(_) => Outcome::Failed(
            "wrong-runtime precompiled artefact was accepted — security regression".to_string(),
        ),
    };
    report.record("compilation.precompiled_cross_runtime_rejected", outcome);
}
