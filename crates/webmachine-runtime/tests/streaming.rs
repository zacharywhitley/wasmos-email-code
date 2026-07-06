//! Tests for [`Runtime::run_batch_streaming`] — the sibling of
//! `run_batch` that pipes stdout / stderr into caller-supplied
//! `AsyncWrite` sinks and returns only the exit code.
//!
//! What we validate:
//!
//! * The exit code from `run_batch_streaming` matches the exit code
//!   `run_batch` reports for the same guest — proves the shared
//!   `run_common` driver is called identically.
//! * Bytes the guest writes to stdout show up in the caller's sink
//!   (a `tokio::io::duplex` pair) — proves `AsyncStdoutStream` wraps
//!   the sink correctly and the async write path plumbs through.
//! * A failing-broker run returns exit code 1 through the streaming
//!   variant — proves the error/exit path is shared with `run_batch`.
//!
//! We do not exercise the "incremental / stream-as-it-produces"
//! property in a load-bearing way — the hello-broker guest completes
//! too fast to observe interleaving.  Stage 3's execd will validate
//! that against a real cli-tool.  What we CAN validate here is that
//! the sink is written to *at all* (i.e. we haven't accidentally
//! dropped the AsyncStdoutStream on the floor).

use std::sync::Arc;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, duplex};

use webmachine_runtime::{BatchInvocation, HostWebauthnBroker, Runtime};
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

struct DecliningBroker;
#[async_trait]
impl HostWebauthnBroker for DecliningBroker {
    async fn assert(
        &self,
        _req: &AssertRequest,
        _now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        Err(WebauthnError::UserDeclined)
    }
}

/// Success path: the guest writes kv=lines to stdout, the sink
/// captures them, exit code is 0.  Also validates that `wasm` as
/// `Arc<Vec<u8>>` works cleanly — the design signature detail.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streaming_captures_stdout_bytes_and_returns_zero() {
    let rt = Runtime::new().expect("build runtime");
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(HardcodedBroker);

    // Buffer bigger than the guest's total output so we don't have
    // to interleave with the writer during the run.
    let (stdout_writer, mut stdout_reader) = duplex(64 * 1024);
    let (stderr_writer, mut stderr_reader) = duplex(64 * 1024);

    // Spawn readers ahead of time so the AsyncWriteStream's internal
    // buffer never blocks the guest.  Both reader tasks return the
    // buffered bytes once EOF is observed (the writers are dropped
    // when the store is torn down at end of run_batch_streaming).
    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        stdout_reader.read_to_end(&mut buf).await.expect("read stdout");
        buf
    });
    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        stderr_reader.read_to_end(&mut buf).await.expect("read stderr");
        buf
    });

    let wasm = Arc::new(WASM.to_vec());
    let exit_code = rt
        .run_batch_streaming(
            wasm,
            BatchInvocation::new(broker, "m-1").with_caller_session_id("sess-1"),
            stdout_writer,
            stderr_writer,
        )
        .await
        .expect("run_batch_streaming");
    assert_eq!(exit_code, 0, "hardcoded broker -> guest exits 0");

    let stdout_bytes = stdout_task.await.expect("stdout task join");
    let stderr_bytes = stderr_task.await.expect("stderr task join");

    let stdout = String::from_utf8_lossy(&stdout_bytes);
    let stderr = String::from_utf8_lossy(&stderr_bytes);
    assert!(
        stdout.contains("credential-id=hello"),
        "expected guest stdout to reach the caller's sink, got: stdout={:?} stderr={:?}",
        stdout,
        stderr
    );
    assert!(
        stdout.contains("issued-at-ms=42"),
        "expected all guest stdout lines to reach the sink, got: {:?}",
        stdout
    );
}

/// Error path: a broker that returns `UserDeclined` makes the guest
/// exit 1.  Proves the exit-code plumbing is shared between
/// `run_batch` and `run_batch_streaming`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streaming_declining_broker_returns_exit_one() {
    let rt = Runtime::new().expect("build runtime");
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(DecliningBroker);

    let (stdout_writer, mut stdout_reader) = duplex(64 * 1024);
    let (stderr_writer, mut stderr_reader) = duplex(64 * 1024);
    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        stdout_reader.read_to_end(&mut buf).await.expect("read");
        buf
    });
    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        stderr_reader.read_to_end(&mut buf).await.expect("read");
        buf
    });

    let wasm = Arc::new(WASM.to_vec());
    let exit_code = rt
        .run_batch_streaming(
            wasm,
            BatchInvocation::new(broker, "m-1").with_caller_session_id("sess-1"),
            stdout_writer,
            stderr_writer,
        )
        .await
        .expect("run_batch_streaming");
    assert_eq!(exit_code, 1, "UserDeclined -> guest exits 1");

    let stdout = String::from_utf8(stdout_task.await.expect("stdout join"))
        .expect("utf8");
    let _ = stderr_task.await.expect("stderr join");
    // The guest prints the error tag to stdout in the error branch.
    assert!(
        stdout.contains("broker-error-kind=user-declined"),
        "expected error tag to reach the sink on the error path, got: {:?}",
        stdout
    );
}

/// Concurrent streaming calls on the same Runtime — `Arc<Vec<u8>>`
/// shape lets the same wasm bytes back multiple simultaneous runs
/// without copying.  Also proves the streaming path composes with
/// `Runtime`'s Send + Sync bounds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streaming_two_concurrent_calls() {
    let rt = Arc::new(Runtime::new().expect("build runtime"));
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(HardcodedBroker);
    let wasm = Arc::new(WASM.to_vec());

    let mk_call = |suffix: &'static str| {
        let rt = rt.clone();
        let broker = broker.clone();
        let wasm = wasm.clone();
        async move {
            let (sw, mut sr) = duplex(64 * 1024);
            let (ew, mut er) = duplex(64 * 1024);
            let reader = tokio::spawn(async move {
                let mut buf = Vec::new();
                sr.read_to_end(&mut buf).await.expect("read");
                let mut ebuf = Vec::new();
                er.read_to_end(&mut ebuf).await.expect("read err");
                (buf, ebuf)
            });
            let code = rt
                .run_batch_streaming(
                    wasm,
                    BatchInvocation::new(broker, format!("m-{}", suffix))
                        .with_caller_session_id(format!("sess-{}", suffix)),
                    sw,
                    ew,
                )
                .await
                .expect("streaming call");
            let (out, _err) = reader.await.expect("reader join");
            (code, out)
        }
    };

    let (a, b) = tokio::join!(mk_call("a"), mk_call("b"));
    assert_eq!(a.0, 0);
    assert_eq!(b.0, 0);
    let a_out = String::from_utf8_lossy(&a.1);
    let b_out = String::from_utf8_lossy(&b.1);
    assert!(a_out.contains("credential-id=hello"));
    assert!(b_out.contains("credential-id=hello"));
}
