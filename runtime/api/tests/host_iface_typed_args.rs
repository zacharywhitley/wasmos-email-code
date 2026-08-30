//! ADR-0029 §Phase 6.7.b — integration tests for `#[host_iface]`
//! typed-arg support.
//!
//! Verifies the macro lifts positional args from `Vec<Value>` into
//! typed positional params, produces clean errors on arity + type
//! mismatch, and keeps the Phase 6.6 `Vec<Value>` passthrough shape
//! working alongside typed methods on the same impl block.

use wasmos_runtime_api::{
    host_iface, HostCall, HostCallContext, HostCallCtxImpl, RuntimeResult, Value,
};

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

/// One backend that mixes: zero-arg, one-arg, two-arg,
/// three-different-primitives, Value-typed arg, Value passthrough
/// (backward compat), and mixed alongside typed methods.
struct MixedArgs;

#[host_iface]
impl MixedArgs {
    // Zero-arg method — arity check must reject anything but empty
    // args.
    async fn ping(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<u32> {
        Ok(7)
    }

    // One typed arg — u32.
    async fn double(
        &self,
        _ctx: &mut HostCallContext<'_>,
        n: u32,
    ) -> RuntimeResult<u32> {
        Ok(n.saturating_mul(2))
    }

    // Two typed args of different primitive kinds.
    async fn concat_id_name(
        &self,
        _ctx: &mut HostCallContext<'_>,
        id: u32,
        name: String,
    ) -> RuntimeResult<String> {
        Ok(format!("{name}#{id}"))
    }

    // Three primitives + typed return — a full ducklink-shape
    // migration case.
    async fn triple_add(
        &self,
        _ctx: &mut HostCallContext<'_>,
        a: i64,
        b: i64,
        c: i64,
    ) -> RuntimeResult<i64> {
        Ok(a.saturating_add(b).saturating_add(c))
    }

    // Value-typed arg — the macro passes the raw Value through.
    async fn echo_value(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Value,
    ) -> RuntimeResult<Value> {
        Ok(v)
    }

    // Backward-compat: single `Vec<Value>` arg still works
    // alongside typed methods on the same impl.
    async fn legacy_passthrough(
        &self,
        _ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        Ok(args)
    }
}

#[tokio::test]
async fn zero_arg_method_dispatches_on_empty_args() {
    let b = MixedArgs;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "ping", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::U32(7)]);
}

#[tokio::test]
async fn zero_arg_method_errors_on_non_empty_args() {
    let b = MixedArgs;
    let mut ctx = stub_ctx();
    let e = b
        .call(&mut ctx, "ping", vec![Value::U32(1)])
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("ping"), "err missing method name: {msg}");
    assert!(msg.contains("0 args"), "err missing expected arity: {msg}");
    assert!(msg.contains("got 1"), "err missing actual arity: {msg}");
}

#[tokio::test]
async fn one_typed_arg_lifts_from_matching_variant() {
    let b = MixedArgs;
    let mut ctx = stub_ctx();
    let out = b
        .call(&mut ctx, "double", vec![Value::U32(21)])
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(42)]);
}

#[tokio::test]
async fn one_typed_arg_errors_on_variant_mismatch() {
    let b = MixedArgs;
    let mut ctx = stub_ctx();
    // Pass a String where U32 is expected.
    let e = b
        .call(&mut ctx, "double", vec![Value::String("nope".into())])
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("double"), "err missing method: {msg}");
    assert!(msg.contains("arg 0"), "err missing arg index: {msg}");
    assert!(msg.contains("U32"), "err missing expected variant: {msg}");
}

#[tokio::test]
async fn one_typed_arg_errors_on_arity_mismatch() {
    let b = MixedArgs;
    let mut ctx = stub_ctx();
    let e = b
        .call(&mut ctx, "double", vec![Value::U32(1), Value::U32(2)])
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("double"), "err missing method: {msg}");
    assert!(msg.contains("1 args"), "err missing expected arity: {msg}");
    assert!(msg.contains("got 2"), "err missing actual arity: {msg}");
}

#[tokio::test]
async fn two_typed_args_of_different_kinds_lift_positionally() {
    let b = MixedArgs;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "concat-id-name",
            vec![Value::U32(42), Value::String("widget".into())],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::String("widget#42".into())]);
}

#[tokio::test]
async fn three_typed_args_all_same_kind() {
    let b = MixedArgs;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "triple-add",
            vec![Value::S64(1), Value::S64(2), Value::S64(3)],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::S64(6)]);
}

#[tokio::test]
async fn value_arg_receives_raw_value() {
    let b = MixedArgs;
    let mut ctx = stub_ctx();
    let out = b
        .call(&mut ctx, "echo-value", vec![Value::Bool(true)])
        .await
        .expect("call");
    assert_eq!(out, vec![Value::Bool(true)]);
}

#[tokio::test]
async fn legacy_vec_value_passthrough_still_works_alongside_typed() {
    // Same impl block has BOTH typed methods and a Vec<Value>
    // passthrough method. Both must dispatch correctly.
    let b = MixedArgs;
    let mut ctx = stub_ctx();

    // Typed method dispatches with lifting.
    let typed = b
        .call(&mut ctx, "double", vec![Value::U32(5)])
        .await
        .expect("typed dispatch");
    assert_eq!(typed, vec![Value::U32(10)]);

    // Passthrough method dispatches with raw args.
    let passthrough = b
        .call(
            &mut ctx,
            "legacy-passthrough",
            vec![Value::U32(1), Value::String("a".into()), Value::Bool(true)],
        )
        .await
        .expect("passthrough dispatch");
    assert_eq!(
        passthrough,
        vec![Value::U32(1), Value::String("a".into()), Value::Bool(true)]
    );
}

#[tokio::test]
async fn type_mismatch_error_names_the_actual_value_variant() {
    // Regression guard for the error-message shape: the mismatch
    // message must include enough info for a consumer to see WHAT
    // was passed, not just WHAT was expected.
    let b = MixedArgs;
    let mut ctx = stub_ctx();
    let e = b
        .call(
            &mut ctx,
            "concat-id-name",
            vec![Value::Bool(true), Value::String("x".into())],
        )
        .await
        .expect_err("must error");
    let msg = e.to_string();
    // Expected variant AND actual variant should both appear.
    assert!(msg.contains("U32"), "err missing expected variant: {msg}");
    assert!(msg.contains("Bool"), "err missing actual value info: {msg}");
}
