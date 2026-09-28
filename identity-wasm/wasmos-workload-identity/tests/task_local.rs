//! task_local scoping tests for the workload_identity() accessor.

use std::sync::Arc;

use wasmos_credentials::{CredentialProvider, CredentialReference, SoftwareProvider};
use wasmos_workload_identity::{
    with_workload_identity, workload_identity, WorkloadIdentity, WorkloadSubject,
};

const TEST_SEED: [u8; 32] = [7; 32];

async fn build_test_workload(subject_uri: &str) -> Arc<WorkloadIdentity> {
    let sp = SoftwareProvider::new();
    sp.insert_test_key("workload-key", TEST_SEED).await;
    let handle = sp
        .open(&CredentialReference::new("memory", "workload-key"))
        .await
        .expect("open credential");
    let subject = WorkloadSubject::parse(subject_uri).expect("parse subject");
    Arc::new(WorkloadIdentity::new(subject, Arc::new(handle)))
}

#[tokio::test]
async fn workload_identity_returns_none_outside_any_scope() {
    assert!(workload_identity().is_none());
}

#[tokio::test]
async fn workload_identity_returns_scoped_workload() {
    let workload = build_test_workload("wasmos://component/cobalt/terminology").await;
    let observed = with_workload_identity(Some(workload.clone()), async {
        workload_identity()
    })
    .await;

    let observed = observed.expect("workload present inside scope");
    assert_eq!(observed.subject().as_uri(), workload.subject().as_uri());
    assert!(Arc::ptr_eq(&observed, &workload));
}

#[tokio::test]
async fn workload_identity_scope_ends_at_future_boundary() {
    let workload = build_test_workload("wasmos://component/vela/server").await;
    with_workload_identity(Some(workload), async {
        assert!(workload_identity().is_some());
    })
    .await;
    assert!(workload_identity().is_none());
}

#[tokio::test]
async fn workload_identity_nested_scope_shadows_outer() {
    let outer = build_test_workload("wasmos://component/cobalt/terminology").await;
    let inner = build_test_workload("wasmos://component/vela/server").await;

    with_workload_identity(Some(outer.clone()), async {
        assert_eq!(
            workload_identity().unwrap().subject().as_uri(),
            "wasmos://component/cobalt/terminology"
        );

        with_workload_identity(Some(inner.clone()), async {
            assert_eq!(
                workload_identity().unwrap().subject().as_uri(),
                "wasmos://component/vela/server"
            );
        })
        .await;

        assert_eq!(
            workload_identity().unwrap().subject().as_uri(),
            "wasmos://component/cobalt/terminology"
        );
    })
    .await;
}
