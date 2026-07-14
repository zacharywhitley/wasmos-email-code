//! Component-model + WASI Preview 2 e2e tests.
//!
//! Spins up an in-process daemon on a temp Unix socket, connects the
//! client, ships hand-crafted component bytes over RPC, and exercises
//! both success paths (compiles + invokes) and failure paths (unlinked
//! WASI imports).

use std::sync::Arc;

use tegmentum_client::Client;
use tegmentum_daemon::{audit, server, session, token};
use tegmentum_rpc_codec::{Capability, ResourceLimits, Value};

/// Component that exports `run: func() -> string` returning
/// "hello from component". Uses canonical ABI's return-area
/// pattern: the core `run` function returns i32 = the address of a
/// (ptr, len) pair, and canon lift reads utf-8 bytes from there.
fn hello_string_component() -> Vec<u8> {
    wat::parse_str(
        r#"
(component
  (core module $m
    (memory (export "memory") 1)
    ;; String bytes at offset 100 (20 bytes).
    (data (i32.const 100) "hello from component")
    ;; (ptr, len) pair at offset 200: ptr=100, len=20 (LE).
    (data (i32.const 200) "\64\00\00\00\14\00\00\00")
    (func (export "run") (result i32) i32.const 200)
    ;; cabi_realloc stub — canonical ABI expects the export.
    (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
      i32.const 300))
  (core instance $mi (instantiate $m))
  (func (export "run") (result string)
    (canon lift
      (core func $mi "run")
      (memory $mi "memory")
      (realloc (func $mi "cabi_realloc"))
      string-encoding=utf8)))
        "#,
    )
    .expect("wat parse")
}

/// Component that imports `wasi:cli/environment.get-arguments` and
/// re-exports `run: func() -> u32` that reads args and returns 0.
/// Without a WASI cap the linker will fail to resolve the import.
fn wasi_arg_component() -> Vec<u8> {
    // Minimal: a `run` core function that lifts to `func() -> u32`,
    // plus an unresolved import of a wasi function. We don't need to
    // actually call the import inside `run` — the presence of the
    // import in the component's import list is what forces the
    // linker check.
    wat::parse_str(
        r#"
(component
  (import "wasi:cli/environment@0.2.0"
    (instance $env
      (export "get-arguments" (func (result (list string))))))
  (core module $m
    (func (export "seven") (result i32) i32.const 7))
  (core instance $mi (instantiate $m))
  (func (export "run") (result u32)
    (canon lift (core func $mi "seven"))))
        "#,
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
/// path + a valid token for the "alice" session.
async fn spawn_daemon() -> (std::path::PathBuf, String) {
    let dir = tempfile::tempdir().expect("tmp");
    let socket_path = dir.path().join("d.sock");
    let socket_path_owned = socket_path.clone();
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
    (socket_path_owned, token_str)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn component_invoke_returns_string() {
    let (socket, tokstr) = spawn_daemon().await;
    let client = Client::connect(&socket, &tokstr).await.expect("connect");
    let rt = client
        .runtime_new(ResourceLimits::default())
        .await
        .unwrap();
    let comp = client
        .component_from_bytes(rt, &hello_string_component())
        .await
        .expect("compile component");
    let inst = client
        .instance_from_component(rt, comp, &[])
        .await
        .expect("instantiate component");
    let out = client
        .invoke_await(inst, "run", &[])
        .await
        .expect("invoke run");
    assert_eq!(
        out,
        vec![Value::VString("hello from component".into())],
        "component `run: func() -> string` must round-trip through RPC"
    );
}

/// The core-wasm path used by every other e2e test must still work
/// after the component-model additions — this is the regression
/// guard against a merge that accidentally routes core bytes through
/// the component compile path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core_wasm_still_works_after_component_addition() {
    let core_wasm = wat::parse_str(
        r#"(module (func (export "run") (result i32) i32.const 42))"#,
    )
    .expect("wat parse");

    let (socket, tokstr) = spawn_daemon().await;
    let client = Client::connect(&socket, &tokstr).await.expect("connect");
    let rt = client
        .runtime_new(ResourceLimits::default())
        .await
        .unwrap();
    let m = client
        .component_from_bytes(rt, &core_wasm)
        .await
        .expect("compile core module");
    let inst = client
        .instance_from_component(rt, m, &[])
        .await
        .expect("instantiate core");
    let out = client.invoke_await(inst, "run", &[]).await.unwrap();
    assert_eq!(out, vec![Value::VI32(42)]);
}

/// Without a `wasi` cap the component linker refuses to resolve the
/// unresolved WASI import, and `instance.from-component` surfaces
/// a wire error mentioning an unresolved import.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn component_without_wasi_cap_fails_to_link() {
    let (socket, tokstr) = spawn_daemon().await;
    let client = Client::connect(&socket, &tokstr).await.expect("connect");
    let rt = client
        .runtime_new(ResourceLimits::default())
        .await
        .unwrap();
    let comp = client
        .component_from_bytes(rt, &wasi_arg_component())
        .await
        .expect("compile component");
    let err = client
        .instance_from_component(rt, comp, &[])
        .await
        .expect_err("must fail without wasi cap");
    let msg = match err {
        tegmentum_client::Error::Rpc(e) => e.message,
        other => panic!("expected Rpc error, got {other:?}"),
    };
    // wasmtime's error message for an unresolved import mentions the
    // interface name. Any substring of that is enough — we don't want
    // to over-fit to a specific wasmtime version's phrasing.
    let lowered = msg.to_ascii_lowercase();
    assert!(
        lowered.contains("import")
            || lowered.contains("resolve")
            || lowered.contains("wasi:cli/environment"),
        "unlinked-wasi-import error should mention the import; got: {msg:?}"
    );
}

/// Granting a `wasi` cap satisfies the linker; the same component
/// that failed above must now instantiate cleanly and its `run`
/// export returns u32=7.
///
/// Ignored by default: WASI stdout can't be captured cleanly through
/// the daemon's socket, so this test verifies the LINK path (not
/// actual stdout observation) — which is exactly the ignored-in-spec
/// variant of `component_wasi_stdout_visible_with_inherit_cap`.
/// Runnable manually with `cargo test -- --ignored`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "stdout capture through the daemon socket needs stdio redirection"]
async fn component_wasi_stdout_visible_with_inherit_cap() {
    let (socket, tokstr) = spawn_daemon().await;
    let client = Client::connect(&socket, &tokstr).await.expect("connect");
    let rt = client
        .runtime_new(ResourceLimits::default())
        .await
        .unwrap();
    let comp = client
        .component_from_bytes(rt, &wasi_arg_component())
        .await
        .expect("compile component");
    let inst = client
        .instance_from_component(
            rt,
            comp,
            &[Capability {
                name: "wasi".into(),
                scope: None,
            }],
        )
        .await
        .expect("instantiate with wasi cap");
    let out = client
        .invoke_await(inst, "run", &[])
        .await
        .expect("invoke run");
    assert_eq!(out, vec![Value::VI32(7)]);
}

/// Companion to the ignored test above — the same "granting wasi
/// satisfies the linker" assertion, no stdout involvement, so this
/// runs by default. Belt-and-suspenders for the wasi cap path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn component_with_wasi_cap_links_cleanly() {
    let (socket, tokstr) = spawn_daemon().await;
    let client = Client::connect(&socket, &tokstr).await.expect("connect");
    let rt = client
        .runtime_new(ResourceLimits::default())
        .await
        .unwrap();
    let comp = client
        .component_from_bytes(rt, &wasi_arg_component())
        .await
        .expect("compile component");
    let inst = client
        .instance_from_component(
            rt,
            comp,
            &[Capability {
                name: "wasi".into(),
                scope: None,
            }],
        )
        .await
        .expect("instantiate with wasi cap");
    let out = client
        .invoke_await(inst, "run", &[])
        .await
        .expect("invoke run");
    assert_eq!(out, vec![Value::VI32(7)]);
}

/// Daemon's advertised features should now list `component-model`
/// and `wasi:preview2` — the honest reflection of what the daemon
/// can execute after this change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_info_advertises_component_model_and_wasi() {
    let (socket, tokstr) = spawn_daemon().await;
    let client = Client::connect(&socket, &tokstr).await.expect("connect");
    let info = client.get_info().await.unwrap();
    assert!(
        info.features.contains(&"component-model".into()),
        "features should include component-model; got: {:?}",
        info.features
    );
    assert!(
        info.features.contains(&"wasi:preview2".into()),
        "features should include wasi:preview2; got: {:?}",
        info.features
    );
}
