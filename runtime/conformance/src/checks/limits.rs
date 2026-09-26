//! `limits.*` checks — [`wasmos_runtime_api::ExecutionLimits`]
//! enforcement (ADR §19).
//!
//! A runtime that declares
//! [`wasmos_runtime_api::capability::well_known::WASMOS_RESOURCE_LIMITS`]
//! MUST actually enforce the memory/table caps. This category
//! catches the "declared but never enforced" bug (ADR §12 warns
//! against it explicitly).
//!
//! Fuel + execution deadline checks land here too, guarded on the
//! corresponding capability being declared. A runtime that doesn't
//! declare `wasmos:fuel` skips the fuel check cleanly — the check
//! isn't a failure for that runtime, and the report reflects it.

use std::time::Duration;

use wasmos_runtime_api::capability::well_known::{
    WASMOS_EPOCH_INTERRUPTION, WASMOS_RESOURCE_LIMITS,
};
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, RuntimeError, Value};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every limits check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    memory_growth_is_bounded_when_capped(runtime, report).await;
    memory_growth_succeeds_when_uncapped(runtime, report).await;
    execution_deadline_traps_infinite_spin(runtime, report).await;
}

/// Verify that setting a low memory-bytes cap actually stops the
/// guest from growing linear memory past it. The fixture attempts
/// to grow by many pages; if the cap is honoured, `memory.grow`
/// returns `-1`.
async fn memory_growth_is_bounded_when_capped<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // Skip if the runtime doesn't declare it will enforce limits —
    // the check would be a false failure.
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_RESOURCE_LIMITS)
    {
        report.record(
            "limits.memory_growth_is_bounded_when_capped",
            Outcome::Skipped(
                "runtime does not declare wasmos:resource-limits capability".to_string(),
            ),
        );
        return;
    }

    let source = ComponentSource::Bytes {
        bytes: fixtures::memory_grow_component(),
        name: Some("memory-grow-capped".into()),
    };
    let component = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => c,
        Err(e) => {
            report.record(
                "limits.memory_growth_is_bounded_when_capped",
                Outcome::Skipped(format!("compile prerequisite failed: {e}")),
            );
            return;
        }
    };

    // Cap at 128 KiB. The fixture starts with 1 page (64 KiB) and
    // tries to grow by 32 pages (2 MiB). Under the cap, the grow
    // must fail (return -1).
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_memory_limit(128 * 1024);
    let mut instance = match runtime.instantiate(&component, ctx).await {
        Ok(i) => i,
        Err(e) => {
            report.record(
                "limits.memory_growth_is_bounded_when_capped",
                Outcome::Skipped(format!("instantiate prerequisite failed: {e}")),
            );
            return;
        }
    };

    let outcome = match instance.call_export("grow", &[Value::U32(32)]).await {
        Ok(results) => match results.as_slice() {
            [Value::S32(-1)] => Outcome::Passed,
            [Value::S32(previous)] => Outcome::Failed(format!(
                "guest.grow(32) should have failed (returned -1) under a 128 KiB memory cap; \
                 got previous={previous}"
            )),
            other => Outcome::Failed(format!("unexpected result shape from grow: {other:?}")),
        },
        Err(e) => Outcome::Failed(format!("call_export(grow) failed: {e}")),
    };
    report.record("limits.memory_growth_is_bounded_when_capped", outcome);
}

/// Verify that with NO memory cap, the same fixture successfully
/// grows — proves the limits check above isn't spuriously passing
/// because of some other reason (e.g. the fixture always failing).
async fn memory_growth_succeeds_when_uncapped<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let source = ComponentSource::Bytes {
        bytes: fixtures::memory_grow_component(),
        name: Some("memory-grow-uncapped".into()),
    };
    let component = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => c,
        Err(e) => {
            report.record(
                "limits.memory_growth_succeeds_when_uncapped",
                Outcome::Skipped(format!("compile prerequisite failed: {e}")),
            );
            return;
        }
    };

    // No memory limit. Grow by 2 pages — should succeed and return
    // the previous page count (1).
    let ctx = ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed());
    let mut instance = match runtime.instantiate(&component, ctx).await {
        Ok(i) => i,
        Err(e) => {
            report.record(
                "limits.memory_growth_succeeds_when_uncapped",
                Outcome::Skipped(format!("instantiate prerequisite failed: {e}")),
            );
            return;
        }
    };

    // Growth semantics: `memory.grow` returns the previous size in
    // pages, or -1 on failure. The exact previous size depends on
    // the adapter's per-instantiation memory setup:
    //
    // - wasmtime allocates exactly the declared initial (1 page for
    //   the fixture) and returns previous=1.
    // - wasmcm-runtime (wamr-cm's CM layer) allocates one additional
    //   page during instantiation — for canonical-ABI shadow stack
    //   / realloc scratch — and returns previous=2 for the same
    //   fixture.
    //
    // Both behaviours honour the wasm spec ("at least N initial
    // pages"). The check's core question is "does growth succeed" —
    // any non-negative previous-size answers yes.
    // Documented under second-adapter arc friction-ledger entry #6.
    let outcome = match instance.call_export("grow", &[Value::U32(2)]).await {
        Ok(results) => match results.as_slice() {
            [Value::S32(prev)] if *prev >= 1 => Outcome::Passed,
            [Value::S32(-1)] => Outcome::Failed(
                "guest.grow(2) failed with no memory cap set — the runtime is denying \
                 growth that should succeed"
                    .to_string(),
            ),
            [Value::S32(0)] => Outcome::Failed(
                "guest.grow(2) returned 0 — implies previous size was 0, i.e. the memory \
                 declaration was ignored at instantiate time. Not a growth failure but \
                 a memory-setup regression."
                    .to_string(),
            ),
            other => Outcome::Failed(format!("unexpected result shape from grow: {other:?}")),
        },
        Err(e) => Outcome::Failed(format!("call_export(grow) failed: {e}")),
    };
    report.record("limits.memory_growth_succeeds_when_uncapped", outcome);
}

/// Verify that setting a short `execution_deadline` traps an infinite
/// loop within a bounded time. Without deadline enforcement this
/// test would hang forever (or until the test-runner timeout kills
/// it) — the wait-for-completion is bounded to a small multiple of
/// the configured deadline so a broken adapter fails loudly rather
/// than hanging CI.
async fn execution_deadline_traps_infinite_spin<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // Skip if the runtime doesn't declare deadline enforcement.
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_EPOCH_INTERRUPTION)
    {
        report.record(
            "limits.execution_deadline_traps_infinite_spin",
            Outcome::Skipped(
                "runtime does not declare wasmos:epoch-interruption capability".to_string(),
            ),
        );
        return;
    }

    let source = ComponentSource::Bytes {
        bytes: fixtures::infinite_spin_component(),
        name: Some("spin-with-deadline".into()),
    };
    let component = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => c,
        Err(e) => {
            report.record(
                "limits.execution_deadline_traps_infinite_spin",
                Outcome::Skipped(format!("compile prerequisite failed: {e}")),
            );
            return;
        }
    };

    // 250 ms deadline. The overall test-runner-visible timeout below
    // is 5 s — 20x buffer catches any deadline off-by-far bug
    // without hanging CI on a broken adapter.
    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_deadline(Duration::from_millis(250));
    let mut instance = match runtime.instantiate(&component, ctx).await {
        Ok(i) => i,
        Err(e) => {
            report.record(
                "limits.execution_deadline_traps_infinite_spin",
                Outcome::Skipped(format!("instantiate prerequisite failed: {e}")),
            );
            return;
        }
    };

    let call = instance.call_export("spin", &[]);
    let outcome = match tokio::time::timeout(Duration::from_secs(5), call).await {
        Err(_) => Outcome::Failed(
            "guest.spin() did not trap within 5s of a 250ms deadline — deadline enforcement is broken (adapter hangs forever)"
                .to_string(),
        ),
        Ok(Ok(_)) => Outcome::Failed(
            "guest.spin() returned Ok — an infinite loop should have surfaced as a trap"
                .to_string(),
        ),
        // Any error surfaces "the deadline fired and the guest was
        // interrupted" — ideally a Trap, but Internal (wasmtime's
        // epoch trap surfacing through Internal) counts. What we're
        // guarding against is Ok / infinite hang.
        Ok(Err(RuntimeError::Trap(_))) => Outcome::Passed,
        Ok(Err(RuntimeError::Internal(_))) => Outcome::Passed,
        Ok(Err(other)) => Outcome::Failed(format!(
            "expected Trap or Internal from deadline; got {other:?}"
        )),
    };
    report.record("limits.execution_deadline_traps_infinite_spin", outcome);
}
