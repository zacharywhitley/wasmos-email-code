//! Tests for [`CellResourceLimits`] — the per-Store
//! `wasmtime::ResourceLimiter` implementation attached to every cell.
//!
//! Two flavours here:
//!
//! * **Unit tests of the trait impl** — pin the memory / table
//!   growth policy at the level of the wasmtime API surface.
//!   Directly calling `ResourceLimiter::memory_growing(current,
//!   desired, maximum)` is what wasmtime itself does at every
//!   `memory.grow` — pinning it here proves the wire-up without
//!   needing to synthesise a wasm module that grows memory.
//!
//! * **Integration test that the limiter attaches** — run the
//!   Phase 2 hello-broker guest under a `BatchInvocation` with
//!   `with_resource_limits(..)` and confirm it still executes
//!   cleanly.  Proves `Runtime::run_batch` actually calls
//!   `store.limiter(..)` and the fn-pointer typechecks against
//!   `&mut HostCtx`.

use std::sync::Arc;

use async_trait::async_trait;
use wasmtime::ResourceLimiter;

use webmachine_runtime::{BatchInvocation, CellResourceLimits, HostWebauthnBroker, Runtime};
use webmachine_webauthn::broker::{AssertRequest, DelegatedAssertion, WebauthnError};

const WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));

// A minimal broker that returns a canned assertion.  Reused from the
// Phase 2 pattern so the integration test focuses on the limiter, not
// the broker path.
struct HardcodedBroker;

#[async_trait]
impl HostWebauthnBroker for HardcodedBroker {
    async fn assert(
        &self,
        _req: &AssertRequest,
        _now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        Ok(DelegatedAssertion {
            credential_id: "hello".into(),
            signature: "AAAA".into(),
            client_data_json: "e30".into(),
            authenticator_data: "AAAA".into(),
            issued_at_ms: 42,
        })
    }
}

// ---------------------------------------------------------------------------
// Unit tests of the ResourceLimiter trait impl.
// ---------------------------------------------------------------------------

#[test]
fn cell_resource_limits_defaults_match_design() {
    let d = CellResourceLimits::defaults();
    assert_eq!(d.memory_size, 128 * 1024 * 1024, "default memory cap");
    assert_eq!(d.table_elements, 100_000, "default table cap");
    // instances=10 is our documented deviation from the design's `1`
    // — a component instantiation empirically requires >1.
    assert_eq!(d.instances, 10, "default instances cap");
    assert_eq!(d.tables, 10, "default tables cap");
    assert_eq!(d.memories, 1, "default memories cap");
}

#[test]
fn memory_growing_allows_up_to_cap() {
    let mut lim = CellResourceLimits::defaults();
    // 64 MiB desired < 128 MiB cap.
    assert!(
        lim.memory_growing(0, 64 * 1024 * 1024, None)
            .expect("growing"),
        "sub-cap grow should be allowed"
    );
    // Exactly at the cap.
    assert!(
        lim.memory_growing(0, 128 * 1024 * 1024, None)
            .expect("growing"),
        "grow to exactly the cap should be allowed"
    );
}

#[test]
fn memory_growing_denies_past_cap() {
    let mut lim = CellResourceLimits::defaults();
    // 256 MiB desired > 128 MiB cap.
    let allowed = lim
        .memory_growing(0, 256 * 1024 * 1024, None)
        .expect("growing");
    assert!(
        !allowed,
        "grow past the cap MUST return Ok(false) — this is what makes wasm `memory.grow` return -1"
    );
}

#[test]
fn memory_growing_respects_custom_cap() {
    let mut lim = CellResourceLimits {
        memory_size: 4 * 1024 * 1024, // 4 MiB
        ..CellResourceLimits::defaults()
    };
    assert!(
        lim.memory_growing(0, 3 * 1024 * 1024, None)
            .expect("growing"),
        "3 MiB < 4 MiB cap"
    );
    assert!(
        !lim.memory_growing(0, 8 * 1024 * 1024, None)
            .expect("growing"),
        "8 MiB > 4 MiB cap MUST deny"
    );
}

#[test]
fn table_growing_denies_past_cap() {
    let mut lim = CellResourceLimits::defaults();
    assert!(
        lim.table_growing(0, 50_000, None).expect("growing"),
        "sub-cap table grow allowed"
    );
    assert!(
        !lim.table_growing(0, 200_000, None).expect("growing"),
        "past-cap table grow denied"
    );
}

#[test]
fn instances_tables_memories_getters() {
    let lim = CellResourceLimits {
        memory_size: 1,
        table_elements: 2,
        instances: 3,
        tables: 4,
        memories: 5,
    };
    assert_eq!(lim.instances(), 3);
    assert_eq!(lim.tables(), 4);
    assert_eq!(lim.memories(), 5);
}

// ---------------------------------------------------------------------------
// Integration: limiter attaches to the store and the guest still runs.
// ---------------------------------------------------------------------------
//
// Passing a `CellResourceLimits` with generous caps should NOT
// perturb the hello-broker guest — it runs cleanly and produces the
// same output as the Phase 2 baseline.  If `store.limiter(..)` in
// runtime.rs were mis-typed or somehow blocked the wasip2 std
// component from instantiating, this test would fail.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hello_broker_runs_with_default_limits() {
    let rt = Runtime::new().expect("build runtime");
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(HardcodedBroker);
    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_resource_limits(CellResourceLimits::defaults()),
        )
        .await
        .expect("run under default limits");
    assert_eq!(run.exit_code, 0, "guest exited cleanly under default caps");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hello_broker_runs_with_custom_generous_limits() {
    let rt = Runtime::new().expect("build runtime");
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(HardcodedBroker);
    let generous = CellResourceLimits {
        memory_size: 512 * 1024 * 1024, // 512 MiB
        table_elements: 1_000_000,
        instances: 100,
        tables: 100,
        memories: 10,
    };
    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_resource_limits(generous),
        )
        .await
        .expect("run under generous limits");
    assert_eq!(run.exit_code, 0);
}
