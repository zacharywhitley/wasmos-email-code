//! `invocation.*` checks — [`wasmos_runtime_api::Instance`] method
//! surface. Phase 3 covers the negative path (empty guest → clean
//! `MissingImport`); positive-path checks land at Phase 3b once the
//! fixture crate builds real cargo-component guests.

use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, RuntimeError, Value};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every invocation check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    call_wasi_command_on_empty_guest_missing_import(runtime, report).await;
    call_export_returns_expected_result(runtime, report).await;
    call_export_missing_name_yields_missing_import(runtime, report).await;
    call_export_round_trips_scalar_argument(runtime, report).await;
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

/// Positive-path: `call_export` on a valid function returns the
/// expected result.
async fn call_export_returns_expected_result<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let instance = match instantiate_add(runtime).await {
        Ok(i) => i,
        Err(msg) => {
            report.record("invocation.call_export_returns_expected_result", Outcome::Skipped(msg));
            return;
        }
    };
    let outcome = call_add(instance, 2, 3, 5).await;
    report.record("invocation.call_export_returns_expected_result", outcome);
}

/// `call_export("nonexistent", …)` surfaces `MissingImport` cleanly
/// — not a wasmtime error, not a panic. Same taxonomy the
/// wasi-command-missing check exercises, at the dynamic-invoke path.
async fn call_export_missing_name_yields_missing_import<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let mut instance = match instantiate_add(runtime).await {
        Ok(i) => i,
        Err(msg) => {
            report
                .record("invocation.call_export_missing_name_yields_missing_import", Outcome::Skipped(msg));
            return;
        }
    };
    let outcome = match instance.call_export("does-not-exist", &[]).await {
        Err(RuntimeError::MissingImport(inner)) => {
            if inner.interface == "does-not-exist" {
                Outcome::Passed
            } else {
                Outcome::Failed(format!("interface name mismatch: {}", inner.interface))
            }
        }
        Ok(_) => Outcome::Failed("nonexistent export succeeded".to_string()),
        Err(other) => Outcome::Failed(format!("expected MissingImport; got {other:?}")),
    };
    report.record("invocation.call_export_missing_name_yields_missing_import", outcome);
}

/// A scalar argument round-trips loss-free through the
/// `Value → wasmtime::Val → Value` marshalling chain. Uses `add(x, 0)
/// = x` as a cheap identity. Guards against translation drift
/// (variant swap, signed-vs-unsigned mixup, width truncation).
async fn call_export_round_trips_scalar_argument<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let instance = match instantiate_add(runtime).await {
        Ok(i) => i,
        Err(msg) => {
            report
                .record("invocation.call_export_round_trips_scalar_argument", Outcome::Skipped(msg));
            return;
        }
    };
    let outcome = call_add(instance, 0xCAFEBABE, 0, 0xCAFEBABE).await;
    report.record("invocation.call_export_round_trips_scalar_argument", outcome);
}

/// Set up the `add` component instance. Split so the several checks
/// that need it don't repeat the setup + Skipped-on-failure
/// boilerplate.
async fn instantiate_add<R: Runtime>(
    runtime: &R,
) -> Result<wasmos_runtime_api::Instance, String> {
    let source = ComponentSource::Bytes {
        bytes: fixtures::add_component(),
        name: Some("add-fixture".into()),
    };
    let component = runtime
        .compile_component(source, Default::default())
        .await
        .map_err(|e| format!("compile prerequisite failed: {e}"))?;
    runtime
        .instantiate(&component, ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()))
        .await
        .map_err(|e| format!("instantiate prerequisite failed: {e}"))
}

/// Call `add(a, b)` on `instance` and confirm the result equals
/// `expected`.
async fn call_add(
    mut instance: wasmos_runtime_api::Instance,
    a: u32,
    b: u32,
    expected: u32,
) -> Outcome {
    match instance.call_export("add", &[Value::U32(a), Value::U32(b)]).await {
        Ok(results) => {
            if results == vec![Value::U32(expected)] {
                Outcome::Passed
            } else {
                Outcome::Failed(format!(
                    "add({a}, {b}) expected [U32({expected})], got {results:?}"
                ))
            }
        }
        Err(e) => Outcome::Failed(format!("add({a}, {b}) failed: {e}")),
    }
}
