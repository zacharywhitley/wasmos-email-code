//! S1h integration test — drive Chronos through a live
//! `SqlService::execute` pipeline.
//!
//! Two tests:
//!
//! 1. **Ten `wasmos.chronos.*` procedures enumerate** through the
//!    SqlService catalog after `register_procedure_provider`.
//! 2. **`CALL wasmos.chronos.list-jobs()` reaches the provider** on
//!    a fresh in-memory store and returns an empty row set.
//!
//! These satisfy ADR-0015 §Rollout S1 exit criterion "Registration
//! through ADR-0006 Phase 6→11 wiring; single `CALL wasmos.chronos.
//! list-jobs()` integration test passing".
//!
//! # Why not more?
//!
//! `create-job` requires a JSON `JobSpec` argument, but the current
//! Slice-11 CALL parser splits on `,` without honouring string
//! quoting — the same limitation `wasmos-scheduler`'s test suite
//! calls out. Multi-argument mutations that carry JSON payloads are
//! covered by the provider-level unit tests in
//! `crates/wasmos-chronos/src/procedures.rs`, not this integration
//! surface.

use std::sync::Arc;

use wasmos_chronos::procedures::ChronosProcedureProvider;
use wasmos_chronos::store::{ChronosStore, InMemoryStore};
use wasmos_runtime::sql::SqlService;
use wasmos_sql_types::procedures::ProcedureProvider;
use wasmos_time::{Clock, VirtualClock};

fn service_with_chronos() -> SqlService {
    let store: Arc<dyn ChronosStore> = Arc::new(InMemoryStore::new());
    let clock: Arc<dyn Clock> = Arc::new(VirtualClock::new());
    let provider: Arc<dyn ProcedureProvider> =
        Arc::new(ChronosProcedureProvider::new(store, clock));
    let mut svc = SqlService::new().expect("open in-memory SqlService");
    svc.register_procedure_provider(provider);
    svc
}

#[test]
fn ten_chronos_procedures_enumerate_alongside_intrinsics() {
    let svc = service_with_chronos();
    let all = svc.procedures();
    let chronos: Vec<_> = all
        .iter()
        .filter(|p| p.schema_name == "wasmos.chronos")
        .collect();
    assert_eq!(
        chronos.len(),
        10,
        "expected 10 wasmos.chronos.* procedures, got: {:#?}",
        chronos.iter().map(|p| &p.procedure_name).collect::<Vec<_>>()
    );
    for expected in [
        "create-job",
        "update-job",
        "get-job",
        "list-jobs",
        "pause-job",
        "resume-job",
        "delete-job",
        "trigger-now",
        "list-occurrences",
        "cancel-execution",
    ] {
        assert!(
            chronos
                .iter()
                .any(|p| p.procedure_name == expected),
            "missing procedure wasmos.chronos.{expected}"
        );
    }
}

#[test]
fn call_wasmos_chronos_list_jobs_returns_empty_on_fresh_store() {
    let svc = service_with_chronos();
    let out = svc
        .execute("CALL wasmos.chronos.list-jobs()")
        .expect("CALL wasmos.chronos.list-jobs()");
    assert!(
        out.rows.is_empty(),
        "expected empty result on fresh store, got {} rows",
        out.rows.len()
    );
}
