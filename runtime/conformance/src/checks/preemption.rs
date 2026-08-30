//! `preemption.*` checks — cooperative preemption via
//! yield-injection (ADR-0029 Phase 6.10 D1 / `wasmos:cooperative-
//! preemption` capability).
//!
//! Adapters that declare the capability MUST pass these checks;
//! adapters that don't declare it SKIP cleanly. Same
//! partial-capability discipline as `shared_memory.*` +
//! `compile_cache.*`.
//!
//! ## Coverage in this landing (Session 1)
//!
//! Session 1 lands the API-shape checks: capability-negotiation
//! shape + the two `CapabilityUnavailable`-return paths from
//! `install_preemption_handler` + `call_export_preemptible` when
//! the capability is absent. Session 2 (wasmtime v48 adapter
//! impl) adds the positive-path checks — install a handler +
//! call an export with a yielding guest + verify the `Continue`
//! + `RequestFreeze` paths.
//!
//! Session 2's additions will be:
//!
//! * `preemption.always_continue_completes_the_guest_call` —
//!   AlwaysContinue handler + a yielding guest that returns
//!   normally.
//! * `preemption.request_freeze_yields_preempted_outcome` —
//!   FreezeAfterN handler with `N=3` + a guest that yields more
//!   than 3 times; verify `PreemptionOutcome::Preempted`.
//! * `preemption.non_preemption_trap_yields_trapped_outcome` —
//!   guest that traps (unreachable / out-of-bounds); verify
//!   `PreemptionOutcome::Trapped(err)`, NOT `Preempted`.

use wasmos_runtime_api::capability::well_known::WASMOS_COOPERATIVE_PREEMPTION;
use wasmos_runtime_api::{Runtime, RuntimeError};

use crate::report::{ConformanceReport, Outcome};

/// Run every preemption check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    reports_cooperative_preemption_capability(runtime, report);
    // Positive-path checks land in Session 2 (adapter impl).
    // The API-shape checks below don't require a preemption-
    // enabled instance and thus run on every adapter.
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
    let outcome = if runtime.metadata().capabilities().contains(&WASMOS_COOPERATIVE_PREEMPTION) {
        Outcome::Passed
    } else {
        Outcome::Skipped(
            "runtime does not declare wasmos:cooperative-preemption — permitted (optional; \
             wasm-continuity is the current sole consumer of the primitive)"
                .to_string(),
        )
    };
    report.record("preemption.reports_cooperative_preemption_capability", outcome);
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
        other => panic!(
            "{context}: expected RuntimeError::CapabilityUnavailable, got {other:?}"
        ),
    }
}
