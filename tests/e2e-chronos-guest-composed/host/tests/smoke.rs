//! End-to-end smoke: `wasmos-chronos-admin-client::ProviderClient`
//! instantiates the composed `wac plug` output and drives
//! `procedures()` + `invoke("wasmos.chronos.list-jobs", ...)`
//! end-to-end.
//!
//! Fixture-optional — the test returns cleanly with a diagnostic if
//! the composed `.wasm` is missing on disk (fresh checkout without
//! the sqlink runtime component built + `wac plug` run), same
//! contract as `tests/e2e-audit-wasm/host/tests/smoke.rs`. When the
//! fixture IS present, the assertions are hard: the wasm-guest must
//! produce exactly 10 `wasmos.chronos.*` procedure definitions
//! (matching the native
//! `wasmos_chronos::procedures::ChronosProcedureProvider::procedures()`
//! source of truth) and `list-jobs` on a fresh in-memory store must
//! return an empty `Rows(_)` result.
//!
//! # What the smoke actually asserts
//!
//! Baseline (always, if the fixture exists):
//!   1. The composed component loads and instantiates cleanly through
//!      `ProviderClient::from_provider_path`.
//!   2. `procedures()` returns exactly 10 `wasmos.chronos.*`
//!      definitions — matches the native
//!      `ChronosProcedureProvider::procedures()` source of truth.
//!   3. The 10 procedure names are exactly the ADR-0015 §Rollout S3
//!      surface: create-job, update-job, get-job, list-jobs,
//!      pause-job, resume-job, delete-job, trigger-now,
//!      list-occurrences, cancel-execution.
//!   4. `invoke("list-jobs", vec![], ctx)` returns
//!      `ProcedureResult::Rows(vec![])` — proves the whole guest →
//!      native `InMemoryStore` → back path survived intact (empty
//!      list on a fresh in-memory store).

use wasmos_chronos_admin_client::provider::{
    empty_context, ProcedureResult, ProviderClient,
};
use wasmos_chronos_admin_client::ProviderHostState;

/// Fresh multi-thread tokio runtime — matches the pattern
/// `tests/e2e-audit-wasm/host/tests/smoke.rs` uses. Wasmtime's async
/// instantiation loop needs a reactor; the harness runs one
/// component / one instantiation / a couple calls, so a single-
/// thread rt would suffice but multi-thread costs nothing and keeps
/// the shape aligned with the sibling harnesses.
#[tokio::test(flavor = "multi_thread")]
async fn smoke_composed_chronos_roundtrip() {
    let fixture = wasmos_chronos_guest_composed_e2e_host::fixture_path();
    if !fixture.exists() {
        eprintln!(
            "skipping smoke_composed_chronos_roundtrip: {}",
            wasmos_chronos_guest_composed_e2e_host::skip_message(&fixture),
        );
        return;
    }

    // Load the composed .wasm and build a client. The client's
    // linker wires `wasi:*` only — every other import declared by
    // the upstream `wasmos:chronos/chronos-admin` world must be
    // satisfied inside the composed graph (via `wac plug` against
    // the sqlink runtime component; core-engine + timers are
    // typically dead-code-eliminated by LLVM on the shape-baseline
    // guest build).
    let client = ProviderClient::from_provider_path(&fixture)
        .expect("load composed chronos-guest provider from fixture");

    // Fresh Store<HostState> — one per logical unit of work. The
    // helper installs `WasiCtxBuilder::new().inherit_stdio()
    // .inherit_env()`; that's enough for the shape-baseline guest
    // which uses `InMemoryStore` (no preopens needed).
    let mut store = client.new_store(ProviderHostState::inherit_stdio());

    // -------------------------------------------------------------
    // 1. procedures() — expect exactly 10 wasmos.chronos.* defs
    // -------------------------------------------------------------
    let procs = client
        .procedures(&mut store)
        .await
        .expect("wasmtime failed to call procedures()");

    assert_eq!(
        procs.len(),
        10,
        "expected 10 wasmos.chronos.* procedure definitions from the composed guest, \
         got {} — the native source of truth is \
         `wasmos_chronos::procedures::ChronosProcedureProvider::procedures()`",
        procs.len(),
    );

    // Every definition MUST live under the `wasmos.chronos` schema
    // — the guest is the shape-baseline chronos-guest, no other
    // schemas are in scope.
    for def in &procs {
        assert_eq!(
            def.schema_name, "wasmos.chronos",
            "procedure {:?} lives under schema {:?}, expected `wasmos.chronos`",
            def.procedure_name, def.schema_name,
        );
    }

    // Coverage: every ADR-0015 §Rollout S3 procedure name must be
    // present. Mirrors the assertion in the native
    // `procedures_returns_ten_definitions_under_wasmos_chronos_schema`
    // test — this is the wasm-composed equivalent.
    let names: Vec<&str> = procs.iter().map(|d| d.procedure_name.as_str()).collect();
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
            names.contains(&expected),
            "missing procedure {expected:?} — the composed guest published \
             {names:?}. Either the chronos-guest cdylib is stale (rebuild + \
             recompose per README recipe) or the native \
             `ChronosProcedureProvider::procedures()` surface diverged from \
             ADR-0015 §Rollout S3.",
        );
    }

    // -------------------------------------------------------------
    // 2. invoke("list-jobs", vec![], ctx) — expect Rows(vec![])
    // -------------------------------------------------------------
    //
    // The guest's provider owns an in-memory store constructed
    // fresh at first `provider()` call, so `list-jobs` on a virgin
    // instance MUST return an empty rows list. Any other result
    // means: (a) the guest bootstrapped seed data (it does not), or
    // (b) the wasm-composition somehow shares state across
    // instantiations (it does not — `OnceLock<Arc<...>>` is per-
    // instance memory).
    let ctx = empty_context("e2e-chronos-guest-composed-smoke");
    // "list-jobs" is the plain procedure name — the SQL-service
    // schema prefix (`wasmos.chronos.`) is metadata that lives on
    // the `procedure-definition.schema_name` field; the invoke ABI
    // takes the bare name.
    let result = client
        .invoke(&mut store, "list-jobs", &[], &ctx)
        .await
        .expect("wasmtime failed to call invoke(list-jobs)");

    match result {
        ProcedureResult::Rows(rows) => assert!(
            rows.is_empty(),
            "expected empty rows on a fresh in-memory store, got {} row(s): {rows:?}",
            rows.len(),
        ),
        other => panic!(
            "expected ProcedureResult::Rows(vec![]) from list-jobs on a fresh store, \
             got {other:?}"
        ),
    }
}
