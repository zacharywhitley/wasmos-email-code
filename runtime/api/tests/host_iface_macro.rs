//! ADR-0029 §Phase 6.6 — integration tests for the `#[host_iface]`
//! attribute macro.
//!
//! Exercises the macro against a real `HostCallCtxImpl` stub +
//! `HostCallContext` — proves the generated `impl HostCall`
//! dispatches correctly to auto-derived kebab-case method names,
//! honours `#[method("...")]` overrides, and surfaces a clean error
//! for unknown methods.

use std::sync::Arc;

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, RuntimeResult, Value, host_iface,
};

/// A no-op `HostCallCtxImpl`: enough to construct a
/// `HostCallContext` for tests where the handler doesn't touch
/// `ctx`. Same shape as the api-crate's own `builder_tests::StubCtx`
/// (Phase 6.4). Duplicated in the integration test because the api
/// crate's `builder_tests` module is `#[cfg(test)]`-private.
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
    // Leak the StubCtx so the returned HostCallContext borrows a
    // 'static ref — the tests below are all single-shot.
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
    HostCallContext::new(boxed)
}

/// Test consumer type — the macro promotes methods on this impl into
/// a `HostCall` implementation.
struct EchoBackend {
    prefix: u32,
}

#[host_iface]
impl EchoBackend {
    // Auto-derived name: "identity" (single word, no underscores).
    async fn identity(
        &self,
        _ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        Ok(args)
    }

    // Auto-derived name: "add-prefix" (kebab-cased from
    // `add_prefix`).
    async fn add_prefix(
        &self,
        _ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Return `prefix` as first, then the args.
        let mut out = vec![Value::U32(self.prefix)];
        out.extend(args);
        Ok(out)
    }

    // Explicit override — the wit-bindgen resource-method shape
    // that auto-derivation can't produce.
    #[method("[method]connection.execute")]
    async fn connection_execute(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        Ok(vec![Value::U32(42)])
    }

    // A sync helper (non-async) must be preserved by the macro
    // untouched — proves the auto-detection is limited to async fns
    // matching the HostCall signature.
    #[allow(dead_code)]
    fn helper(&self) -> u32 {
        self.prefix * 2
    }
}

#[tokio::test]
async fn dispatches_auto_derived_kebab_case_name() {
    let backend = EchoBackend { prefix: 7 };
    let mut ctx = stub_ctx();
    let out = backend
        .call(&mut ctx, "identity", vec![Value::U32(1), Value::U32(2)])
        .await
        .expect("identity dispatch");
    assert_eq!(out, vec![Value::U32(1), Value::U32(2)]);
}

#[tokio::test]
async fn dispatches_multi_word_kebab_case_name() {
    let backend = EchoBackend { prefix: 100 };
    let mut ctx = stub_ctx();
    let out = backend
        .call(&mut ctx, "add-prefix", vec![Value::U32(3)])
        .await
        .expect("add-prefix dispatch");
    assert_eq!(out, vec![Value::U32(100), Value::U32(3)]);
}

#[tokio::test]
async fn dispatches_explicit_method_override_wit_shape() {
    let backend = EchoBackend { prefix: 0 };
    let mut ctx = stub_ctx();
    let out = backend
        .call(&mut ctx, "[method]connection.execute", vec![])
        .await
        .expect("wit-shape dispatch");
    assert_eq!(out, vec![Value::U32(42)]);
}

#[tokio::test]
async fn unknown_method_surfaces_error_listing_registered_names() {
    let backend = EchoBackend { prefix: 0 };
    let mut ctx = stub_ctx();
    let e = backend
        .call(&mut ctx, "no-such-method", vec![])
        .await
        .expect_err("unknown method must error");
    let msg = e.to_string();
    // The error names the missing method + lists what IS registered
    // so consumers can tell whether they mistyped or forgot to
    // implement it.
    assert!(
        msg.contains("no-such-method"),
        "expected missing name in error: {msg}"
    );
    assert!(
        msg.contains("identity"),
        "expected registered names listed: {msg}"
    );
    assert!(
        msg.contains("add-prefix"),
        "expected registered names listed: {msg}"
    );
    assert!(
        msg.contains("[method]connection.execute"),
        "expected explicit-override name listed: {msg}"
    );
}

#[tokio::test]
async fn works_via_dyn_host_call_trait_object() {
    // Downstream registration code holds `Arc<dyn HostCall>`. Prove
    // the macro-generated impl coerces cleanly — a common broken
    // shape would be a trait bound that only holds for the concrete
    // type but not the object.
    let backend: Arc<dyn HostCall> = Arc::new(EchoBackend { prefix: 3 });
    let mut ctx = stub_ctx();
    let out = backend
        .call(&mut ctx, "add-prefix", vec![])
        .await
        .expect("dyn dispatch");
    assert_eq!(out, vec![Value::U32(3)]);
}
