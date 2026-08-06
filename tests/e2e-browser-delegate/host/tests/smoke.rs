//! End-to-end smoke: wasmtime instantiates the browser-delegate
//! guest, feeds it a live `wasmos-chronos-http-server` base URL,
//! and asserts on `smoke.run(base) == Ok("smoke ok")` AND the
//! resulting `InMemoryStore` state.
//!
//! Fixture-optional — the test returns cleanly with a diagnostic
//! (pointing at the operator recipe in `../README.md`) if the
//! composed guest `.wasm` is missing on disk. When the fixture is
//! present, the assertions are hard: the wasm-guest MUST return
//! `"smoke ok"`, and the local `InMemoryStore` afterwards MUST
//! contain exactly one job with the fixture namespace/name (proves
//! the wire path lit up all the way through the real
//! `wasi:http/outgoing-handler` host — not just the delegate's
//! in-process mock).

use wasmos_chronos::store::{ChronosStore, JobsFilter};

/// Namespace + name the guest fixture creates. Kept in sync with
/// `../guest/src/lib.rs` — a mismatch would cause the post-smoke
/// list to come up empty even on a successful guest run.
const FIXTURE_NAMESPACE: &str = "e2e-browser-delegate";
const FIXTURE_JOB_NAME: &str = "smoke";

#[tokio::test(flavor = "multi_thread")]
async fn smoke_browser_delegate_wasi_http_end_to_end() {
    let fixture = wasmos_chronos_browser_delegate_e2e_host::fixture_path();
    if !fixture.exists() {
        eprintln!(
            "skipping smoke_browser_delegate_wasi_http_end_to_end: {}",
            wasmos_chronos_browser_delegate_e2e_host::skip_message(&fixture),
        );
        return;
    }

    let outcome = wasmos_chronos_browser_delegate_e2e_host::run_smoke_against_fixture(&fixture)
        .await
        .expect("orchestrate smoke run against fixture");

    // 1. The wasm-guest MUST return `Ok("smoke ok")`. On failure it
    //    returns a short string naming the failing step; propagate
    //    that verbatim so operators see the guest-reported cause.
    match &outcome.guest_result {
        Ok(msg) => assert_eq!(
            msg, "smoke ok",
            "smoke.run() returned Ok but with unexpected payload: {msg}"
        ),
        Err(e) => panic!(
            "smoke.run(base) returned Err({e}); the wasm-guest reports the failing step \
             (`create-job`, `get-job`, `list-jobs`, `mismatch`, `list-empty`) as the \
             prefix"
        ),
    }

    // 2. Cross-check the in-memory store state. If the wasi:http
    //    round-trip actually reached the server (and wasn't a
    //    guest-side illusion), the store MUST have exactly one job
    //    matching the fixture's namespace/name.
    let page = outcome
        .store
        .list_jobs(JobsFilter {
            namespace: Some(FIXTURE_NAMESPACE.into()),
            state: None,
            page: None,
        })
        .expect("list_jobs on the backing InMemoryStore");

    assert_eq!(
        page.jobs.len(),
        1,
        "expected exactly 1 job in namespace {FIXTURE_NAMESPACE:?} on the backing store \
         after the guest's smoke.run — got {} row(s). Either the wire round-trip did not \
         reach the server, or the guest wrote to some other namespace.",
        page.jobs.len(),
    );
    assert_eq!(
        page.jobs[0].name, FIXTURE_JOB_NAME,
        "expected job name {FIXTURE_JOB_NAME:?}, got {:?}",
        page.jobs[0].name,
    );
    assert_eq!(
        page.jobs[0].revision, 1,
        "expected freshly-created job revision 1, got {}",
        page.jobs[0].revision,
    );
}
