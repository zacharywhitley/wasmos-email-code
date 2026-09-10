//! `instantiation.*` checks — [`wasmos_runtime_api::Runtime::instantiate`]
//! shape against an empty component under various contexts.

use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every instantiation check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    empty_component_without_wasi(runtime, report).await;
    empty_component_with_sandboxed_wasi(runtime, report).await;
    empty_component_preserves_source_name(runtime, report).await;
}

async fn empty_component_without_wasi<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let component = match compile_empty(runtime, "no-wasi").await {
        Ok(c) => c,
        Err(msg) => {
            report.record(
                "instantiation.empty_component_without_wasi",
                Outcome::Skipped(msg),
            );
            return;
        }
    };

    let outcome = match runtime
        .instantiate(&component, ExecutionContext::new())
        .await
    {
        Ok(_) => Outcome::Passed,
        Err(e) => Outcome::Failed(format!(
            "empty component should instantiate with no wasi; got {e}"
        )),
    };
    report.record("instantiation.empty_component_without_wasi", outcome);
}

async fn empty_component_with_sandboxed_wasi<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let component = match compile_empty(runtime, "sandboxed-wasi").await {
        Ok(c) => c,
        Err(msg) => {
            report.record(
                "instantiation.empty_component_with_sandboxed_wasi",
                Outcome::Skipped(msg),
            );
            return;
        }
    };

    let ctx = ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed());
    let outcome = match runtime.instantiate(&component, ctx).await {
        Ok(_) => Outcome::Passed,
        Err(e) => Outcome::Failed(format!(
            "empty component should instantiate with sandboxed wasi; got {e}"
        )),
    };
    report.record("instantiation.empty_component_with_sandboxed_wasi", outcome);
}

async fn empty_component_preserves_source_name<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let component = match compile_empty(runtime, "named-source").await {
        Ok(c) => c,
        Err(msg) => {
            report.record(
                "instantiation.empty_component_preserves_source_name",
                Outcome::Skipped(msg),
            );
            return;
        }
    };

    let instance = match runtime
        .instantiate(&component, ExecutionContext::new())
        .await
    {
        Ok(i) => i,
        Err(e) => {
            report.record(
                "instantiation.empty_component_preserves_source_name",
                Outcome::Failed(format!("instantiate failed: {e}")),
            );
            return;
        }
    };
    let outcome = if instance.name() == "named-source" {
        Outcome::Passed
    } else {
        Outcome::Failed(format!(
            "Instance::name should preserve the source name; got {:?}",
            instance.name()
        ))
    };
    report.record(
        "instantiation.empty_component_preserves_source_name",
        outcome,
    );
}

/// Small helper: compile the empty component with `name` and return
/// a `Result<CompiledComponent, String>` so callers can surface a
/// [`Outcome::Skipped`] cleanly when the compile setup fails.
async fn compile_empty<R: Runtime>(
    runtime: &R,
    name: &str,
) -> Result<wasmos_runtime_api::CompiledComponent, String> {
    let source = ComponentSource::Bytes {
        bytes: fixtures::empty_component(),
        name: Some(name.into()),
    };
    runtime
        .compile_component(source, Default::default())
        .await
        .map_err(|e| format!("compile prerequisite failed: {e}"))
}
