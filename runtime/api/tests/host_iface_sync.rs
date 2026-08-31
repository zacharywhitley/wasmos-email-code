// Contract-required shapes in this file:
//  - `touch()` returns RuntimeResult<()> because the emitted trait
//    body wraps it; source-level clippy sees the naked fn and flags
//    it as unnecessarily wrapped.
//  - Several `#[tokio::test]` fns don't actually `.await` anything;
//    the tokio attribute matches the existing host_iface test files
//    for consistency.
#![allow(clippy::unnecessary_wraps, clippy::unused_async, clippy::unused_self)]

//! ADR-0029 §Phase 6.9-follow-on — integration tests for the
//! `#[host_iface(sync)]` attribute-macro variant.
//!
//! Companion to `host_iface_macro.rs` — same dispatch shape but the
//! macro emits `impl SyncHostCall` (no async_trait, no `.await` on
//! the dispatch call) instead of `impl HostCall`. Consumers whose
//! backends do their work synchronously (ducklink pattern) reach
//! for this variant so they don't have to sprinkle `async fn call {
//! sync_body }` wrappers across their method surface.
//!
//! Verifies:
//! * Sync-mode `#[host_iface(sync)]` emits a working
//!   `impl SyncHostCall` on the target type.
//! * Kebab-case auto-derivation + `#[method("...")]` override work
//!   identically to the async variant.
//! * Unknown-method dispatch surfaces the same clean error shape.
//! * `SyncHostCallAdapter` wraps the emitted impl into an
//!   `Arc<dyn HostCall>` so it plugs into `HostImports` alongside
//!   async handlers.
//! * The sync body runs verbatim without any tokio bridging
//!   (indirectly proven — the sync fn is called from a `.await`
//!   site inside the adapter, resolving on first poll).

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostCallCtxImpl, HostImports, RuntimeResult, SyncHostCall,
    SyncHostCallAdapter, Value,
};

/// No-op stub — mirror of the async test file's `StubCtx`. Sync
/// handlers still take `&mut HostCallContext<'_>`, so the ctx
/// scaffolding is unchanged.
struct StubCtx;
impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        panic!("test handler shouldn't need new_host_resource")
    }
    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        panic!("test handler shouldn't need resource_rep")
    }
}

fn stub_ctx() -> HostCallContext<'static> {
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
    HostCallContext::new(boxed)
}

// ── Sync consumer type — mirror of async tests' EchoBackend ─────────
struct EchoBackend {
    prefix: u32,
}

#[host_iface(sync)]
impl EchoBackend {
    /// Auto-kebab: `read_config` → `read-config`.
    fn read_config(
        &self,
        _ctx: &mut HostCallContext<'_>,
        key: String,
    ) -> RuntimeResult<String> {
        Ok(format!("{}::{key}", self.prefix))
    }

    /// Manual override; also proves `#[method]` works in sync mode.
    #[method("do-count")]
    fn count(
        &self,
        _ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<u32> {
        Ok(u32::try_from(args.len()).unwrap_or(u32::MAX))
    }

    /// Unit return — verifies the wrap emits Ok(vec![]) in sync mode.
    fn touch(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<()> {
        Ok(())
    }
}

#[tokio::test]
async fn sync_iface_dispatches_auto_kebab_method() {
    let backend = EchoBackend { prefix: 7 };
    let mut ctx = stub_ctx();
    let out = backend
        .call(&mut ctx, "read-config", vec![Value::String("k".into())])
        .expect("dispatch");
    assert_eq!(out, vec![Value::String("7::k".into())]);
}

#[tokio::test]
async fn sync_iface_honours_method_override() {
    let backend = EchoBackend { prefix: 0 };
    let mut ctx = stub_ctx();
    let out = backend
        .call(&mut ctx, "do-count", vec![Value::U32(1), Value::U32(2)])
        .expect("dispatch");
    assert_eq!(out, vec![Value::U32(2)]);
}

#[tokio::test]
async fn sync_iface_handles_unit_return() {
    let backend = EchoBackend { prefix: 0 };
    let mut ctx = stub_ctx();
    let out = backend.call(&mut ctx, "touch", vec![]).expect("dispatch");
    assert_eq!(out, Vec::<Value>::new(), "unit lifts to empty return");
}

#[tokio::test]
async fn sync_iface_unknown_method_errors_cleanly() {
    let backend = EchoBackend { prefix: 0 };
    let mut ctx = stub_ctx();
    let err = backend
        .call(&mut ctx, "not-a-method", vec![])
        .expect_err("unknown method should error");
    let msg = format!("{err}");
    assert!(
        msg.contains("host_iface") && msg.contains("not-a-method"),
        "error should name the macro + unknown method: {msg}"
    );
    // Registered methods list should include the kebab names + override.
    assert!(
        msg.contains("read-config") && msg.contains("do-count") && msg.contains("touch"),
        "error should enumerate registered methods: {msg}"
    );
}

/// End-to-end proof: an emitted `impl SyncHostCall` wraps through
/// `SyncHostCallAdapter` into an `Arc<dyn HostCall>` on
/// `HostImports`, and the async dispatch resolves to the sync
/// backend's return values.
#[tokio::test]
async fn sync_iface_plugs_into_host_imports_via_adapter() {
    let imports = HostImports::new().register(
        "test:sync/echo",
        std::sync::Arc::new(SyncHostCallAdapter::new(EchoBackend { prefix: 42 })),
    );

    let handler = imports.get("test:sync/echo").expect("registered");
    let mut ctx = stub_ctx();
    let out = handler
        .call(&mut ctx, "read-config", vec![Value::String("hi".into())])
        .await
        .expect("dispatch");
    assert_eq!(out, vec![Value::String("42::hi".into())]);
}

/// Even simpler consumer path: `HostImports::register_sync` takes
/// the emitted `impl SyncHostCall` directly (no explicit
/// `SyncHostCallAdapter::new(...)`).
#[tokio::test]
async fn sync_iface_via_register_sync() {
    let imports = HostImports::new().register_sync(
        "test:sync/echo2",
        EchoBackend { prefix: 100 },
    );

    let handler = imports.get("test:sync/echo2").expect("registered");
    let mut ctx = stub_ctx();
    let out = handler
        .call(&mut ctx, "touch", vec![])
        .await
        .expect("dispatch");
    assert_eq!(out, Vec::<Value>::new());
}
