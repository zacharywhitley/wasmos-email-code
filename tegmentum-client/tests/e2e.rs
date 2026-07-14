//! End-to-end: daemon (in-process) + client on a real Unix socket.

use std::sync::Arc;

use tegmentum_client::Client;
use tegmentum_daemon::{audit, server, session, token};
use tegmentum_rpc_codec::{
    Header, MethodTag, MsgType, Reader, ResourceLimits, Value, frame, read_error,
    request as request_bytes,
};
use tokio::io::AsyncWriteExt;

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
    let (path, tok, secret, _) = spawn_daemon_with_revocation().await;
    (path, tok, secret)
}

/// Same as `spawn_daemon` but also returns the shared `RevocationList`
/// so tests can inspect / mutate it and verify the daemon's persistence
/// path is wired end-to-end.
async fn spawn_daemon_with_revocation()
-> (std::path::PathBuf, String, [u8; 32], Arc<token::RevocationList>) {
    let dir = tempfile::tempdir().expect("tmp");
    let socket_path = dir.path().join("d.sock");
    let revocation_path = dir.path().join("revoked.jti");
    // Keep the tempdir alive across the test's lifetime by leaking —
    // cleanup at process exit is best-effort anyway.
    let socket_path_owned = socket_path.clone();
    std::mem::forget(dir);

    let secret = [0x11u8; 32];
    let token_str = make_token(&secret, "alice");
    let secret_arc = Arc::new(secret);
    let sessions = Arc::new(session::Sessions::new());
    let revocation =
        Arc::new(token::RevocationList::load(revocation_path).expect("load revocation"));
    let revocation_for_tests = revocation.clone();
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
    (socket_path_owned, token_str, secret, revocation_for_tests)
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

/// Send one raw request frame and read one raw reply. The tegmentum-
/// client crate doesn't expose a `token_revoke` helper yet — the
/// scope-enforcement work owns that surface — so this test drives
/// the socket directly to prove the server handler is wired.
async fn raw_rpc_roundtrip(
    socket: &std::path::Path,
    token: &str,
    tag: MethodTag,
    body: Vec<u8>,
) -> (MsgType, MethodTag, Vec<u8>) {
    let sock = tokio::net::UnixStream::connect(socket)
        .await
        .expect("connect");
    let (r, mut w) = sock.into_split();
    let mut r = tokio::io::BufReader::new(r);

    // Authenticate frame.
    let mut auth = request_bytes(1, MethodTag::Authenticate);
    auth.string(token);
    frame::write_frame(&mut w, &auth.into_bytes()).await.unwrap();
    w.flush().await.unwrap();
    // Consume the auth ack.
    let _ = frame::read_frame(&mut r, 128 * 1024).await.unwrap().unwrap();

    // The real request.
    let mut req = request_bytes(2, tag);
    req.extend_from_slice(&body);
    frame::write_frame(&mut w, &req.into_bytes()).await.unwrap();
    w.flush().await.unwrap();

    let payload = frame::read_frame(&mut r, 128 * 1024)
        .await
        .unwrap()
        .unwrap();
    let mut rd = Reader::new(&payload);
    let hdr = Header::read(&mut rd).unwrap();
    let rest = payload[6..].to_vec();
    (hdr.msg_type, hdr.method_tag, rest)
}

#[tokio::test]
async fn token_revoke_rpc_requires_admin_scope() {
    let (socket, alice_token, _) = spawn_daemon().await;
    // Alice's token was minted with scopes: {runtime, invoke} — no
    // admin. Sending TokenRevoke should surface PermissionDenied.
    let body = vec![0u8; 16];
    let (msg_type, tag, rest) =
        raw_rpc_roundtrip(&socket, &alice_token, MethodTag::TokenRevoke, body).await;
    assert_eq!(msg_type, MsgType::Error);
    assert_eq!(tag, MethodTag::TokenRevoke);
    let err = read_error(&mut Reader::new(&rest)).unwrap();
    assert_eq!(err.kind, tegmentum_rpc_codec::ErrorKind::PermissionDenied);
}

#[tokio::test]
async fn token_revoke_rpc_persists_via_admin_token() {
    let (socket, _alice_token, secret, revocation) = spawn_daemon_with_revocation().await;

    // Mint an admin token bound to a fresh session.
    let admin_claims = token::Claims {
        session: "root".into(),
        scopes: vec!["admin".into()],
        exp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600,
        jti: [0x77; 16],
    };
    let admin_token = token::sign(&admin_claims, &secret);

    let target_jti: [u8; 16] = [0xDE; 16];
    let body: Vec<u8> = target_jti.to_vec();

    let (msg_type, tag, _rest) =
        raw_rpc_roundtrip(&socket, &admin_token, MethodTag::TokenRevoke, body).await;
    assert_eq!(msg_type, MsgType::Response, "admin should get Response");
    assert_eq!(tag, MethodTag::TokenRevoke);

    // Denylist should now contain the target jti — persistence is a
    // side effect of the RPC, and this proves the whole pipeline
    // (decode -> scope check -> revoke -> ack) succeeded.
    assert!(revocation.is_revoked(&target_jti));
}
