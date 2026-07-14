//! End-to-end tests for tegmentumctl's admin surface.
//!
//! Mirrors `tegmentum-client/tests/e2e.rs`: spawn the daemon in-
//! process on a temp Unix socket, mint tokens with and without the
//! `admin` scope, and drive the admin methods through
//! `tegmentum_client::Client` directly. The CLI binary itself is a
//! thin shell over these calls; testing the shell would need process
//! spawn + env plumbing, which is more brittle than it's worth for
//! the wire-level shape we care about here.

use std::sync::Arc;

use tegmentum_client::Client;
use tegmentum_daemon::{audit, server, session, token};
use tegmentum_rpc_codec::{ErrorKind, ResourceLimits};

fn hello_core_wasm() -> Vec<u8> {
    wat::parse_str(r#"(module (func (export "run") (result i32) i32.const 42))"#)
        .expect("wat parse")
}

fn make_token(secret: &[u8; 32], session_name: &str, scopes: Vec<String>) -> String {
    let claims = token::Claims {
        session: session_name.into(),
        scopes,
        exp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600,
        jti: [0; 16],
    };
    token::sign(&claims, secret)
}

/// Spawn an in-process daemon on a fresh temp Unix socket and return
/// the socket path + the 32-byte secret so callers can mint whatever
/// tokens the test needs.
async fn spawn_daemon() -> (std::path::PathBuf, [u8; 32]) {
    let dir = tempfile::tempdir().expect("tmp");
    let socket_path = dir.path().join("d.sock");
    let socket_path_owned = socket_path.clone();
    // Leaking the tempdir mirrors tegmentum-client's e2e — the OS
    // reclaims the tmp on process exit.
    std::mem::forget(dir);

    let secret = [0x33u8; 32];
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
    (socket_path_owned, secret)
}

#[tokio::test]
async fn admin_list_sessions_shows_created_sessions() {
    let (socket, secret) = spawn_daemon().await;
    let admin_token = make_token(&secret, "admin", vec!["admin".into()]);
    let alice_token = make_token(&secret, "alice", vec!["runtime".into()]);
    let bob_token = make_token(&secret, "bob", vec!["runtime".into()]);

    // Materialize both non-admin sessions by connecting and creating
    // some resources — list should then reflect the shape.
    let alice = Client::connect(&socket, &alice_token).await.unwrap();
    let _rt = alice.runtime_new(ResourceLimits::default()).await.unwrap();
    let _rt2 = alice.runtime_new(ResourceLimits::default()).await.unwrap();
    let bob = Client::connect(&socket, &bob_token).await.unwrap();
    let _rt = bob.runtime_new(ResourceLimits::default()).await.unwrap();

    let admin = Client::connect(&socket, &admin_token).await.unwrap();
    let mut sessions = admin.admin_list_sessions().await.unwrap();
    sessions.sort_by(|a, b| a.name.cmp(&b.name));

    let names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"alice"), "alice missing from {names:?}");
    assert!(names.contains(&"bob"), "bob missing from {names:?}");

    let alice_row = sessions.iter().find(|s| s.name == "alice").unwrap();
    assert_eq!(alice_row.runtimes, 2);
    let bob_row = sessions.iter().find(|s| s.name == "bob").unwrap();
    assert_eq!(bob_row.runtimes, 1);
}

#[tokio::test]
async fn admin_methods_require_admin_scope() {
    let (socket, secret) = spawn_daemon().await;
    let plain_token = make_token(&secret, "plain", vec!["runtime".into(), "invoke".into()]);
    let plain = Client::connect(&socket, &plain_token).await.unwrap();

    // Every admin method should fail-closed for a scope-lacking caller.
    let err = plain.admin_list_sessions().await.unwrap_err();
    assert_permission_denied(&err);

    let err = plain.admin_session_inspect("plain").await.unwrap_err();
    assert_permission_denied(&err);

    let err = plain.admin_session_close("plain").await.unwrap_err();
    assert_permission_denied(&err);

    let err = plain.admin_daemon_status().await.unwrap_err();
    assert_permission_denied(&err);
}

#[tokio::test]
async fn admin_inspect_reports_resource_counts() {
    let (socket, secret) = spawn_daemon().await;
    // Alice needs runtime + component + instance scopes now that
    // scope enforcement is on — the inspect test itself uses admin.
    let alice_token = make_token(
        &secret,
        "alice",
        vec!["runtime".into(), "component".into(), "instance".into()],
    );
    let admin_token = make_token(&secret, "admin", vec!["admin".into()]);

    let alice = Client::connect(&socket, &alice_token).await.unwrap();
    let rt = alice.runtime_new(ResourceLimits::default()).await.unwrap();
    let comp = alice
        .component_from_bytes(rt, &hello_core_wasm())
        .await
        .unwrap();
    let _inst = alice
        .instance_from_component(rt, comp, &[])
        .await
        .unwrap();

    let admin = Client::connect(&socket, &admin_token).await.unwrap();
    let s = admin.admin_session_inspect("alice").await.unwrap();
    assert_eq!(s.name, "alice");
    assert_eq!(s.runtimes, 1);
    assert_eq!(s.components, 1);
    assert_eq!(s.instances, 1);
}

#[tokio::test]
async fn admin_inspect_missing_session_is_not_found() {
    let (socket, secret) = spawn_daemon().await;
    let admin_token = make_token(&secret, "admin", vec!["admin".into()]);
    let admin = Client::connect(&socket, &admin_token).await.unwrap();
    let err = admin.admin_session_inspect("no-such").await.unwrap_err();
    match err {
        tegmentum_client::Error::Rpc(e) => assert_eq!(e.kind, ErrorKind::NotFound),
        other => panic!("expected Rpc(NotFound), got {other:?}"),
    }
}

#[tokio::test]
async fn admin_close_removes_session_from_list() {
    let (socket, secret) = spawn_daemon().await;
    let alice_token = make_token(&secret, "alice", vec!["runtime".into()]);
    let admin_token = make_token(&secret, "admin", vec!["admin".into()]);

    // Create the session first.
    let alice = Client::connect(&socket, &alice_token).await.unwrap();
    let _rt = alice.runtime_new(ResourceLimits::default()).await.unwrap();
    // Drop alice's connection so the session isn't still-being-used.
    drop(alice);

    let admin = Client::connect(&socket, &admin_token).await.unwrap();
    admin.admin_session_close("alice").await.unwrap();

    let sessions = admin.admin_list_sessions().await.unwrap();
    assert!(
        !sessions.iter().any(|s| s.name == "alice"),
        "alice still present after close: {sessions:?}"
    );
    // A second close is `NotFound`.
    let err = admin.admin_session_close("alice").await.unwrap_err();
    match err {
        tegmentum_client::Error::Rpc(e) => assert_eq!(e.kind, ErrorKind::NotFound),
        other => panic!("expected Rpc(NotFound), got {other:?}"),
    }
}

#[tokio::test]
async fn admin_daemon_status_reports_version_and_count() {
    let (socket, secret) = spawn_daemon().await;
    let alice_token = make_token(&secret, "alice", vec!["runtime".into()]);
    let admin_token = make_token(&secret, "admin", vec!["admin".into()]);

    let _alice = Client::connect(&socket, &alice_token).await.unwrap();
    let admin = Client::connect(&socket, &admin_token).await.unwrap();

    let status = admin.admin_daemon_status().await.unwrap();
    assert!(!status.daemon_version.is_empty());
    // At least "alice" + "admin" have been materialized.
    assert!(status.session_count >= 2, "session_count = {}", status.session_count);
    // Uptime is monotonic and non-negative.
    assert!(status.uptime_seconds < 3600, "uptime unexpectedly large: {}", status.uptime_seconds);
}

fn assert_permission_denied(err: &tegmentum_client::Error) {
    match err {
        tegmentum_client::Error::Rpc(e) => {
            assert_eq!(e.kind, ErrorKind::PermissionDenied, "wrong error kind: {e:?}");
        }
        other => panic!("expected Rpc(PermissionDenied), got {other:?}"),
    }
}
