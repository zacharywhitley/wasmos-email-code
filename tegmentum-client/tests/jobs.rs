//! End-to-end tests for the jobs surface: submit + await, poll,
//! cooperative cancel, and detach-across-connections.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tegmentum_client::{Client, JobHandle};
use tegmentum_daemon::{audit, server, session, token};
use tegmentum_rpc_codec::{ErrorKind, JobState, ResourceLimits, Value};

fn hello_core_wasm() -> Vec<u8> {
    wat::parse_str(r#"(module (func (export "run") (result i32) i32.const 42))"#)
        .expect("wat parse")
}

/// A guest whose exported `spin` function never returns on its own:
/// an unconditional infinite loop. The only way out is an epoch trap
/// triggered by `job_cancel`.
fn spinning_wasm() -> Vec<u8> {
    wat::parse_str(
        r#"(module (func (export "spin") (loop $l (br $l))))"#,
    )
    .expect("wat parse")
}

fn make_token(secret: &[u8; 32], session_name: &str) -> String {
    let claims = token::Claims {
        session: session_name.into(),
        scopes: vec![
            "runtime".into(),
            "component".into(),
            "instance".into(),
            "invoke".into(),
            "info".into(),
        ],
        exp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600,
        jti: [0; 16],
    };
    token::sign(&claims, secret)
}

/// Bind an in-process daemon on a temp socket and return the socket
/// path + a valid token for the "alice" session. The listener task
/// is spawned onto the ambient tokio runtime and runs until the test
/// process ends.
async fn spawn_daemon() -> (std::path::PathBuf, String, [u8; 32]) {
    let dir = tempfile::tempdir().expect("tmp");
    let socket_path = dir.path().join("d.sock");
    let socket_path_owned = socket_path.clone();
    // Keep the tempdir alive across the test's lifetime by leaking —
    // cleanup at process exit is best-effort anyway.
    std::mem::forget(dir);

    let secret = [0x22u8; 32];
    let token_str = make_token(&secret, "alice");
    let secret_arc = Arc::new(secret);
    let sessions = Arc::new(session::Sessions::new());
    let revocation = Arc::new(token::RevocationList::empty());
    let audit = audit::AuditLog::open_in_memory().expect("in-memory audit");

    let listener = tokio::net::UnixListener::bind(&socket_path).expect("bind");
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else { break };
            let secret = secret_arc.clone();
            let sessions = sessions.clone();
            let revocation = revocation.clone();
            let audit = audit.clone();
            tokio::spawn(async move {
                let _ = server::serve_connection(sock, secret, sessions, revocation, audit).await;
            });
        }
    });
    (socket_path_owned, token_str, secret)
}

/// Full happy-path: submit the trivial hello-core guest, then await
/// its result on the same connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn submit_await_returns_result() {
    let (socket, token, _) = spawn_daemon().await;
    let client = Client::connect(&socket, &token).await.unwrap();
    let rt = client.runtime_new(ResourceLimits::default()).await.unwrap();
    let comp = client.component_from_bytes(rt, &hello_core_wasm()).await.unwrap();
    let inst = client.instance_from_component(rt, comp, &[]).await.unwrap();

    let job = client.submit_invoke(inst, "run", &[]).await.unwrap();
    let result = client.job_await(job).await.unwrap();
    assert_eq!(result, vec![Value::VI32(42)]);
}

/// A spinning guest starts as Running, gets cancelled, and the next
/// terminal poll returns `Cancelled`. Also verifies that `job_poll`
/// itself doesn't wait on the wasm-execution mutex (it would hang
/// forever if the registry were behind that mutex).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn submit_poll_transitions_to_finished() {
    let (socket, token, _) = spawn_daemon().await;
    let client = Client::connect(&socket, &token).await.unwrap();
    let rt = client.runtime_new(ResourceLimits::default()).await.unwrap();
    let comp = client.component_from_bytes(rt, &spinning_wasm()).await.unwrap();
    let inst = client.instance_from_component(rt, comp, &[]).await.unwrap();

    let job = client.submit_invoke(inst, "spin", &[]).await.unwrap();

    // Give the worker task a moment to actually enter the wasm call.
    // Without this, we'd race and see either Running or the terminal
    // state depending on scheduling — the assert would be flaky. A
    // real client should await the first poll's "Running" instead.
    tokio::time::sleep(Duration::from_millis(50)).await;
    match client.job_poll(job).await.unwrap() {
        JobState::Running => {}
        other => panic!("expected Running, got {other:?}"),
    }

    client.job_cancel(job).await.unwrap();

    // Poll until cancelled or timeout. Epoch check happens at loop
    // backedge, so this should trip nearly immediately.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match client.job_poll(job).await.unwrap() {
            JobState::Cancelled => break,
            JobState::Running => {
                if Instant::now() >= deadline {
                    panic!("cancel didn't trip in time");
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => panic!("unexpected state after cancel: {other:?}"),
        }
    }
}

/// The core cancellation guarantee: a guest with no natural exit is
/// terminated in bounded time. Uses `job_await` (not poll) so the
/// test observes the daemon's own view of terminal state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_spinning_guest_terminates_in_bounded_time() {
    let (socket, token, _) = spawn_daemon().await;
    // Two clients — one to submit + cancel, one to await. This
    // separation isn't strictly required (submit + cancel + await
    // on one connection works too), but it exercises the multi-
    // connection path and makes the interleaving explicit.
    let submitter = Client::connect(&socket, &token).await.unwrap();
    let awaiter = Client::connect(&socket, &token).await.unwrap();

    let rt = submitter.runtime_new(ResourceLimits::default()).await.unwrap();
    let comp = submitter
        .component_from_bytes(rt, &spinning_wasm())
        .await
        .unwrap();
    let inst = submitter
        .instance_from_component(rt, comp, &[])
        .await
        .unwrap();

    let job = submitter.submit_invoke(inst, "spin", &[]).await.unwrap();

    // Kick off the await on the other connection first, so the
    // termination event fans out through the JobEntry's watch.
    let await_task = tokio::spawn(async move {
        awaiter.job_await(job).await
    });

    // Small sleep so the guest is actually spinning before we cancel;
    // otherwise submit could still be in flight and the epoch bump
    // could race with the store being wired to it.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let start = Instant::now();
    submitter.job_cancel(job).await.unwrap();

    // The await should return an Err(Rpc) because cancel maps to
    // PermissionDenied on the client side (there's no other well-fit
    // ErrorKind — Cancelled is not a variant).
    let awaited = tokio::time::timeout(Duration::from_secs(5), await_task)
        .await
        .expect("cancel bounded")
        .expect("task not panicked");
    let elapsed = start.elapsed();

    assert!(
        elapsed < Duration::from_secs(3),
        "cancel took too long: {elapsed:?}"
    );
    let err = awaited.expect_err("cancelled job must not return Ok");
    match err {
        tegmentum_client::Error::Rpc(e) => {
            assert_eq!(e.kind, ErrorKind::PermissionDenied);
        }
        other => panic!("expected Rpc error, got {other:?}"),
    }
}

/// The whole point of jobs: a client submits + detaches, disappears,
/// and a fresh client on a new connection can still await the same
/// handle and see the result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detach_then_reconnect_can_still_await() {
    let (socket, token, _) = spawn_daemon().await;

    let job_handle: JobHandle;
    let rt_handle;
    // Scope Client A so it's dropped before Client B opens.
    {
        let a = Client::connect(&socket, &token).await.unwrap();
        let rt = a.runtime_new(ResourceLimits::default()).await.unwrap();
        rt_handle = rt;
        let comp = a.component_from_bytes(rt, &hello_core_wasm()).await.unwrap();
        let inst = a.instance_from_component(rt, comp, &[]).await.unwrap();
        job_handle = a.submit_invoke(inst, "run", &[]).await.unwrap();
        a.job_detach(job_handle).await.unwrap();
        // a is dropped here — its socket connection closes.
    }

    // Give the connection close + tokio task teardown time to settle
    // so we're really testing "client is gone" not "client is still
    // draining." (Also gives the worker time to finish the trivial
    // hello guest, so B is very likely to see Finished.)
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Fresh connection, same session token → same JobRegistry.
    let b = Client::connect(&socket, &token).await.unwrap();
    let result = b.job_await(job_handle).await.unwrap();
    assert_eq!(result, vec![Value::VI32(42)]);

    // The other handles are still there too (session survived).
    // Just check we can drop the runtime cleanly.
    b.runtime_drop(rt_handle).await.unwrap();
}

/// A bogus job handle surfaces as `NotFound`, not as a hang or a
/// generic Internal error. Covers poll, await, cancel, detach — all
/// route through the same lookup helper.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poll_of_unknown_job_returns_not_found() {
    let (socket, token, _) = spawn_daemon().await;
    let client = Client::connect(&socket, &token).await.unwrap();

    let bogus = JobHandle(9_999_999);
    for expect_notfound in [
        client.job_poll(bogus).await.err(),
        client.job_cancel(bogus).await.err(),
        client.job_detach(bogus).await.err(),
        client.job_await(bogus).await.err(),
    ] {
        let err = expect_notfound.expect("must reject unknown handle");
        match err {
            tegmentum_client::Error::Rpc(e) => {
                assert_eq!(e.kind, ErrorKind::NotFound, "message was: {}", e.message);
            }
            other => panic!("expected Rpc(NotFound), got {other:?}"),
        }
    }
}
