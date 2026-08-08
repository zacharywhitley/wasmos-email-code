//! ADR-0014 §S1.d — end-to-end proof the workflow substrate is
//! wired into the runtime bootstrap and both surfaces (CALL +
//! SELECT) return the expected zero rows against a bare install.
//!
//! §S1 acceptance criterion:
//!   "Registration path proven end-to-end via
//!    `CALL wasmos.workflow.list()` returning zero rows against the
//!    no-op provider."
//!
//! This test drives that + the sibling SELECT path:
//!   `SELECT * FROM "wasmos.workflows.workflows"` also returns zero
//!   rows, because the projection provider walks the same substrate.

use wasmos_runtime::bootstrap::init;
use wasmos_runtime::projections::Value;

#[tokio::test(flavor = "multi_thread")]
async fn bare_bootstrap_call_wasmos_workflow_list_returns_zero_rows() {
    let system = init().await.expect("init must succeed");
    // `CALL wasmos.workflow.list()` — no args. Bare install has just
    // the null provider registered, which returns an empty
    // list_ids() → substrate returns zero rows.
    let out = system
        .sql()
        .execute("CALL wasmos.workflow.list()")
        .expect("wasmos.workflow.list CALL must dispatch cleanly");
    assert!(
        out.rows.is_empty(),
        "bare install must return zero rows from wasmos.workflow.list(); got {} rows",
        out.rows.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bare_bootstrap_select_from_workflows_projection_returns_zero_rows() {
    let system = init().await.expect("init must succeed");
    let out = system
        .sql()
        .execute("SELECT * FROM \"wasmos.workflows.workflows\"")
        .expect(
            "SELECT * FROM wasmos.workflows.workflows must resolve — projection registered at boot",
        );
    assert!(
        out.rows.is_empty(),
        "bare install must return zero rows from the workflows projection; got {} rows",
        out.rows.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wasmos_workflow_status_on_unknown_prefix_surfaces_invalid_argument() {
    // `CALL wasmos.workflow.status('unknown:xyz')` — no provider
    // registered under 'unknown', so the substrate surfaces an
    // InvalidArgument the SqlService propagates as a query error.
    let system = init().await.expect("init");
    let err = system
        .sql()
        .execute("CALL wasmos.workflow.status('unknown:xyz')")
        .expect_err("unknown prefix must surface as an error");
    let msg = format!("{err:?}");
    // Substrate's error naming the prefix survives translation
    // through the SqlService procedure-error path.
    assert!(
        msg.contains("unknown"),
        "error must name the missing prefix; got: {msg}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wasmos_workflow_status_on_null_prefix_surfaces_not_found() {
    // 'null:tail' resolves to the null provider registered at boot;
    // that provider returns NotFound, which surfaces as a
    // ProcedureError::NotFound the SqlService turns into a
    // "procedure returned an error" query result.
    let system = init().await.expect("init");
    let err = system
        .sql()
        .execute("CALL wasmos.workflow.status('null:any')")
        .expect_err("null provider returns NotFound → query error");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("NotFound") || msg.contains("not found"),
        "error must surface as NotFound-shaped; got: {msg}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn workflows_projection_schema_visible_in_catalog() {
    // ProjectionProvider registration is proven via the presence of
    // the relation in the SQL catalog — a SELECT that references
    // the fully-qualified relation name resolves rather than erroring
    // with "no such table".
    let system = init().await.expect("init");
    // COUNT(*) — a zero-row COUNT still returns one row with 0.
    let out = system
        .sql()
        .execute("SELECT COUNT(*) FROM \"wasmos.workflows.workflows\"")
        .expect("COUNT(*) on the workflows projection must resolve the relation name");
    assert_eq!(out.rows.len(), 1);
    assert!(matches!(&out.rows[0][0], Value::S64(0)));
}
