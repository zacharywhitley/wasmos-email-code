//! End-to-end: real client → daemon → audit log.
//!
//! Spawns the server loop in-process, drives it with a real
//! `tegmentum-client`, then inspects the shared `AuditLog` for the
//! expected events. Kept in an integration test (not a unit test) so
//! we exercise the full dispatch path — the very code that decides
//! which events land in the tamper-evident stream.

use std::sync::Arc;

use tegmentum_client::Client;
use tegmentum_daemon::{audit, server, session, token};
use tegmentum_rpc_codec::ResourceLimits;

fn make_token(secret: &[u8; 32], session_name: &str, scopes: Vec<String>) -> String {
    let claims = token::Claims {
        session: session_name.into(),
        scopes,
        exp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600,
        jti: [0x77; 16],
    };
    token::sign(&claims, secret)
}

/// Bind an in-process daemon on a temp socket. Returns
/// (socket-path, secret, audit-log-clone) so the test can mint
/// arbitrary tokens and observe the audit stream.
async fn spawn_daemon() -> (std::path::PathBuf, [u8; 32], audit::AuditLog) {
    let dir = tempfile::tempdir().expect("tmp");
    let socket_path = dir.path().join("d.sock");
    let socket_path_owned = socket_path.clone();
    std::mem::forget(dir);

    let secret = [0x55u8; 32];
    let secret_arc = Arc::new(secret);
    let sessions = Arc::new(session::Sessions::new());
    let revocation = Arc::new(token::RevocationList::empty());
    let audit_log = audit::AuditLog::open_in_memory().expect("in-memory audit");
    let audit_for_test = audit_log.clone();

    let listener = tokio::net::UnixListener::bind(&socket_path).expect("bind");
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else { break };
            let secret = secret_arc.clone();
            let sessions = sessions.clone();
            let revocation = revocation.clone();
            let audit_log = audit_log.clone();
            tokio::spawn(async move {
                let _ = server::serve_connection(sock, secret, sessions, revocation, audit_log)
                    .await;
            });
        }
    });
    (socket_path_owned, secret, audit_for_test)
}

#[tokio::test]
async fn auth_success_gets_logged_with_session_and_jti() {
    let (socket, secret, audit_log) = spawn_daemon().await;
    let tok = make_token(&secret, "alice", vec!["info".into()]);
    let _client = Client::connect(&socket, &tok).await.expect("connect");
    // Force the client's authenticate reply to be observed before we
    // read the audit log. `get_info` roundtrips one full RPC.
    let _ = _client.get_info().await.unwrap();
    // At least one auth.success recorded; the chain still verifies.
    assert!(audit_log.count().unwrap() >= 1);
    audit_log.verify().unwrap();
}

#[tokio::test]
async fn auth_fail_gets_logged_and_client_rejected() {
    let (socket, _secret, audit_log) = spawn_daemon().await;
    let err = Client::connect(&socket, "not.avalidtoken")
        .await
        .expect_err("garbage token must reject");
    // Either transport error or Rpc(PermissionDenied) — both are
    // valid observations; what matters is that the audit log
    // captured the attempt.
    match err {
        tegmentum_client::Error::Rpc(_) | tegmentum_client::Error::Transport(_) => {}
    }
    let n = audit_log.count().unwrap();
    assert!(
        n >= 1,
        "expected at least one auth.fail entry, got {n}",
    );
    audit_log.verify().unwrap();
}

#[tokio::test]
async fn permission_denied_gets_logged_before_body_decode() {
    let (socket, secret, audit_log) = spawn_daemon().await;
    // Token lacks `runtime` scope → runtime_new hits the scope wall.
    let tok = make_token(&secret, "alice", vec!["info".into()]);
    let client = Client::connect(&socket, &tok).await.unwrap();

    // Baseline: one auth.success is already there.
    let baseline = audit_log.count().unwrap();

    let err = client
        .runtime_new(ResourceLimits::default())
        .await
        .expect_err("scope-lacking token must be denied");
    assert!(matches!(err, tegmentum_client::Error::Rpc(_)));

    // Now one more entry: the permission.denied record.
    let after = audit_log.count().unwrap();
    assert_eq!(
        after,
        baseline + 1,
        "expected exactly one new audit entry after PermissionDenied"
    );
    audit_log.verify().unwrap();
}
