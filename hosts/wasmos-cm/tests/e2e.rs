//! Phase 6.8.b Session 1 — end-to-end integration test proving the
//! `#[host_iface]`-generated HostCall dispatch actually delivers wire
//! `Value`s to the consumer's `ComponentRuntimeHost` trait impl and
//! carries the response back the same way.
//!
//! Runs entirely through the wasmos public API (`HostImports.get`,
//! `HostCall::call`), so a regression in either the macro's dispatch
//! or the WitBridge classifier surfaces here.

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::{HostCallContext, HostCallCtxImpl, HostImports, RuntimeResult, Value};

use wasmcm_cmhost_wasmos::{
    add_component_runtime_to_wasmos_imports, ComponentId, ComponentRuntimeHost,
    COMPONENT_RUNTIME_IFACE,
};

/// Minimal HostCallCtxImpl for tests. The demonstrator method doesn't
/// touch ctx; the panics guard against Session-2+ methods reaching
/// resource-table plumbing that isn't wired here yet.
struct StubCtx;
impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        panic!("Session 1 demonstrator doesn't allocate host resources")
    }
    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        panic!("Session 1 demonstrator doesn't decode host resources")
    }
}

fn stub_ctx() -> HostCallContext<'static> {
    // Leak strategy matches the wasmos-side host_iface tests
    // (host_iface_macro.rs) — the test is single-shot, so a leaked
    // Box is fine and keeps the ctx's borrow 'static-clean.
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
    HostCallContext::new(boxed)
}

/// A trivial ComponentRuntimeHost impl that echoes a deterministic
/// export-name list based on the component id. Just enough to prove
/// the u32 id round-tripped correctly.
struct FakeHost;

#[async_trait]
impl ComponentRuntimeHost for FakeHost {
    async fn component_export_names(&self, component: ComponentId) -> Vec<String> {
        // Return a distinctive shape per-id so the test can assert
        // both directions crossed the boundary intact.
        vec![
            format!("cid={}", component.0),
            "run".into(),
            "start".into(),
        ]
    }
}

#[tokio::test]
async fn component_export_names_dispatches_through_host_imports() {
    // 1. Build the wasmos HostImports and install our fake host.
    let mut imports = HostImports::new();
    add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(FakeHost));

    // 2. Look up the installed handler by interface name (mirrors
    //    what a wasmos runtime does when a component import name
    //    matches).
    let handler = imports
        .get(COMPONENT_RUNTIME_IFACE)
        .expect("component-runtime interface registered")
        .clone();

    // 3. Invoke the method the same way the runtime would: by wire
    //    name, with wire-shaped Value args. The macro-generated
    //    dispatch decodes the u32, calls FakeHost, and encodes the
    //    Vec<String> back into a Vec<Value>.
    let mut ctx = stub_ctx();
    let out = handler
        .call(&mut ctx, "component-export-names", vec![Value::U32(42)])
        .await
        .expect("dispatch succeeds");

    // 4. Assert the return shape. A Vec<String> lifts to a single
    //    Value::List of Value::String — one result Value, containing
    //    three list elements.
    assert_eq!(out.len(), 1, "expect one return Value carrying the list");
    let list = match &out[0] {
        Value::List(items) => items,
        other => panic!("expected Value::List, got {other:?}"),
    };
    assert_eq!(list.len(), 3);
    assert_eq!(list[0], Value::String("cid=42".into()));
    assert_eq!(list[1], Value::String("run".into()));
    assert_eq!(list[2], Value::String("start".into()));
}

#[tokio::test]
async fn unknown_method_returns_clean_error() {
    // The macro's dispatch table only knows the methods actually
    // present in the #[host_iface]-marked impl block; any other name
    // must surface an error rather than panic.
    let mut imports = HostImports::new();
    add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(FakeHost));

    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();
    let mut ctx = stub_ctx();

    let err = handler
        .call(&mut ctx, "does-not-exist", vec![])
        .await
        .expect_err("unknown method should error");
    // Just check the error mentions the bogus method name — exact
    // wording is the macro's contract, not this crate's.
    let msg = err.to_string();
    assert!(
        msg.contains("does-not-exist"),
        "err should name the unknown method: {msg}"
    );
}

#[tokio::test]
async fn preserves_id_zero_and_max_boundaries() {
    // u32 boundary values — proves the classifier's u32 codec doesn't
    // truncate at the edges. Regression-catcher for any future
    // ComponentId → real WitBridge upgrade.
    let mut imports = HostImports::new();
    add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(FakeHost));
    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();

    for id in [0u32, 1, u32::MAX] {
        let mut ctx = stub_ctx();
        let out = handler
            .call(&mut ctx, "component-export-names", vec![Value::U32(id)])
            .await
            .expect("dispatch");
        let list = match &out[0] {
            Value::List(items) => items,
            other => panic!("expected Value::List, got {other:?}"),
        };
        assert_eq!(list[0], Value::String(format!("cid={id}")));
    }
}
