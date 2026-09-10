//! `component_metadata.*` checks — introspection surface on
//! [`wasmos_runtime_api::CompiledComponent`].
//!
//! Landed at ADR-0029 Phase 6.1 to cover the
//! `imported_instance_names` surface added for the datalink-contract
//! migration. Design at
//! `docs/design/runtime-abstraction/phase-6-1-component-metadata-introspection.md`.

use wasmos_runtime_api::capability::well_known::WASM_COMPONENT_MODEL;
use wasmos_runtime_api::{ComponentSource, Runtime};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every component-metadata check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    imported_instance_names_of_a_no_imports_component_is_empty(runtime, report).await;
    imported_instance_names_returns_wit_canonical_names(runtime, report).await;
}

async fn imported_instance_names_of_a_no_imports_component_is_empty<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // The check inherently requires component-model support —
    // compiles a component + inspects imports. Adapters without
    // CM (WAMR core-only, browser subsets) legitimately skip.
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASM_COMPONENT_MODEL)
    {
        report.record(
            "component_metadata.imported_instance_names_of_a_no_imports_component_is_empty",
            Outcome::Skipped(
                "runtime does not declare wasm:component-model — the check compiles a \
                 component and inspects its imports"
                    .to_string(),
            ),
        );
        return;
    }
    // The add_component fixture is self-contained — its WAT declares
    // only exports and no import statement. imports() must return
    // empty.
    let source = ComponentSource::Bytes {
        bytes: fixtures::add_component(),
        name: Some("imports-metadata-empty".into()),
    };
    let outcome = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => {
            let names = c.imported_instance_names();
            if names.is_empty() {
                Outcome::Passed
            } else {
                Outcome::Failed(format!(
                    "add_component has no imports in its WAT source but \
                     imported_instance_names() returned {names:?}"
                ))
            }
        }
        Err(e) => Outcome::Failed(format!("compile of add_component failed: {e}")),
    };
    report.record(
        "component_metadata.imported_instance_names_of_a_no_imports_component_is_empty",
        outcome,
    );
}

async fn imported_instance_names_returns_wit_canonical_names<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // Same CM guard as the sibling check.
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASM_COMPONENT_MODEL)
    {
        report.record(
            "component_metadata.imported_instance_names_returns_wit_canonical_names",
            Outcome::Skipped(
                "runtime does not declare wasm:component-model — the check compiles a \
                 component and inspects its imports"
                    .to_string(),
            ),
        );
        return;
    }
    // Fixture imports `example:host/echo`. The runtime is free to
    // emit that name with or without a `@version` suffix; the guard
    // matches the namespace prefix (the datalink-contract usage
    // pattern that motivated Phase 6.1).
    let source = ComponentSource::Bytes {
        bytes: fixtures::imports_example_host_component(),
        name: Some("imports-metadata-echo".into()),
    };
    let outcome = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => {
            let names = c.imported_instance_names();
            if names.len() != 1 {
                Outcome::Failed(format!(
                    "imports-example-host WAT has exactly one interface \
                     import; imported_instance_names() returned {} entries: {names:?}",
                    names.len()
                ))
            } else if !names[0].starts_with("example:host") {
                Outcome::Failed(format!(
                    "expected the one import to start with \"example:host\"; \
                     got {:?}",
                    names[0]
                ))
            } else if !names[0].contains("/echo") && !names[0].contains("echo") {
                Outcome::Failed(format!(
                    "expected the one import to name the echo interface; \
                     got {:?}",
                    names[0]
                ))
            } else {
                Outcome::Passed
            }
        }
        Err(e) => Outcome::Failed(format!(
            "compile of imports-example-host component failed: {e}"
        )),
    };
    report.record(
        "component_metadata.imported_instance_names_returns_wit_canonical_names",
        outcome,
    );
}
