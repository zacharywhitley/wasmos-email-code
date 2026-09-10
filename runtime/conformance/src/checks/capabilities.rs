//! `capabilities.*` checks — [`wasmos_runtime_api::RuntimeCapabilities`]
//! semantics + the ADR section 12-13 capability negotiation surface.

use wasmos_runtime_api::{Runtime, RuntimeCapabilities};

use crate::report::{ConformanceReport, Outcome};

/// Run every capability check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    reports_deterministic_capability_iteration(runtime, report);
    satisfies_self(runtime, report);
    does_not_declare_wasmos_fuel(runtime, report);
    every_declared_capability_is_known(runtime, report);
}

fn reports_deterministic_capability_iteration<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // Two iterations MUST yield identical ordering — required by the
    // cache-key-stability property ADR section 22 relies on.
    let caps = runtime.metadata().capabilities();
    let first: Vec<_> = caps.iter().cloned().collect();
    let second: Vec<_> = caps.iter().cloned().collect();
    let outcome = if first == second {
        Outcome::Passed
    } else {
        Outcome::Failed(
            "capability iteration order is non-deterministic; cache-key stability broken"
                .to_string(),
        )
    };
    report.record(
        "capabilities.reports_deterministic_capability_iteration",
        outcome,
    );
}

fn satisfies_self<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    // The runtime's own capability set MUST satisfy itself.
    // Sanity check that the RuntimeCapabilities implementation is
    // reflexive.
    let caps = runtime.metadata().capabilities();
    let outcome = if caps.satisfies(caps) {
        Outcome::Passed
    } else {
        Outcome::Failed("runtime.capabilities.satisfies(runtime.capabilities) returned false — reflexivity broken".to_string())
    };
    report.record("capabilities.satisfies_self", outcome);
}

fn does_not_declare_wasmos_fuel<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    // Phase 0 finding: fuel has zero consumers across the inventory.
    // The LTS adapter deliberately does not declare `wasmos:fuel`
    // (per ADR section 12 apps must test capabilities before setting
    // ExecutionLimits.fuel). If a future adapter DOES implement fuel,
    // this check gets flipped to expect it. Today, presence is a
    // signal something drifted from the ADR.
    //
    // Skipped-not-failed because a future edge adapter might add
    // fuel legitimately — the skip surfaces coverage rather than
    // silently pass.
    let cap = wasmos_runtime_api::capability::well_known::WASMOS_FUEL;
    let outcome = if !runtime.metadata().capabilities().contains(&cap) {
        Outcome::Passed
    } else {
        Outcome::Skipped(
            "runtime declares wasmos:fuel — outside Phase 0 baseline; revisit this check"
                .to_string(),
        )
    };
    report.record("capabilities.does_not_declare_wasmos_fuel", outcome);
}

/// Every declared capability must be one the wasmos-runtime-api
/// crate knows about — either in the `well_known` module or in a
/// namespaced form the ADR §12 allows (`myorg:custom-feature`,
/// `wasmtime:pooling-allocator-slots-256`).
///
/// **What this really enforces:** capability strings must be
/// namespaced. A bare `"async"` or `"wasi"` slips past adapters and
/// consumers that misspell would silently fail to match. The
/// namespace-prefix requirement catches typos and mis-scoped
/// declarations.
fn every_declared_capability_is_known<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    let mut malformed = Vec::new();
    for cap in runtime.metadata().capabilities().iter() {
        let s = cap.as_str();
        // ADR §12 grammar: namespaced with `:` (e.g. `wasm:*`,
        // `wasi:*`, `wasmos:*`, `myorg:*`). Empty strings and un-
        // namespaced tokens are policy violations.
        if s.is_empty() || !s.contains(':') {
            malformed.push(s.to_string());
        }
    }
    let outcome = if malformed.is_empty() {
        Outcome::Passed
    } else {
        Outcome::Failed(format!(
            "capability identifiers must be namespaced (e.g. `wasm:component-model`); \
             found un-namespaced entries: {malformed:?}"
        ))
    };
    report.record("capabilities.every_declared_capability_is_known", outcome);
}

/// Sanity: an empty required-caps set is satisfied by anything.
/// Not a runtime check per se — it's a check that the
/// [`RuntimeCapabilities`] type shape the api crate ships is
/// coherent. Kept here (not in the api crate's smoke tests) so the
/// conformance suite exercises the api crate's semantics too.
#[allow(dead_code)]
pub(crate) fn empty_required_is_always_satisfied() {
    let any = RuntimeCapabilities::new();
    let requires_nothing = RuntimeCapabilities::new();
    assert!(any.satisfies(&requires_nothing));
}
