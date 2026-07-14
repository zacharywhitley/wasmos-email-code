//! `--backend rpc` smoke test.
//!
//! Spawns the daemon's server loop in-process on a temp Unix socket,
//! mints an HMAC token against a session, then invokes the CLI as a
//! subprocess with `TEGMENTUM_DAEMON_SOCKET` and `TEGMENTUM_TOKEN`
//! set. Confirms the CLI shipped the target bytes over RPC and got
//! back the exit code the guest returned.

use std::process::Command;
use std::sync::Arc;

use tegmentum_daemon::{audit, server, session, token};

fn cli_path() -> std::path::PathBuf {
    env!("CARGO_BIN_EXE_wasmtime-cli").into()
}

fn hello_core_wasm() -> Vec<u8> {
    wat::parse_str(r#"(module (func (export "run") (result i32) i32.const 42))"#)
        .expect("wat parse")
}

/// Spawn the daemon in-process on the current tokio runtime and
/// return (socket path, valid token). Leaks the tempdir — best-effort
/// cleanup is fine for a smoke test.
async fn spawn_daemon(session_name: &str) -> (std::path::PathBuf, String) {
    let dir = tempfile::tempdir().expect("tmp");
    let socket_path = dir.path().join("d.sock");
    let socket_path_owned = socket_path.clone();
    std::mem::forget(dir);

    let secret = [0x33u8; 32];
    let claims = token::Claims {
        session: session_name.into(),
        // Full MVP scope set — the CLI drives runtime_new,
        // component_from_bytes, instance_from_component, and
        // invoke_await, so `component` and `instance` are required
        // now that per-method scope enforcement is on.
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
    let token_str = token::sign(&claims, &secret);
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
    (socket_path_owned, token_str)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_backend_rpc_routes_through_daemon_and_returns_exit_code() {
    let (socket, tokstr) = spawn_daemon("cli-smoke").await;
    let tmp = std::env::temp_dir().join(format!(
        "cli-rpc-hello-{}.wasm",
        std::process::id()
    ));
    std::fs::write(&tmp, hello_core_wasm()).unwrap();

    // Run cargo's built CLI as a subprocess. The daemon runs in this
    // process's tokio runtime; the CLI subprocess talks to it over
    // the temp socket.
    let cli = cli_path();
    let socket_env = socket.clone();
    let tmp_arg = tmp.clone();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(&cli)
            .arg("--backend")
            .arg("rpc")
            .arg(&tmp_arg)
            .env("TEGMENTUM_DAEMON_SOCKET", &socket_env)
            .env("TEGMENTUM_TOKEN", tokstr)
            .output()
            .expect("spawn cli")
    })
    .await
    .unwrap();

    let _ = std::fs::remove_file(&tmp);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(42),
        "expected exit(42) via RPC path; stderr={stderr:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_backend_rpc_without_token_errors_cleanly() {
    let tmp = std::env::temp_dir().join(format!(
        "cli-rpc-notoken-{}.wasm",
        std::process::id()
    ));
    std::fs::write(&tmp, hello_core_wasm()).unwrap();

    let cli = cli_path();
    let tmp_arg = tmp.clone();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(&cli)
            .arg("--backend")
            .arg("rpc")
            .arg(&tmp_arg)
            // Deliberately unset TEGMENTUM_TOKEN — CLI should refuse.
            .env_remove("TEGMENTUM_TOKEN")
            .output()
            .expect("spawn cli")
    })
    .await
    .unwrap();

    let _ = std::fs::remove_file(&tmp);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "CLI should fail without TEGMENTUM_TOKEN"
    );
    assert!(
        stderr.contains("TEGMENTUM_TOKEN"),
        "stderr should mention the missing env var; got: {stderr:?}"
    );
}
