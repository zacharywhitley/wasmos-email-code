//! Per-method scope enforcement.
//!
//! Verifies the daemon rejects methods the token doesn't authorize
//! with `PermissionDenied` and a message an operator can act on, and
//! that the `all` wildcard bypasses every check.

use std::sync::Arc;

use tegmentum_client::Client;
use tegmentum_daemon::{audit, server, session, token};
use tegmentum_rpc_codec::{ErrorKind, ResourceLimits};

fn hello_core_wasm() -> Vec<u8> {
    wat::parse_str(r#"(module (func (export "run") (result i32) i32.const 42))"#)
        .expect("wat parse")
}

/// Mint a token with an explicit scope set — no MVP defaults applied,
/// so the caller controls exactly which methods it should authorize.
fn make_token_with_scopes(secret: &[u8; 32], session_name: &str, scopes: Vec<String>) -> String {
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

/// Bind an in-process daemon on a temp socket. Mirrors the harness in
/// `e2e.rs` but returns the secret so tests can mint tokens with
/// arbitrary scope sets.
async fn spawn_daemon() -> (std::path::PathBuf, [u8; 32]) {
    let dir = tempfile::tempdir().expect("tmp");
    let socket_path = dir.path().join("d.sock");
    let socket_path_owned = socket_path.clone();
    std::mem::forget(dir);

    let secret = [0x22u8; 32];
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
async fn token_without_runtime_scope_cannot_new_runtime() {
    let (socket, secret) = spawn_daemon().await;
    // Only `invoke` — deliberately missing `runtime`.
    let token = make_token_with_scopes(&secret, "alice", vec!["invoke".into()]);
    let client = Client::connect(&socket, &token).await.expect("connect");

    let err = client
        .runtime_new(ResourceLimits::default())
        .await
        .expect_err("runtime_new must be denied");

    match err {
        tegmentum_client::Error::Rpc(e) => {
            assert_eq!(
                e.kind,
                ErrorKind::PermissionDenied,
                "expected PermissionDenied, got {e:?}"
            );
        }
        other => panic!("expected Rpc(PermissionDenied), got {other:?}"),
    }
}

#[tokio::test]
async fn token_with_all_scope_bypasses_checks() {
    let (socket, secret) = spawn_daemon().await;
    // `all` alone — no other scopes granted. Every check should pass.
    let token = make_token_with_scopes(&secret, "alice", vec!["all".into()]);
    let client = Client::connect(&socket, &token).await.expect("connect");

    let rt = client
        .runtime_new(ResourceLimits::default())
        .await
        .expect("runtime_new under `all`");
    let comp = client
        .component_from_bytes(rt, &hello_core_wasm())
        .await
        .expect("component_from_bytes under `all`");
    let inst = client
        .instance_from_component(rt, comp, &[])
        .await
        .expect("instance_from_component under `all`");
    let out = client
        .invoke_await(inst, "run", &[])
        .await
        .expect("invoke_await under `all`");
    assert_eq!(out, vec![tegmentum_rpc_codec::Value::VI32(42)]);
    let _info = client.get_info().await.expect("get_info under `all`");
}

#[tokio::test]
async fn permission_denied_error_message_names_required_scope() {
    let (socket, secret) = spawn_daemon().await;
    // Grant only `runtime`. `get_info` requires `info`, so its
    // rejection message must name `"info"` for the operator to be
    // able to fix the token issuance without server-side logs.
    let token = make_token_with_scopes(&secret, "alice", vec!["runtime".into()]);
    let client = Client::connect(&socket, &token).await.expect("connect");

    let err = client
        .get_info()
        .await
        .expect_err("get_info must be denied");

    match err {
        tegmentum_client::Error::Rpc(e) => {
            assert_eq!(e.kind, ErrorKind::PermissionDenied);
            assert!(
                e.message.contains("info"),
                "error message should name the required scope; got: {}",
                e.message
            );
        }
        other => panic!("expected Rpc(PermissionDenied), got {other:?}"),
    }
}

// The admin surface (0x80..=0xFF method tags) isn't wired up in this
// branch — `MethodTag::from_u8` rejects those bytes at decode time,
// so we can't even reach the scope-check with a synthetic admin
// request through the client library. That check lives with the
// `tegmentumctl` agent's branch, where the first admin method also
// lands. Marking this ignored preserves the intent as a landing pad.
#[tokio::test]
#[ignore = "no admin methods implemented on this branch — belongs to tegmentumctl"]
async fn admin_scope_gates_admin_methods() {
    // When admin methods land, mint a token with only `admin` and
    // confirm one succeeds; then mint a token without `admin` and
    // confirm the same method is denied with a message naming
    // `"admin"`.
}
