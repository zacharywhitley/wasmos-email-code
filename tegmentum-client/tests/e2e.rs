//! End-to-end: daemon (in-process) + client on a real Unix socket.

use std::sync::Arc;

use tegmentum_client::Client;
use tegmentum_daemon::{server, session, token};
use tegmentum_rpc_codec::{ResourceLimits, Value};

fn hello_core_wasm() -> Vec<u8> {
    wat::parse_str(r#"(module (func (export "run") (result i32) i32.const 42))"#)
        .expect("wat parse")
}

fn make_token(secret: &[u8; 32], session_name: &str) -> String {
    let claims = token::Claims {
        session: session_name.into(),
        // Full MVP scope set — component and instance are required
        // now that per-method scope enforcement is on. `info` covers
        // `get_info`; without it `get_info_reports_daemon_identity`
        // would trip PermissionDenied.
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
    // Keep the tempdir alive across the test's lifetime by leaking —
    // cleanup at process exit is best-effort anyway.
    let socket_path_owned = socket_path.clone();
    std::mem::forget(dir);

    let secret = [0x11u8; 32];
    let token_str = make_token(&secret, "alice");
    let secret_arc = Arc::new(secret);
    let sessions = Arc::new(session::Sessions::new());

    let listener = tokio::net::UnixListener::bind(&socket_path).expect("bind");
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else { break };
            let secret = secret_arc.clone();
            let sessions = sessions.clone();
            tokio::spawn(async move {
                let _ = server::serve_connection(sock, secret, sessions).await;
            });
        }
    });
    (socket_path_owned, token_str, secret)
}

#[tokio::test]
async fn end_to_end_invoke_returns_42() {
    let (socket, token, _) = spawn_daemon().await;
    let client = Client::connect(&socket, &token).await.expect("connect");
    let rt = client
        .runtime_new(ResourceLimits::default())
        .await
        .unwrap();
    let comp = client
        .component_from_bytes(rt, &hello_core_wasm())
        .await
        .unwrap();
    let inst = client
        .instance_from_component(rt, comp, &[])
        .await
        .unwrap();
    let out = client.invoke_await(inst, "run", &[]).await.unwrap();
    assert_eq!(out, vec![Value::VI32(42)]);
}

#[tokio::test]
async fn get_info_reports_daemon_identity() {
    let (socket, token, _) = spawn_daemon().await;
    let client = Client::connect(&socket, &token).await.unwrap();
    let info = client.get_info().await.unwrap();
    assert_eq!(info.name, "tegmentum-daemon");
    assert!(info.features.contains(&"wasmtime".into()));
}

#[tokio::test]
async fn bad_token_rejected() {
    let (socket, _good, _) = spawn_daemon().await;
    let err = Client::connect(&socket, "not.avalidtoken")
        .await
        .expect_err("must reject");
    // Race: server may write the error frame before closing, or the
    // socket may close first. Either surfacing is a valid rejection.
    match err {
        tegmentum_client::Error::Rpc(e) => {
            assert_eq!(e.kind, tegmentum_rpc_codec::ErrorKind::PermissionDenied);
        }
        tegmentum_client::Error::Transport(_) => {}
    }
}

#[tokio::test]
async fn invalid_arg_maps_to_rpc_error() {
    let (socket, token, _) = spawn_daemon().await;
    let client = Client::connect(&socket, &token).await.unwrap();
    let rt = client
        .runtime_new(ResourceLimits::default())
        .await
        .unwrap();
    let err = client
        .component_from_bytes(rt, b"totally not wasm")
        .await
        .expect_err("must reject");
    match err {
        tegmentum_client::Error::Rpc(_) => {}
        other => panic!("expected Rpc error, got {other:?}"),
    }
}

#[tokio::test]
async fn cross_session_isolation() {
    let (socket, token_alice, secret) = spawn_daemon().await;
    let token_bob = make_token(&secret, "bob");

    let alice = Client::connect(&socket, &token_alice).await.unwrap();
    let bob = Client::connect(&socket, &token_bob).await.unwrap();

    let rt_a = alice.runtime_new(ResourceLimits::default()).await.unwrap();

    // Bob dropping alice's runtime should fail — different session,
    // handle isn't in bob's map.
    let err = bob.runtime_drop(rt_a).await.expect_err("must isolate");
    match err {
        tegmentum_client::Error::Rpc(e) => {
            assert_eq!(
                e.kind,
                tegmentum_rpc_codec::ErrorKind::NotFound,
                "cross-session handle should be Not Found, got: {}",
                e.message
            );
        }
        other => panic!("expected Rpc(NotFound), got {other:?}"),
    }
    // Alice's runtime still works.
    let _ = alice
        .component_from_bytes(rt_a, &hello_core_wasm())
        .await
        .unwrap();
}
