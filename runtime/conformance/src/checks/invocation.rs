//! `invocation.*` checks — [`wasmos_runtime_api::Instance`] method
//! surface. Phase 3 covers the negative path (empty guest → clean
//! `MissingImport`); positive-path checks land at Phase 3b once the
//! fixture crate builds real cargo-component guests.

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{
    ComponentSource, CoreImportFn, CoreImports, CoreValue, ExecutionContext, Runtime, RuntimeError,
    RuntimeResult, Value,
};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every invocation check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    call_wasi_command_on_empty_guest_missing_import(runtime, report).await;
    call_export_returns_expected_result(runtime, report).await;
    call_export_missing_name_yields_missing_import(runtime, report).await;
    call_export_round_trips_scalar_argument(runtime, report).await;
    export_handle_round_trips(runtime, report).await;
    call_function_round_trips_core_module_i32(runtime, report).await;
    call_function_round_trips_core_module_i64(runtime, report).await;
    call_function_missing_name_yields_missing_import(runtime, report).await;
    core_imports_dispatch_to_registered_host_fn(runtime, report).await;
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
    // The runtime MUST surface this cleanly — as one of:
    //   - `RuntimeError::MissingImport { interface: "wasi:cli/run@0.2.0", method: "run" }`
    //     (wasmtime path — adapter has WASI wired and reports the
    //     specific missing symbol at call time)
    //   - `RuntimeError::CapabilityUnavailable { required: <wasi:*> }`
    //     (adapters that don't ship WASI at all — the wamr-cm path,
    //     per second-adapter arc Slice 4 friction-ledger entry #5.
    //     Reporting capability unavailability at construction time
    //     is architecturally more honest than a per-call MissingImport
    //     that echoes a symbol the adapter never wired anyway.)
    //
    // NOT accepted: a wasmtime trap, a panic, or any other RuntimeError
    // variant.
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
        Err(RuntimeError::CapabilityUnavailable(inner))
            if inner.required.as_str().starts_with("wasi:") =>
        {
            // Adapter honestly reports "no WASI wiring here" —
            // acceptable per Slice 4 friction-ledger #5 resolution.
            Outcome::Passed
        }
        Err(other) => Outcome::Failed(format!(
            "expected RuntimeError::MissingImport OR CapabilityUnavailable(wasi:*); got {other:?}"
        )),
    };
    report.record(
        "invocation.call_wasi_command_on_empty_guest_missing_import",
        outcome,
    );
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
            report.record(
                "invocation.call_export_returns_expected_result",
                Outcome::Skipped(msg),
            );
            return;
        }
    };
    let outcome = call_add(instance, 2, 3, 5).await;
    report.record("invocation.call_export_returns_expected_result", outcome);
}

/// `call_export("nonexistent", …)` surfaces `MissingImport` cleanly
/// — not a wasmtime error, not a panic. Same taxonomy the
/// wasi-command-missing check exercises, at the dynamic-invoke path.
///
/// Per ADR-0034 (adapter capability-taxonomy): adapters that ship
/// `instantiate_add`-shape but do not wire `call_export` at all may
/// legitimately answer with `CapabilityUnavailable` rather than
/// `MissingImport` — the ADR corollary explicitly permits BOTH
/// variants when the caller's catch is "adapter can't do the thing."
/// Dual-accept both here so a future stub-adapter's honest refusal
/// doesn't spuriously fail the check.
async fn call_export_missing_name_yields_missing_import<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let mut instance = match instantiate_add(runtime).await {
        Ok(i) => i,
        Err(msg) => {
            report.record(
                "invocation.call_export_missing_name_yields_missing_import",
                Outcome::Skipped(msg),
            );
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
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            // ADR-0034: adapter honestly declares no call_export
            // wiring. Semantically parallel to the wasi-command
            // check's dual-accept above.
            Outcome::Passed
        }
        Ok(_) => Outcome::Failed("nonexistent export succeeded".to_string()),
        Err(other) => Outcome::Failed(format!(
            "expected MissingImport OR CapabilityUnavailable; got {other:?}"
        )),
    };
    report.record(
        "invocation.call_export_missing_name_yields_missing_import",
        outcome,
    );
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
            report.record(
                "invocation.call_export_round_trips_scalar_argument",
                Outcome::Skipped(msg),
            );
            return;
        }
    };
    let outcome = call_add(instance, 0xCAFEBABE, 0, 0xCAFEBABE).await;
    report.record(
        "invocation.call_export_round_trips_scalar_argument",
        outcome,
    );
}

/// `get_export` + `call_export_handle` round-trips: lookup once,
/// invoke twice with different args, results correct both times.
/// Guards adapters that override the ExportHandle default (v48 +
/// edge) — the synthetic-handle default would trivially pass
/// because it just delegates to `call_export`.
async fn export_handle_round_trips<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let mut instance = match instantiate_add(runtime).await {
        Ok(i) => i,
        Err(msg) => {
            report.record(
                "invocation.export_handle_round_trips",
                Outcome::Skipped(msg),
            );
            return;
        }
    };
    let handle = match instance.get_export("add").await {
        Ok(h) => h,
        Err(e) => {
            report.record(
                "invocation.export_handle_round_trips",
                Outcome::Failed(format!("get_export failed: {e}")),
            );
            return;
        }
    };
    // First invocation.
    let out1 = match instance
        .call_export_handle(&handle, &[Value::U32(10), Value::U32(20)])
        .await
    {
        Ok(v) => v,
        Err(e) => {
            report.record(
                "invocation.export_handle_round_trips",
                Outcome::Failed(format!("first call_export_handle failed: {e}")),
            );
            return;
        }
    };
    if out1 != vec![Value::U32(30)] {
        report.record(
            "invocation.export_handle_round_trips",
            Outcome::Failed(format!("first call returned {out1:?}, expected [U32(30)]")),
        );
        return;
    }
    // Second invocation on the SAME handle — proves lookup-once/
    // call-many works.
    let out2 = match instance
        .call_export_handle(&handle, &[Value::U32(1), Value::U32(2)])
        .await
    {
        Ok(v) => v,
        Err(e) => {
            report.record(
                "invocation.export_handle_round_trips",
                Outcome::Failed(format!("second call_export_handle failed: {e}")),
            );
            return;
        }
    };
    if out2 != vec![Value::U32(3)] {
        report.record(
            "invocation.export_handle_round_trips",
            Outcome::Failed(format!("second call returned {out2:?}, expected [U32(3)]")),
        );
        return;
    }
    report.record("invocation.export_handle_round_trips", Outcome::Passed);
}

/// Set up the `add` component instance. Split so the several checks
/// that need it don't repeat the setup + Skipped-on-failure
/// boilerplate.
async fn instantiate_add<R: Runtime>(runtime: &R) -> Result<wasmos_runtime_api::Instance, String> {
    let source = ComponentSource::Bytes {
        bytes: fixtures::add_component(),
        name: Some("add-fixture".into()),
    };
    let component = runtime
        .compile_component(source, Default::default())
        .await
        .map_err(|e| format!("compile prerequisite failed: {e}"))?;
    runtime
        .instantiate(
            &component,
            ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed()),
        )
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
    match instance
        .call_export("add", &[Value::U32(a), Value::U32(b)])
        .await
    {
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

// ─── Phase 6.5 — core-module direct-call primitive checks ──────────

async fn call_function_round_trips_core_module_i32<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let source = ComponentSource::Bytes {
        bytes: fixtures::add_module(),
        name: Some("add-module".into()),
    };
    let module = match runtime.compile_module(source, Default::default()).await {
        Ok(m) => m,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "invocation.call_function_round_trips_core_module_i32",
                Outcome::Skipped("runtime does not support core modules; skipping".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "invocation.call_function_round_trips_core_module_i32",
                Outcome::Failed(format!("compile add_module: {e}")),
            );
            return;
        }
    };

    let mut instance = match runtime
        .instantiate_module(&module, ExecutionContext::new())
        .await
    {
        Ok(i) => i,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "invocation.call_function_round_trips_core_module_i32",
                Outcome::Skipped(
                    "runtime supports compile_module but not instantiate_module".to_string(),
                ),
            );
            return;
        }
        Err(e) => {
            report.record(
                "invocation.call_function_round_trips_core_module_i32",
                Outcome::Failed(format!("instantiate add_module: {e}")),
            );
            return;
        }
    };

    let outcome = match instance
        .call_function("add", &[CoreValue::I32(2), CoreValue::I32(5)])
        .await
    {
        Ok(results) => match results.as_slice() {
            [CoreValue::I32(7)] => Outcome::Passed,
            other => Outcome::Failed(format!("add(2, 5) expected [I32(7)], got {other:?}")),
        },
        Err(e) => Outcome::Failed(format!("call_function add: {e}")),
    };
    report.record(
        "invocation.call_function_round_trips_core_module_i32",
        outcome,
    );
}

async fn call_function_round_trips_core_module_i64<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let source = ComponentSource::Bytes {
        bytes: fixtures::add_module(),
        name: Some("add-module-mul".into()),
    };
    let module = match runtime.compile_module(source, Default::default()).await {
        Ok(m) => m,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "invocation.call_function_round_trips_core_module_i64",
                Outcome::Skipped("no core-module support".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "invocation.call_function_round_trips_core_module_i64",
                Outcome::Failed(format!("compile: {e}")),
            );
            return;
        }
    };
    let mut instance = match runtime
        .instantiate_module(&module, ExecutionContext::new())
        .await
    {
        Ok(i) => i,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "invocation.call_function_round_trips_core_module_i64",
                Outcome::Skipped("no instantiate_module".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "invocation.call_function_round_trips_core_module_i64",
                Outcome::Failed(format!("instantiate: {e}")),
            );
            return;
        }
    };
    // Big enough to require i64 (would overflow i32).
    let outcome = match instance
        .call_function(
            "mul",
            &[CoreValue::I64(1_000_000), CoreValue::I64(1_000_000)],
        )
        .await
    {
        Ok(results) => match results.as_slice() {
            [CoreValue::I64(1_000_000_000_000)] => Outcome::Passed,
            other => Outcome::Failed(format!("mul expected [I64(1e12)], got {other:?}")),
        },
        Err(e) => Outcome::Failed(format!("call_function mul: {e}")),
    };
    report.record(
        "invocation.call_function_round_trips_core_module_i64",
        outcome,
    );
}

async fn call_function_missing_name_yields_missing_import<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let source = ComponentSource::Bytes {
        bytes: fixtures::add_module(),
        name: Some("add-module-missing".into()),
    };
    let module = match runtime.compile_module(source, Default::default()).await {
        Ok(m) => m,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "invocation.call_function_missing_name_yields_missing_import",
                Outcome::Skipped("no core-module support".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "invocation.call_function_missing_name_yields_missing_import",
                Outcome::Failed(format!("compile: {e}")),
            );
            return;
        }
    };
    let mut instance = match runtime
        .instantiate_module(&module, ExecutionContext::new())
        .await
    {
        Ok(i) => i,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "invocation.call_function_missing_name_yields_missing_import",
                Outcome::Skipped("no instantiate_module".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "invocation.call_function_missing_name_yields_missing_import",
                Outcome::Failed(format!("instantiate: {e}")),
            );
            return;
        }
    };
    // ADR-0034: dual-accept MissingImport OR CapabilityUnavailable.
    // The outer `instantiate_module` succeeded, so the adapter ships
    // core-module instantiation, but `call_function` may still be
    // gated separately per the capability-taxonomy convention. A
    // future stub-adapter that only wires instantiate would return
    // CU here; that is an honest refusal, not a bug.
    let outcome = match instance.call_function("nonexistent", &[]).await {
        Err(RuntimeError::MissingImport(_)) => Outcome::Passed,
        Err(RuntimeError::CapabilityUnavailable(_)) => Outcome::Passed,
        Err(e) => Outcome::Failed(format!(
            "expected MissingImport OR CapabilityUnavailable, got {e:?}"
        )),
        Ok(vals) => Outcome::Failed(format!("expected error, got Ok({vals:?})")),
    };
    report.record(
        "invocation.call_function_missing_name_yields_missing_import",
        outcome,
    );
}

/// Phase 6.5.a — a core module IMPORTS a host fn, calls it during
/// execution; the abstraction wires `CoreImports` handlers into the
/// module linker. Exercises the full lift+dispatch+lower round-trip
/// on the host-imports side of `instantiate_module`.
async fn core_imports_dispatch_to_registered_host_fn<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    struct DoubleFn;
    #[async_trait]
    impl CoreImportFn for DoubleFn {
        async fn call(
            &self,
            _ctx: &mut wasmos_runtime_api::CoreImportContext<'_>,
            args: Vec<CoreValue>,
        ) -> RuntimeResult<Vec<CoreValue>> {
            match args.as_slice() {
                [CoreValue::I32(x)] => Ok(vec![CoreValue::I32(x.wrapping_mul(2))]),
                other => Err(RuntimeError::msg(format!(
                    "double: expected [I32(_)], got {other:?}"
                ))),
            }
        }
    }

    let source = ComponentSource::Bytes {
        bytes: fixtures::calls_import_module(),
        name: Some("calls-import".into()),
    };
    let module = match runtime.compile_module(source, Default::default()).await {
        Ok(m) => m,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "invocation.core_imports_dispatch_to_registered_host_fn",
                Outcome::Skipped("no core-module support".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "invocation.core_imports_dispatch_to_registered_host_fn",
                Outcome::Failed(format!("compile: {e}")),
            );
            return;
        }
    };

    let imports = CoreImports::new().register("env", "double", Arc::new(DoubleFn));

    let mut instance = match runtime
        .instantiate_module(&module, ExecutionContext::new().with_core_imports(imports))
        .await
    {
        Ok(i) => i,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "invocation.core_imports_dispatch_to_registered_host_fn",
                Outcome::Skipped("no instantiate_module".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "invocation.core_imports_dispatch_to_registered_host_fn",
                Outcome::Failed(format!("instantiate: {e}")),
            );
            return;
        }
    };

    let outcome = match instance
        .call_function("call-double", &[CoreValue::I32(21)])
        .await
    {
        Ok(results) => match results.as_slice() {
            [CoreValue::I32(42)] => Outcome::Passed,
            other => Outcome::Failed(format!("call-double(21) expected [I32(42)], got {other:?}")),
        },
        Err(e) => Outcome::Failed(format!("call-double failed: {e}")),
    };
    report.record(
        "invocation.core_imports_dispatch_to_registered_host_fn",
        outcome,
    );
}
