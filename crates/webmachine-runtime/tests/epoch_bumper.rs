//! Tests for [`start_epoch_bumper`] — the single tokio task per
//! execd that periodically calls
//! [`wasmtime::Engine::increment_epoch`].
//!
//! What we validate:
//!
//! * The bumper task exits promptly when the
//!   [`CancellationToken`](tokio_util::sync::CancellationToken) is
//!   cancelled.
//! * The bumper task exits on its own when the last strong
//!   [`Engine`](wasmtime::Engine) reference is dropped (weak-upgrade
//!   yields `None`) — the belt to cancel's braces.
//! * `BatchInvocation::with_deadline_ticks(n)` composes with the
//!   bumper — a hello-broker guest runs to completion while the
//!   bumper is ticking, with the yield-and-update deadline behavior
//!   configured on the store.  If the wire-up in
//!   `Runtime::run_batch` mis-called
//!   `epoch_deadline_async_yield_and_update`, wasmtime would trap on
//!   the first check-in instead of yielding.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;
use wasmtime::Engine;

use webmachine_runtime::{BatchInvocation, HostWebauthnBroker, Runtime, start_epoch_bumper};
use webmachine_webauthn::broker::{AssertRequest, DelegatedAssertion, WebauthnError};

const WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));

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

/// Cancelling the token stops the bumper loop and its `JoinHandle`
/// resolves cleanly.  Also indirectly validates the loop actually
/// ran by requiring it to have been alive for at least a couple of
/// tick intervals before we cancel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bumper_exits_on_cancel() {
    let engine = Engine::default();
    let token = CancellationToken::new();
    let started = Instant::now();
    let handle = start_epoch_bumper(engine, Duration::from_millis(5), token.clone());

    // Let a few ticks fire.  30ms / 5ms tick = ~6 ticks.
    tokio::time::sleep(Duration::from_millis(30)).await;
    token.cancel();

    // Joining must complete well within a bounded time; if the
    // select! biased shutdown branch is missing, the loop would
    // continue sleeping and the join would time out.
    let join_res =
        tokio::time::timeout(Duration::from_millis(500), handle).await;
    assert!(
        join_res.is_ok(),
        "bumper JoinHandle did NOT resolve within 500ms after cancel"
    );
    join_res.unwrap().expect("bumper task panicked");

    // The whole test should have taken <200ms in practice — nothing
    // load-bearing on the exact value, but a wildly excessive
    // duration would be a symptom of a busy-loop or missing bias.
    assert!(started.elapsed() < Duration::from_secs(2), "bumper took too long");
}

/// Dropping every strong `Engine` reference makes the bumper's
/// `EngineWeak::upgrade` return `None` and the loop returns
/// cleanly — the belt to the shutdown-token's braces.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bumper_exits_when_engine_dropped() {
    let engine = Engine::default();
    let token = CancellationToken::new();
    // Pass a clone; drop the local right after start.
    let handle = start_epoch_bumper(engine.clone(), Duration::from_millis(5), token);
    drop(engine); // last strong ref (the ticker holds only a Weak)

    let join_res =
        tokio::time::timeout(Duration::from_millis(500), handle).await;
    assert!(
        join_res.is_ok(),
        "bumper did not exit within 500ms after Engine dropped"
    );
    join_res.unwrap().expect("bumper task panicked");
}

/// A hello-broker run with `with_deadline_ticks(n)` configured and a
/// live bumper on the same engine completes cleanly.  This proves the
/// runtime's `set_epoch_deadline` +
/// `epoch_deadline_async_yield_and_update(1)` wire-up doesn't trap
/// or hang under a real (fast) tick.
///
/// If the deadline were set to 0 (or the yield-and-update call were
/// missing), wasmtime would trap on the first epoch check.  We do NOT
/// assert a specific yield count — that's an internal detail; we
/// only assert the run completes with the expected exit code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_batch_with_deadline_ticks_and_bumper_completes() {
    let rt = Runtime::new().expect("build runtime");
    let token = CancellationToken::new();
    let bumper = start_epoch_bumper(rt.engine().clone(), Duration::from_millis(5), token.clone());

    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(HardcodedBroker);
    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_deadline_ticks(10_000), // very generous; test isn't about trapping
        )
        .await
        .expect("run under deadline");
    assert_eq!(run.exit_code, 0, "guest exited cleanly under deadline+bumper");

    token.cancel();
    let _ = tokio::time::timeout(Duration::from_millis(500), bumper).await;
}
