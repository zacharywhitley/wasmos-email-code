//! `preemption.*` checks — cooperative preemption via
//! yield-injection (ADR-0029 Phase 6.10 D1 / `wasmos:cooperative-
//! preemption` capability).
//!
//! Adapters that declare the capability MUST pass every check
//! in this module; adapters that don't declare it SKIP cleanly
//! (per-check gate on `WASMOS_COOPERATIVE_PREEMPTION`). Same
//! partial-capability discipline as `shared_memory.*` +
//! `compile_cache.*`.
//!
//! ## Coverage
//!
//! Session 1 landed the metadata + capability-negotiation
//! shape check. Session 3 (2026-08-30) adds the three
//! positive-path checks:
//!
//! * `preemption.always_continue_completes_the_guest_call` —
//!   `AlwaysContinue` handler + a yielding guest that returns
//!   normally; expect `PreemptionOutcome::Completed`.
//! * `preemption.request_freeze_yields_preempted_outcome` —
//!   `FreezeAfterN(3)` handler + a guest that yields 10 times;
//!   expect `PreemptionOutcome::Preempted` (freezes on the 4th
//!   yield).
//! * `preemption.non_preemption_trap_yields_trapped_outcome` —
//!   guest that yields once then hits `unreachable`; expect
//!   `PreemptionOutcome::Trapped(err)`, NOT `Preempted`.

use wasmos_runtime_api::capability::well_known::WASMOS_COOPERATIVE_PREEMPTION;
use wasmos_runtime_api::preemption::{AlwaysContinue, FreezeAfterN, PreemptionOutcome};
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, RuntimeError, Value};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every preemption check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    reports_cooperative_preemption_capability(runtime, report);
    always_continue_completes_the_guest_call(runtime, report).await;
    request_freeze_yields_preempted_outcome(runtime, report).await;
    non_preemption_trap_yields_trapped_outcome(runtime, report).await;
}

/// Metadata check: adapters that support cooperative preemption
/// declare `wasmos:cooperative-preemption`; adapters that don't
/// omit the capability. Same pattern as `metadata.reports_shared_
/// memory_capability` — no failure either way; the check
/// records `Passed` when declared and `Skipped` when not.
fn reports_cooperative_preemption_capability<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let outcome = if runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_COOPERATIVE_PREEMPTION)
    {
        Outcome::Passed
    } else {
        Outcome::Skipped(
            "runtime does not declare wasmos:cooperative-preemption — permitted (optional; \
             wasm-continuity is the current sole consumer of the primitive)"
                .to_string(),
        )
    };
    report.record(
        "preemption.reports_cooperative_preemption_capability",
        outcome,
    );
}

/// **Adapter-facing helper.** Verify an unavailable-preemption
/// error has the expected shape — CapabilityUnavailable naming
/// `wasmos:cooperative-preemption`. Used by adapter tests that
/// exercise `install_preemption_handler` /
/// `call_export_preemptible` on an instance without a preemption
/// slot.
pub fn assert_preemption_unavailable(err: &RuntimeError, context: &str) {
    match err {
        RuntimeError::CapabilityUnavailable(ce) => {
            assert_eq!(
                ce.required, WASMOS_COOPERATIVE_PREEMPTION,
                "{context}: expected CapabilityUnavailable for wasmos:cooperative-preemption, \
                 got required={:?}",
                ce.required,
            );
        }
        other => panic!("{context}: expected RuntimeError::CapabilityUnavailable, got {other:?}"),
    }
}

/// Positive-path: an `AlwaysContinue` handler + a guest that
/// yields N times should return `PreemptionOutcome::Completed`
/// with the guest's declared return value.
///
/// Uses [`fixtures::preemption_yield_component`] which exports
/// `count(iters: u32) -> u32` and imports
/// `demo:yield/hook.yield`.
async fn always_continue_completes_the_guest_call<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let name = "preemption.always_continue_completes_the_guest_call";
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_COOPERATIVE_PREEMPTION)
    {
        report.record(
            name,
            Outcome::Skipped("runtime does not declare wasmos:cooperative-preemption".to_string()),
        );
        return;
    }

    let source = ComponentSource::Bytes {
        bytes: fixtures::preemption_yield_component(),
        name: Some("preemption-yield".into()),
    };
    let compiled = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => c,
        Err(e) => {
            report.record(name, Outcome::Skipped(format!("compile prerequisite: {e}")));
            return;
        }
    };
    let ctx = ExecutionContext::new().with_preemption_slot("demo:yield/hook", "yield");
    let mut instance = match runtime.instantiate(&compiled, ctx).await {
        Ok(i) => i,
        Err(e) => {
            report.record(
                name,
                Outcome::Skipped(format!("instantiate prerequisite: {e}")),
            );
            return;
        }
    };
    if let Err(e) = instance
        .install_preemption_handler("demo:yield/hook", "yield", AlwaysContinue)
        .await
    {
        report.record(
            name,
            Outcome::Failed(format!("install_preemption_handler failed: {e}")),
        );
        return;
    }
    let outcome = match instance
        .call_export_preemptible("count", &[Value::U32(5)])
        .await
    {
        Ok(o) => o,
        Err(e) => {
            report.record(
                name,
                Outcome::Failed(format!(
                    "call_export_preemptible errored (should have returned Ok(Completed)): {e}"
                )),
            );
            return;
        }
    };
    let outcome_out = match outcome {
        PreemptionOutcome::Completed(vs) => {
            if vs == vec![Value::U32(5)] {
                Outcome::Passed
            } else {
                Outcome::Failed(format!(
                    "expected Completed([U32(5)]) after count(5) under AlwaysContinue; \
                     got Completed({vs:?})"
                ))
            }
        }
        PreemptionOutcome::Preempted => Outcome::Failed(
            "AlwaysContinue handler yielded Preempted — trampoline should \
             have returned Continue on every yield"
                .to_string(),
        ),
        PreemptionOutcome::Trapped(e) => Outcome::Failed(format!(
            "AlwaysContinue on a valid guest yielded Trapped({e}) — should have \
             returned Completed"
        )),
    };
    report.record(name, outcome_out);
}

/// Positive-path: a `FreezeAfterN(3)` handler on a guest that
/// yields 10 times should return `PreemptionOutcome::Preempted`
/// (the handler freezes on the 4th yield after 3 Continues).
async fn request_freeze_yields_preempted_outcome<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let name = "preemption.request_freeze_yields_preempted_outcome";
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_COOPERATIVE_PREEMPTION)
    {
        report.record(
            name,
            Outcome::Skipped("runtime does not declare wasmos:cooperative-preemption".to_string()),
        );
        return;
    }

    let source = ComponentSource::Bytes {
        bytes: fixtures::preemption_yield_component(),
        name: Some("preemption-yield-freeze".into()),
    };
    let compiled = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => c,
        Err(e) => {
            report.record(name, Outcome::Skipped(format!("compile prerequisite: {e}")));
            return;
        }
    };
    let ctx = ExecutionContext::new().with_preemption_slot("demo:yield/hook", "yield");
    let mut instance = match runtime.instantiate(&compiled, ctx).await {
        Ok(i) => i,
        Err(e) => {
            report.record(
                name,
                Outcome::Skipped(format!("instantiate prerequisite: {e}")),
            );
            return;
        }
    };
    if let Err(e) = instance
        .install_preemption_handler("demo:yield/hook", "yield", FreezeAfterN::new(3))
        .await
    {
        report.record(
            name,
            Outcome::Failed(format!("install_preemption_handler failed: {e}")),
        );
        return;
    }
    let outcome = match instance
        .call_export_preemptible("count", &[Value::U32(10)])
        .await
    {
        Ok(o) => o,
        Err(e) => {
            report.record(
                name,
                Outcome::Failed(format!("call_export_preemptible errored: {e}")),
            );
            return;
        }
    };
    let outcome_out = match outcome {
        PreemptionOutcome::Preempted => Outcome::Passed,
        PreemptionOutcome::Completed(vs) => Outcome::Failed(format!(
            "FreezeAfterN(3) on 10-iter guest yielded Completed({vs:?}) — should have \
             yielded Preempted on the 4th yield"
        )),
        PreemptionOutcome::Trapped(e) => Outcome::Failed(format!(
            "FreezeAfterN(3) on a valid guest yielded Trapped({e}) — the freeze-trap \
             should have been caught + surfaced as Preempted; a Trapped here means \
             the adapter's typed-trap downcast is missing or wrong"
        )),
    };
    report.record(name, outcome_out);
}

/// Positive-path: a guest that hits `unreachable` for a
/// non-preemption reason should return
/// `PreemptionOutcome::Trapped(err)`, NOT `Preempted`. This
/// validates the adapter's typed-trap downcast catches only
/// the preemption-flavour trap, not every trap.
async fn non_preemption_trap_yields_trapped_outcome<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    let name = "preemption.non_preemption_trap_yields_trapped_outcome";
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_COOPERATIVE_PREEMPTION)
    {
        report.record(
            name,
            Outcome::Skipped("runtime does not declare wasmos:cooperative-preemption".to_string()),
        );
        return;
    }

    let source = ComponentSource::Bytes {
        bytes: fixtures::preemption_trap_component(),
        name: Some("preemption-trap".into()),
    };
    let compiled = match runtime.compile_component(source, Default::default()).await {
        Ok(c) => c,
        Err(e) => {
            report.record(name, Outcome::Skipped(format!("compile prerequisite: {e}")));
            return;
        }
    };
    let ctx = ExecutionContext::new().with_preemption_slot("demo:yield/hook", "yield");
    let mut instance = match runtime.instantiate(&compiled, ctx).await {
        Ok(i) => i,
        Err(e) => {
            report.record(
                name,
                Outcome::Skipped(format!("instantiate prerequisite: {e}")),
            );
            return;
        }
    };
    if let Err(e) = instance
        .install_preemption_handler("demo:yield/hook", "yield", AlwaysContinue)
        .await
    {
        report.record(
            name,
            Outcome::Failed(format!("install_preemption_handler failed: {e}")),
        );
        return;
    }
    let outcome = match instance.call_export_preemptible("trap", &[]).await {
        Ok(o) => o,
        Err(e) => {
            report.record(
                name,
                Outcome::Failed(format!(
                    "call_export_preemptible errored (should have returned Ok(Trapped)): {e}"
                )),
            );
            return;
        }
    };
    let outcome_out = match outcome {
        PreemptionOutcome::Trapped(err) => {
            let msg = err.to_string();
            if msg.is_empty() {
                Outcome::Failed("Trapped(err) with empty error message".to_string())
            } else {
                Outcome::Passed
            }
        }
        PreemptionOutcome::Preempted => Outcome::Failed(
            "unreachable-trapping guest yielded Preempted — adapter's downcast is \
             catching non-preemption traps as if they were preemption-requested"
                .to_string(),
        ),
        PreemptionOutcome::Completed(vs) => Outcome::Failed(format!(
            "unreachable-trapping guest yielded Completed({vs:?}) — the trap \
             should have propagated as Trapped(err)"
        )),
    };
    report.record(name, outcome_out);
}
