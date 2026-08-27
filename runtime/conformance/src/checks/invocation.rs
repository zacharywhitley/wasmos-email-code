//! `invocation.*` checks — [`wasmos_runtime_api::Instance`] method
//! surface. Phase 3 covers the negative path (empty guest → clean
//! `MissingImport`); positive-path checks land at Phase 3b once the
//! fixture crate builds real cargo-component guests.

use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, RuntimeError};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every invocation check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    call_wasi_command_on_empty_guest_missing_import(runtime, report).await;
}

async fn call_wasi_command_on_empty_guest_missing_import<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let source = ComponentSource::Bytes {
        bytes: fixtures::empty_component(),
        name: Some("empty-not-command".into()),
    };
    let component = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => c,
        Err(e) => {
            report.record(
                "invocation.call_wasi_command_on_empty_guest_missing_import",
                Outcome::Skipped(format!("compile prerequisite failed: {e}")),
            );
            return;
        }
    };

    let ctx = ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed());
    let mut instance = match runtime.instantiate(&component, ctx).await {
        Ok(i) => i,
        Err(e) => {
            report.record(
                "invocation.call_wasi_command_on_empty_guest_missing_import",
                Outcome::Skipped(format!("instantiate prerequisite failed: {e}")),
            );
            return;
        }
    };

    // Empty component cannot satisfy the wasip2 Command world.
    // The runtime MUST surface this as RuntimeError::MissingImport,
    // NOT a wasmtime trap and NOT a panic.
    let outcome = match instance.call_wasi_command().await {
        Ok(_) => Outcome::Failed(
            "call_wasi_command succeeded on a component that doesn't export Command".to_string(),
        ),
        Err(RuntimeError::MissingImport(inner)) => {
            if inner.interface == "wasi:cli/run@0.2.0" && inner.method.as_deref() == Some("run") {
                Outcome::Passed
            } else {
                Outcome::Failed(format!(
                    "MissingImport should name wasi:cli/run@0.2.0.run; got {}.{}",
                    inner.interface,
                    inner.method.as_deref().unwrap_or("<none>")
                ))
            }
        }
        Err(other) => Outcome::Failed(format!(
            "expected RuntimeError::MissingImport; got {other:?}"
        )),
    };
    report.record("invocation.call_wasi_command_on_empty_guest_missing_import", outcome);
}
