//! Denial-path integration tests for the Phase-3 capability layer
//! (PLAN §14.2 / D-013).
//!
//! Every case here runs entirely on the host — no counter guest wasm
//! required — because the checker refuses the mount before any
//! component is compiled or instantiated. That keeps the tests
//! green on a fresh checkout without `just build-counter`.
//!
//! Cases covered:
//!  - expired-grant mount refused with `DenialReason::Expired`;
//!  - out-of-scope-projection mount refused with
//!    `DenialReason::ProjectionOutOfScope`;
//!  - parameter-schema violation refused with
//!    `DenialReason::UnknownParameter` (schema variant surface);
//!  - continuation-verification failure refused with
//!    `DenialReason::ContinuationVerificationFailed`;
//!  - `AllowAll` still resolves through the enrichment path so the
//!    happy-path signal (no denial on a wide-open grant) is asserted
//!    alongside the refusals.

use std::sync::Arc;
use std::time::{Duration, Instant};

use wasmos_ui_runtime::{
    AllowAll, CapabilityChecker, DenialReason, Grant as CapabilityGrant, MountRequest,
    ParameterSchemaChecker, RuntimeError, SharedChecker, UiRuntime, ViewError,
};

/// A capability checker with a canned outcome, injected verbatim into
/// the runtime builder. Sidesteps needing a real component identity
/// scheme just to exercise the runtime's grant-enforcement code.
struct FixedChecker(Result<CapabilityGrant, DenialReason>);

impl CapabilityChecker for FixedChecker {
    fn check_mount(
        &self,
        _req: &wasmos_ui_runtime::MountRequest,
    ) -> Result<CapabilityGrant, DenialReason> {
        self.0.clone().map_err(|e| e)
    }
}

fn runtime_with(checker: SharedChecker) -> UiRuntime {
    UiRuntime::builder()
        .with_capability_checker(checker)
        .build()
        .expect("build runtime")
}

fn base_request() -> MountRequest {
    // The component ident is never resolved on the denial path — the
    // checker refuses before `load_component` runs — so a placeholder
    // string is fine.
    MountRequest {
        component: "unused-on-denial-path".to_string(),
        projection: "counter".to_string(),
        parameters: Vec::new(),
        continuation: None,
        instance_name: None,
    }
}

/// `MountedSession` does not implement `Debug`, so `Result::expect_err`
/// is inaccessible on `runtime.mount()`'s return. This helper extracts
/// the error, panicking with a legible diagnostic if the mount somehow
/// succeeded (which would itself be a regression on the denial path).
fn mount_err(
    outcome: Result<wasmos_ui_runtime::MountedSession, RuntimeError>,
    label: &str,
) -> RuntimeError {
    match outcome {
        Ok(_) => panic!("{label}: expected an error, mount succeeded"),
        Err(e) => e,
    }
}

/// Match `RuntimeError` → `ViewError::AuthorityDenied(message)` and
/// return the wrapped message. Panics with a legible diagnostic
/// otherwise so a regression in the error mapping fails loudly.
fn expect_authority_denied(err: RuntimeError) -> String {
    match err {
        RuntimeError::View(ViewError::AuthorityDenied(msg)) => msg,
        other => panic!("expected ViewError::AuthorityDenied(_), got {other:?}"),
    }
}

// -----------------------------------------------------------------
// 1. Expired grant.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn expired_grant_mount_refused() {
    let past = Instant::now() - Duration::from_secs(60);
    let grant = CapabilityGrant::new("test-grant").with_expiry(past);
    let checker: SharedChecker = Arc::new(FixedChecker(Ok(grant)));
    let runtime = runtime_with(checker);

    let err = mount_err(
        runtime.mount(base_request()).await,
        "expired grant should refuse mount",
    );
    let msg = expect_authority_denied(err);
    let expected = DenialReason::Expired.to_string();
    assert_eq!(
        msg, expected,
        "expected DenialReason::Expired message, got {msg:?}",
    );
}

// -----------------------------------------------------------------
// 2. Out-of-scope projection.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn out_of_scope_projection_mount_refused() {
    // Grant covers only `counter`; request asks for `terminal`.
    let grant = CapabilityGrant::new("scoped-grant")
        .with_projection_scope(vec!["counter".to_string()]);
    let checker: SharedChecker = Arc::new(FixedChecker(Ok(grant)));
    let runtime = runtime_with(checker);

    let mut req = base_request();
    req.projection = "terminal".to_string();

    let err = mount_err(
        runtime.mount(req).await,
        "out-of-scope projection should refuse mount",
    );
    let msg = expect_authority_denied(err);
    let expected = DenialReason::ProjectionOutOfScope {
        projection: "terminal".to_string(),
        scope: vec!["counter".to_string()],
    }
    .to_string();
    assert_eq!(
        msg, expected,
        "expected DenialReason::ProjectionOutOfScope message, got {msg:?}",
    );
}

/// Sister assertion — a grant scoped to the requested projection
/// passes the enforcement gate. Guards against a regression that
/// would reject every mount unconditionally.
#[tokio::test(flavor = "current_thread")]
async fn in_scope_projection_passes_enforcement() {
    let grant = CapabilityGrant::new("scoped-grant")
        .with_projection_scope(vec!["counter".to_string()]);
    let checker: SharedChecker = Arc::new(FixedChecker(Ok(grant)));
    let runtime = runtime_with(checker);

    // `counter` is in scope, so grant-enforcement passes. The mount
    // will still fail later because the component ident doesn't
    // resolve, but the error surface at that point is NOT
    // `AuthorityDenied` — the failure mode we care about here is
    // "passed the capability gate."
    let err = mount_err(
        runtime.mount(base_request()).await,
        "no wasm on disk — expected downstream failure",
    );
    assert!(
        !matches!(err, RuntimeError::View(ViewError::AuthorityDenied(_))),
        "in-scope projection should NOT be refused with AuthorityDenied, got {err:?}",
    );
}

// -----------------------------------------------------------------
// 3. Parameter-schema violation.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn parameter_schema_violation_mount_refused() {
    // Schema allows only `initial` as a parameter key.
    let checker: SharedChecker = Arc::new(
        ParameterSchemaChecker::new().with_allowed_parameters(vec!["initial".to_string()]),
    );
    let runtime = runtime_with(checker);

    let mut req = base_request();
    req.parameters = vec![wasmos_ui_runtime::ViewParameter {
        name: "bogus".to_string(),
        value: "x".to_string(),
    }];

    let err = mount_err(
        runtime.mount(req).await,
        "unknown parameter should refuse mount",
    );
    let msg = expect_authority_denied(err);
    let expected = DenialReason::UnknownParameter {
        name: "bogus".to_string(),
    }
    .to_string();
    assert_eq!(
        msg, expected,
        "expected DenialReason::UnknownParameter message, got {msg:?}",
    );
}

#[tokio::test(flavor = "current_thread")]
async fn parameter_validator_rejection_mount_refused() {
    let checker: SharedChecker = Arc::new(
        ParameterSchemaChecker::new()
            .with_allowed_parameters(vec!["initial".to_string()])
            .with_validator(|name, value| {
                if name == "initial" && value.parse::<i64>().is_err() {
                    Err("not an integer".to_string())
                } else {
                    Ok(())
                }
            }),
    );
    let runtime = runtime_with(checker);

    let mut req = base_request();
    req.parameters = vec![wasmos_ui_runtime::ViewParameter {
        name: "initial".to_string(),
        value: "not-a-number".to_string(),
    }];

    let err = mount_err(
        runtime.mount(req).await,
        "invalid parameter value should refuse mount",
    );
    let msg = expect_authority_denied(err);
    assert!(
        msg.contains("invalid parameter") && msg.contains("initial"),
        "expected DenialReason::InvalidParameterValue-shaped message, got {msg:?}",
    );
}

// -----------------------------------------------------------------
// 4. Continuation-descriptor verification failure.
// -----------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn unknown_continuation_mount_refused() {
    // Schema allows no continuation descriptors — every non-None
    // continuation is refused.
    let checker: SharedChecker = Arc::new(ParameterSchemaChecker::new());
    let runtime = runtime_with(checker);

    let mut req = base_request();
    req.continuation = Some("bogus-descriptor".to_string());

    let err = mount_err(
        runtime.mount(req).await,
        "unknown continuation should refuse mount",
    );
    let msg = expect_authority_denied(err);
    assert!(
        msg.contains("continuation verification failed"),
        "expected DenialReason::ContinuationVerificationFailed message, got {msg:?}",
    );
    assert!(
        msg.contains("bogus-descriptor"),
        "expected the descriptor to appear in the diagnostic, got {msg:?}",
    );
}

// -----------------------------------------------------------------
// 5. AllowAll happy path (regression guard on the enrichment).
// -----------------------------------------------------------------

/// `AllowAll` still produces a grant that passes every enforcement
/// gate — no expiry, empty scope, no parameter check. The mount fails
/// downstream (no wasm on disk) but NOT with AuthorityDenied.
#[tokio::test(flavor = "current_thread")]
async fn allow_all_grant_passes_enforcement() {
    let checker: SharedChecker = Arc::new(AllowAll);
    let runtime = runtime_with(checker);

    let err = mount_err(
        runtime.mount(base_request()).await,
        "no wasm on disk — expected downstream failure",
    );
    assert!(
        !matches!(err, RuntimeError::View(ViewError::AuthorityDenied(_))),
        "AllowAll should NOT trigger AuthorityDenied, got {err:?}",
    );
}
