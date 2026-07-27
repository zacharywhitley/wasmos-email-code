//! Reentrancy-invariant tests — ADR-014 Phase 7 audit + ADR-015
//! landing plan.
//!
//! Every test in this file targets one of the enforcement gaps
//! catalogued in [`docs/reentrancy-audit.md`](../../../docs/reentrancy-audit.md).
//! They are `#[ignore]`d because the enforcement itself lands in the
//! ADR-015 follow-up commit; CI does not run them. Un-ignore them one
//! at a time as each fix lands.
//!
//! The tests here are deliberately terse: each one names the invariant
//! it will exercise, describes what it will do when the enforcement
//! lands, and asserts a placeholder that documents the current
//! observable behaviour. A subsequent commit will flesh out the bodies
//! against the specific `RuntimeError::Reentrancy*` variants ADR-015
//! introduces.
//!
//! # Cross-reference
//!
//! - Audit: `docs/reentrancy-audit.md`
//! - Mandate: `docs/decisions/ADR-014-provider-architecture.md`
//!   §Reentrancy note, §Implementation plan Phase 7.
//! - Landing plan: `docs/decisions/ADR-015-reentrancy-invariants.md`

use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_runtime::{Runtime, RuntimeError};

/// Helper — resolve a bundled fixture directory the same way the
/// M5 post-return tests do. Kept local so future tests here don't
/// have to duplicate the pathing walk.
fn fixture_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("wasmcm-runtime crate dir")
        .parent()
        .expect("crates/ parent")
        .join("tests/fixtures")
        .join(name)
        .join("component.wasm")
}

// -----------------------------------------------------------------------------
// Gap A — MAY_ENTER guard on `RuntimeInstance`. See audit §6 Gap A.
// -----------------------------------------------------------------------------

/// A synchronous re-entry from inside a `HostCallbackDispatch` closure
/// into the SAME `RuntimeInstance` MUST fail with a specific
/// `RuntimeError::ReentryIntoInstance { .. }` (or the ADR-015
/// `Reentrancy(...)` backstop) rather than either succeeding, panicking
/// with a wasmtime `BorrowMutError`, or silently deadlocking.
///
/// The concrete fixture + wiring is deferred to the ADR-015 follow-up
/// — the point of the skeleton is to reserve the test name so the
/// enforcement commit lands atomically with a switch from `#[ignore]`
/// to `#[test]`.
#[test]
#[ignore = "Phase 7 audit: enforcement lands in ADR-015 follow-up"]
fn reentry_into_same_instance_from_host_callback_is_rejected() {
    // ADR-015 fixture will look roughly like:
    //   1. Instantiate a component with a lowered import whose
    //      HostCallbackDispatch closure closes over the RuntimeInstance
    //      (via an Arc<Mutex<_>> so the runtime borrow-check allows it).
    //   2. Call an export.
    //   3. Inside the dispatch, attempt Runtime::call_export(&same_inst,
    //      "another_export", &[]) — MUST return
    //      RuntimeError::ReentryIntoInstance.
    //
    // Today this either panics (wasmtime BorrowMutError) or silently
    // interleaves state (mock / WAMR / self-hosted).
    let _ = (fixture_path, RuntimeError::MissingExport("placeholder".into()));
    panic!("ADR-015 pending: enforcement not yet landed");
}

/// The M7 cross-instance nested case (audit §6 Gap C) — outer X
/// delegates to nested Y whose export calls back through a
/// HostCallback that closes over X. Illegal re-entry into X MUST be
/// rejected against a `Runtime`-scoped call-stack set, not just the
/// per-instance `post_return_debt` guard.
#[test]
#[ignore = "Phase 7 audit: enforcement lands in ADR-015 follow-up"]
fn nested_delegate_reentry_into_outer_is_rejected() {
    panic!("ADR-015 pending: enforcement not yet landed");
}

// -----------------------------------------------------------------------------
// Gap E — async-callback synthesis must gate on a backend capability
// bit. See audit §6 Gap E.
// -----------------------------------------------------------------------------

/// `mint_host_callback_handle_async` re-enters `engine.call` from
/// inside its trampoline body to fire `opts.callback`. On wasmtime-
/// core this rides `WasmtimeCallerEngine::call` (safe). On backends
/// without a caller-mediated surface, the sync re-entry is illegal
/// and must be refused at synthesis time via
/// `RuntimeError::Reentrancy(...)` — not silently succeeding and
/// trapping only when the callback actually fires.
#[test]
#[ignore = "Phase 7 audit: enforcement lands in ADR-015 follow-up"]
fn async_callback_binding_refuses_on_non_caller_mediated_engine() {
    panic!("ADR-015 pending: enforcement not yet landed");
}

// -----------------------------------------------------------------------------
// Gap D — self-hosted `with_state` alias risk. See audit §6 Gap D.
// -----------------------------------------------------------------------------

/// A test-only fake `HostEngine` whose `call` synchronously re-enters
/// `runtime_state::with_state` must produce a deterministic trap
/// (post-fix) rather than aliasing the `UnsafeCell` interior. This
/// test runs against a non-wasm32 target where `with_state` can be
/// linked directly and the guard behaviour observed.
#[test]
#[ignore = "Phase 7 audit: enforcement lands in ADR-015 follow-up"]
fn self_hosted_with_state_double_borrow_is_rejected() {
    panic!("ADR-015 pending: with_state Cell-guard not yet landed");
}

// -----------------------------------------------------------------------------
// Gap F — the diagnostic-only fix that landed inline in Phase 7. This
// test is NOT `#[ignore]`d — it pins the improved wording so a future
// regression flips it visibly.
// -----------------------------------------------------------------------------

/// The `PostReturnDebtViolation` diagnostic must name the debt-owning
/// `InstanceOwner` so composed-instance scenarios (M7 delegation) stay
/// debuggable from the error text alone. Landed as an inline Phase-7
/// fix; ADR-015 formalises the classification.
#[test]
fn post_return_debt_names_instance_owner_in_diagnostic() {
    let bytes = std::fs::read(fixture_path("04-string-out"))
        .expect("read 04-string-out — build fixtures before running this test");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 04-string-out");

    let results = inst
        .call_export_no_auto_post_return(rt.engine_mut(), "hello", &[])
        .expect("call_export_no_auto_post_return");
    assert_eq!(results.len(), 1);
    assert!(matches!(&results[0], ComponentValue::Str(_)));
    assert!(
        inst.pending_post_return().is_some(),
        "manual-mode call must leave debt for the 04-string-out lift"
    );

    // Attempt a second call while debt is outstanding — the error text
    // MUST include the "instance #<owner_id>" tag introduced by the
    // Phase-7 Gap-F inline fix.
    let err = inst
        .call_export(rt.engine_mut(), "hello", &[])
        .expect_err("second call while debt outstanding must fail");
    match err {
        RuntimeError::PostReturnDebtViolation(msg) => {
            assert!(
                msg.contains("instance #"),
                "diagnostic must name the debt-owning InstanceOwner: {msg}"
            );
        }
        other => panic!("expected PostReturnDebtViolation, got {other:?}"),
    }

    // The wrong-name discharge path must also carry the owner tag.
    let err = inst
        .consume_result_and_post_return(rt.engine_mut(), "not-hello")
        .expect_err("wrong-name discharge must fail");
    match err {
        RuntimeError::PostReturnDebtViolation(msg) => {
            assert!(
                msg.contains("instance #"),
                "wrong-name diagnostic must name the InstanceOwner: {msg}"
            );
        }
        other => panic!("expected PostReturnDebtViolation, got {other:?}"),
    }

    // Clean up so the fixture's post-return actually runs — a manual-
    // mode test that leaves debt outstanding would panic in the drop
    // path once ADR-015's enforcement lands.
    inst.consume_result_and_post_return(rt.engine_mut(), "hello")
        .expect("discharge the outstanding debt");

    // And a discharge-with-no-debt error carries the tag too.
    let err = inst
        .consume_result_and_post_return(rt.engine_mut(), "hello")
        .expect_err("second discharge with no debt must fail");
    match err {
        RuntimeError::PostReturnDebtViolation(msg) => {
            assert!(
                msg.contains("instance #"),
                "no-debt diagnostic must name the InstanceOwner: {msg}"
            );
        }
        other => panic!("expected PostReturnDebtViolation, got {other:?}"),
    }
}
