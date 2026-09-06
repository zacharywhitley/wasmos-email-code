//! Unit + integration tests for the `BootstrapHost` HostCall handler.
//!
//! Unit half covers value-shape marshaling for all three
//! `host:bootstrap` methods; integration half tries to instantiate
//! the compose-dynlink adapter composed .wasm end-to-end and
//! documents where the remaining gap (a native
//! `wasmos:runtime/component-model` satisfier) is.

use std::path::Path;

use bytes::Bytes;
use wasmos_runtime_bootstrap_host::BootstrapHost;
use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, HostCall, HostCallContext, HostCallCtxImpl, HostImports,
    Runtime, RuntimeConfig, RuntimeResult, Value,
    wasi::WasiEnvironment,
};
use wasmos_runtime_select::SelectedRuntime;

// ── Unit tests — direct HostCall dispatch, no wasm involvement ───

/// Minimal HostCallCtxImpl for direct dispatch — never asked to
/// allocate resource handles because host:bootstrap has no resource
/// types.
struct NoResourceCtx;
impl HostCallCtxImpl for NoResourceCtx {
    fn new_host_resource(
        &mut self,
        _iface: &str,
        _rn: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        Err(wasmos_runtime_api::RuntimeError::msg(
            "NoResourceCtx: host:bootstrap doesn't create resources",
        ))
    }
    fn resource_rep(&mut self, _v: &Value) -> RuntimeResult<u32> {
        Err(wasmos_runtime_api::RuntimeError::msg(
            "NoResourceCtx: no resources",
        ))
    }
}

async fn dispatch(
    handler: &BootstrapHost,
    method: &str,
    args: Vec<Value>,
) -> RuntimeResult<Vec<Value>> {
    let mut ctx_impl = NoResourceCtx;
    let mut ctx = HostCallContext::new(&mut ctx_impl);
    handler.call(&mut ctx, method, args).await
}

#[tokio::test]
async fn list_artifacts_returns_records_in_registration_order() {
    let host = BootstrapHost::new()
        .with_artifact("alpha", "compose-dynlink-provider", "sha256:aa", vec![0u8; 4])
        .with_artifact("beta",  "compose-dynlink-provider", "sha256:bb", vec![1u8; 8]);
    let out = dispatch(&host, "list-artifacts", vec![]).await.unwrap();
    let list = match out.as_slice() {
        [Value::List(l)] => l.clone(),
        other => panic!("expected [List(...)], got {other:?}"),
    };
    // BootstrapHost uses a BTreeMap → alphabetical order (alpha before beta).
    assert_eq!(list.len(), 2, "two artifacts registered");
    let (name0, size0) = extract_name_size(&list[0]);
    let (name1, size1) = extract_name_size(&list[1]);
    assert_eq!(name0, "alpha");
    assert_eq!(size0, 4);
    assert_eq!(name1, "beta");
    assert_eq!(size1, 8);
}

#[tokio::test]
async fn get_artifact_ok_returns_bytes_variant() {
    let host = BootstrapHost::new()
        .with_artifact("nested", "compose-dynlink-provider", "", b"hello".to_vec());
    let out = dispatch(&host, "get-artifact", vec![Value::String("nested".into())])
        .await
        .unwrap();
    match out.as_slice() {
        [Value::Result(Ok(Some(inner)))] => match inner.as_ref() {
            Value::Bytes(b) => assert_eq!(b.as_ref(), b"hello"),
            other => panic!("expected inner Bytes, got {other:?}"),
        },
        other => panic!("expected Result(Ok(Some(Bytes(...)))), got {other:?}"),
    }
}

#[tokio::test]
async fn get_artifact_miss_returns_err_variant() {
    let host = BootstrapHost::new();
    let out = dispatch(&host, "get-artifact", vec![Value::String("nope".into())])
        .await
        .unwrap();
    match out.as_slice() {
        [Value::Result(Err(Some(inner)))] => match inner.as_ref() {
            Value::String(s) => assert!(s.contains("nope"), "err message names missing artifact"),
            other => panic!("expected inner String, got {other:?}"),
        },
        other => panic!("expected Result(Err(Some(String(...)))), got {other:?}"),
    }
}

#[tokio::test]
async fn args_returns_string_list() {
    let host = BootstrapHost::new().with_args(["one", "two"]);
    let out = dispatch(&host, "args", vec![]).await.unwrap();
    match out.as_slice() {
        [Value::List(l)] => {
            let strs: Vec<&str> = l
                .iter()
                .map(|v| match v {
                    Value::String(s) => s.as_str(),
                    other => panic!("expected String, got {other:?}"),
                })
                .collect();
            assert_eq!(strs, vec!["one", "two"]);
        }
        other => panic!("expected [List(...)], got {other:?}"),
    }
}

#[tokio::test]
async fn unknown_method_returns_error() {
    let host = BootstrapHost::new();
    let err = dispatch(&host, "unknown", vec![]).await.unwrap_err();
    assert!(
        err.to_string().contains("unknown method"),
        "err mentions unknown method: {err}"
    );
}

fn extract_name_size(v: &Value) -> (String, u64) {
    let fields = match v {
        Value::Record(f) => f,
        other => panic!("expected Record, got {other:?}"),
    };
    let mut name = None;
    let mut size = None;
    for (k, v) in fields {
        match (k.as_str(), v) {
            ("name", Value::String(s)) => name = Some(s.clone()),
            ("size", Value::U64(n))    => size = Some(*n),
            _ => {}
        }
    }
    (name.unwrap(), size.unwrap())
}

// ── Integration test — attempts full instantiate; documents the gap ──

/// Attempt to instantiate the compose-dynlink adapter composed .wasm
/// with our BootstrapHost registered. Expected to fail at
/// instantiation because `wasmos:runtime/component-model` isn't
/// satisfied — but if the failure is anything OTHER than "missing
/// wasmos:runtime import", the test flags it as regression in what
/// the abstraction auto-satisfies.
///
/// When a native `wasmos:runtime/component-model` HostCall handler
/// lands (or the composed .wasm gains a fourth wac-plug layer
/// against `adapter-wasmtime.wasm` that absorbs wasmos:runtime →
/// host:wasmtime and the abstraction gains host:wasmtime satisfier),
/// this test's expected failure flips to expected success.
#[tokio::test]
async fn compose_dynlink_composed_wasm_instantiate() {
    let composed_path = target_wasm(
        "compose_dynlink_adapter.composed.wasm",
        "run tests/e2e-compose-dynlink/verify-compose.sh first",
    );
    // Use a small stand-in for the provider byte-blob — real
    // execution would use a compiled compose:dynlink provider .wasm
    // here; for the shape check any bytes suffice.
    let provider_bytes = Bytes::from_static(b"\0asm\x01\0\0\0");

    let runtime = SelectedRuntime::new(RuntimeConfig::default())
        .expect("runtime");

    let composed_bytes = std::fs::read(&composed_path).expect("read composed");
    let component = match runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: composed_bytes.into(),
                name: Some("compose_dynlink_composed".into()),
            },
            Default::default(),
        )
        .await
    {
        Ok(c) => c,
        Err(e) => panic!("compile_component failed unexpectedly: {e}"),
    };

    let bootstrap = BootstrapHost::new()
        .with_artifact("nested", "compose-dynlink-provider", "sha256:00", provider_bytes);
    // Interface names in HostImports must include the WIT version
    // suffix — the abstraction matches import-descriptor strings
    // verbatim against registered keys.
    let imports = HostImports::new()
        .register("host:bootstrap/bootstrap@0.1.0", std::sync::Arc::new(bootstrap));

    let ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_host_imports(imports);

    // Expected: instantiate fails because wasmos:runtime/component-model
    // has no satisfier. Assert the failure message names it — if the
    // error changes shape or (unlikely today) instantiation starts
    // succeeding, this test flags the change.
    match runtime.instantiate(&component, ctx).await {
        Ok(_) => {
            // Great — a wasmos:runtime satisfier must have landed
            // since this test was written. Update the assertions
            // below to actually call `run` and check the return.
            panic!(
                "instantiate succeeded — the wasmos:runtime satisfier must \
                 have landed. Update this test to exercise the full flow: \
                 call `run` on the instance + assert on the returned s32."
            );
        }
        Err(e) => {
            let msg = e.to_string();
            let expected_marker = "wasmos:runtime";
            assert!(
                msg.contains(expected_marker)
                    || msg.contains("host:wasmtime")
                    || msg.contains("component-model"),
                "expected instantiate error to name the missing wasmos:runtime / \
                 host:wasmtime import; got: {msg}",
            );
        }
    }
}

fn target_wasm(basename: &str, hint: &str) -> std::path::PathBuf {
    // Walk up from CARGO_MANIFEST_DIR to the workspace root, then into
    // target/wasm32-wasip1/release. Fixed layout — matches every wasm
    // fixture in this repo.
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let ws_root = Path::new(&manifest)
        .ancestors()
        .find(|p| p.join("Cargo.lock").exists() && p.join("crates").exists())
        .expect("locate workspace root");
    let path = ws_root.join("target").join("wasm32-wasip1").join("release").join(basename);
    if !path.exists() {
        panic!(
            "{basename} not present at {} — {hint}",
            path.display()
        );
    }
    path
}
