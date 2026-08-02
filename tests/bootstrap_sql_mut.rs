//! Tests for [`wasmos_runtime::bootstrap::System::sql_mut`] — the
//! test-hook that lets a caller vary the SqlService's caller
//! principal (or register additional providers) on a booted System.
//!
//! Lives in its own integration-test binary so the state mutations
//! this test exercises don't bleed into any other bootstrap test.

use wasmos_runtime::bootstrap::init;
use wasmos_runtime::sql::SqlError;

#[tokio::test(flavor = "multi_thread")]
async fn sql_mut_exposes_service_for_principal_override() {
    let mut system = init().await.expect("init must succeed");

    // Overwrite the boot-time principal to a recognisable value.
    // If `sql_mut` returned a clone or a wrapper, subsequent reads
    // through `sql()` (the sibling shared reference) would see the
    // pre-mutation state.
    system.sql_mut().set_principal("user:mallory");
    // Flip enforcement through the same mutable handle. The two
    // mutations must land on the SAME SqlService the SELECT / CALL
    // surfaces read — otherwise the deny path below would not
    // observe them.
    system.sql_mut().set_enforce_capabilities(true);

    // With enforce=true, no grants replayed at boot, principal set
    // to `user:mallory`, a bare CALL that requires the authority's
    // admin cap must deny with a message naming the principal.
    let err = system
        .sql()
        .execute("CALL wasmos.capabilities.list()")
        .expect_err(
            "enforce=true + no grants + user:mallory principal must deny",
        );
    match err {
        SqlError::PermissionDenied(reason) => {
            assert!(
                reason.contains("mallory") || reason.contains("no grants"),
                "deny reason should mention principal or 'no grants', \
                 which would only appear if sql_mut()'s set_principal + \
                 set_enforce_capabilities landed on the SAME SqlService \
                 sql() reads. got {reason:?}"
            );
        }
        other => panic!("expected PermissionDenied, got {other:?}"),
    }
}
