//! Milestone 5 — post-return + allocation cleanup.
//!
//! Discharges the plan §Milestone 5 exit criterion: components
//! requiring post-return execute correctly against native Wasmtime
//! behavior. The 04-string-out fixture declares a canon lift with
//! `(memory 0) (realloc 1) (post-return 2)` — its exported
//! `hello() -> string` returns via memory mode, so per
//! CanonicalABI.md §canon lift the runtime MUST invoke post-return
//! after lifting the returned string.
//!
//! The test asserts that:
//! 1. The call returns without error (parity with the native oracle,
//!    which the differential harness already verifies).
//! 2. `RuntimeInstance::post_return_invocation_count()` increments —
//!    proving the post-return func actually fires.

use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_runtime::Runtime;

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

#[test]
fn post_return_fires_on_memory_mode_string_return() {
    let bytes = std::fs::read(fixture_path("04-string-out")).expect("read 04-string-out");
    let component = wasmcm_parser::parse(&bytes).expect("parse");

    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 04-string-out");

    assert_eq!(
        inst.post_return_invocation_count(),
        0,
        "no post-returns have fired before the first call"
    );
    assert!(
        inst.pending_post_return().is_none(),
        "no debt outstanding before any call"
    );

    let results = inst
        .call_export(rt.engine_mut(), "hello", &[])
        .expect("call hello");
    assert_eq!(results.len(), 1, "hello returns exactly one value");
    assert!(
        matches!(&results[0], ComponentValue::Str(_)),
        "hello returns a string, got {:?}",
        results[0]
    );

    assert_eq!(
        inst.post_return_invocation_count(),
        1,
        "the memory-mode string return must fire the canon lift's post-return"
    );
    assert!(
        inst.pending_post_return().is_none(),
        "automatic call_export must clear post-return debt inline"
    );
}

/// M5 review — manual-mode entry point: the caller drives
/// post-return sequencing explicitly.
///
/// This test threads 04-string-out through
/// `call_export_no_auto_post_return`, verifies that:
/// 1. The lifted result vector is returned to the caller immediately.
/// 2. A [`PendingPostReturn`] debt is left on the instance.
/// 3. `post_return_invocation_count` does NOT increment until the
///    caller drives `consume_result_and_post_return`.
/// 4. Attempting a second export call while the debt is outstanding
///    surfaces `PostReturnDebtViolation`.
/// 5. `consume_result_and_post_return` clears the debt and increments
///    the counter.
/// 6. A second discharge (no pending debt) surfaces
///    `PostReturnDebtViolation`.
#[test]
fn manual_mode_post_return_debt_observed_and_discharged() {
    use wasmcm_runtime::RuntimeError;

    let bytes = std::fs::read(fixture_path("04-string-out")).expect("read 04-string-out");
    let component = wasmcm_parser::parse(&bytes).expect("parse");
    let engine = WasmtimeCoreEngine::new().expect("wasmtime engine");
    let mut rt = Runtime::new(engine);
    let mut inst = rt
        .instantiate(Arc::new(component))
        .expect("instantiate 04-string-out");

    // 1. Lift succeeds, results are returned to us.
    let results = inst
        .call_export_no_auto_post_return(rt.engine_mut(), "hello", &[])
        .expect("call_export_no_auto_post_return");
    assert_eq!(results.len(), 1);
    assert!(matches!(&results[0], ComponentValue::Str(_)));

    // 2. Debt is now outstanding on the instance.
    let pending = inst
        .pending_post_return()
        .expect("manual mode must leave debt when the lift has a (post-return) opt");
    assert_eq!(
        pending.export_name, "hello",
        "debt should be attributed to the export that raised it"
    );

    // 3. Counter has NOT incremented — post-return hasn't fired yet.
    assert_eq!(
        inst.post_return_invocation_count(),
        0,
        "manual mode must not fire post-return implicitly"
    );

    // 4. A second call while debt is live surfaces a violation.
    let err = inst
        .call_export(rt.engine_mut(), "hello", &[])
        .expect_err("call while debt outstanding must fail");
    match err {
        RuntimeError::PostReturnDebtViolation(msg) => {
            assert!(
                msg.contains("hello"),
                "diagnostic names the debt owner: {msg}"
            );
        }
        other => panic!("expected PostReturnDebtViolation, got {other:?}"),
    }

    // Also: discharging under the wrong name refuses (LIFO enforcement).
    let err = inst
        .consume_result_and_post_return(rt.engine_mut(), "not-hello")
        .expect_err("wrong-name discharge must fail");
    assert!(matches!(err, RuntimeError::PostReturnDebtViolation(_)));
    // The debt is preserved on the wrong-name refusal.
    assert!(
        inst.pending_post_return().is_some(),
        "wrong-name discharge preserves debt"
    );

    // 5. Correct-name discharge fires the post-return and increments
    //    the counter.
    inst.consume_result_and_post_return(rt.engine_mut(), "hello")
        .expect("consume_result_and_post_return with matching name");
    assert!(inst.pending_post_return().is_none(), "debt cleared");
    assert_eq!(
        inst.post_return_invocation_count(),
        1,
        "manual discharge fires post-return exactly once"
    );

    // 6. A second discharge with no pending debt refuses.
    let err = inst
        .consume_result_and_post_return(rt.engine_mut(), "hello")
        .expect_err("discharge with no debt must fail");
    match err {
        RuntimeError::PostReturnDebtViolation(msg) => {
            assert!(msg.contains("no pending"), "diagnostic explains: {msg}");
        }
        other => panic!("expected PostReturnDebtViolation, got {other:?}"),
    }

    // Subsequent automatic call proceeds normally, increments counter
    // again.
    let results = inst
        .call_export(rt.engine_mut(), "hello", &[])
        .expect("second automatic-mode call succeeds once debt is cleared");
    assert_eq!(results.len(), 1);
    assert_eq!(
        inst.post_return_invocation_count(),
        2,
        "automatic mode fires post-return again inline"
    );
}
