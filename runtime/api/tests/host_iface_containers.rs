//! ADR-0029 §Phase 6.7.c — integration tests for `#[host_iface]`
//! container-type support.
//!
//! Both directions:
//!   * Args — Option<T>, Vec<u8> (Bytes), Vec<primitive> (List)
//!   * Returns — same set
//!
//! Nested containers (Option<Vec<T>>, Vec<Option<T>>) are out of scope
//! for this landing; classifier unit tests in the api-macros crate
//! guard the rejection.

use wasmos_runtime_api::{
    host_iface, Bytes, HostCall, HostCallContext, HostCallCtxImpl, RuntimeResult, Value,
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

struct Containers;

#[host_iface]
impl Containers {
    // ─── Returns ───────────────────────────────────────────────

    async fn opt_none(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Option<u32>> {
        Ok(None)
    }

    async fn opt_some(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Option<u32>> {
        Ok(Some(42))
    }

    async fn opt_value_none(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Option<Value>> {
        Ok(None)
    }

    async fn opt_value_some(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Option<Value>> {
        Ok(Some(Value::String("hi".into())))
    }

    async fn opt_string(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Option<String>> {
        Ok(Some("hello".into()))
    }

    async fn make_bytes(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Vec<u8>> {
        Ok(vec![0xDE, 0xAD, 0xBE, 0xEF])
    }

    async fn make_u32_list(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Vec<u32>> {
        Ok(vec![1, 2, 3])
    }

    async fn make_string_list(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Vec<String>> {
        Ok(vec!["a".into(), "b".into()])
    }

    // ─── Args (lift + echo pattern) ────────────────────────────

    async fn accept_opt_u32(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Option<u32>,
    ) -> RuntimeResult<u32> {
        Ok(v.unwrap_or(0))
    }

    async fn accept_opt_value(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Option<Value>,
    ) -> RuntimeResult<Value> {
        Ok(v.unwrap_or(Value::Unit))
    }

    async fn accept_bytes(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Vec<u8>,
    ) -> RuntimeResult<u32> {
        Ok(v.iter().map(|b| *b as u32).sum())
    }

    async fn accept_u32_list(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Vec<u32>,
    ) -> RuntimeResult<u32> {
        Ok(v.iter().sum())
    }

    async fn accept_string_list_count(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Vec<String>,
    ) -> RuntimeResult<u32> {
        Ok(v.len() as u32)
    }
}

// ─── Return tests ──────────────────────────────────────────────

#[tokio::test]
async fn return_option_none_wraps_as_value_option_none() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "opt-none", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::Option(None)]);
}

#[tokio::test]
async fn return_option_some_primitive_wraps_correctly() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "opt-some", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::Option(Some(Box::new(Value::U32(42))))]);
}

#[tokio::test]
async fn return_option_value_none() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "opt-value-none", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::Option(None)]);
}

#[tokio::test]
async fn return_option_value_some_passes_value_through() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "opt-value-some", vec![]).await.expect("call");
    assert_eq!(
        out,
        vec![Value::Option(Some(Box::new(Value::String("hi".into()))))]
    );
}

#[tokio::test]
async fn return_option_string() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "opt-string", vec![]).await.expect("call");
    assert_eq!(
        out,
        vec![Value::Option(Some(Box::new(Value::String("hello".into()))))]
    );
}

#[tokio::test]
async fn return_vec_u8_becomes_value_bytes_not_list() {
    // Load-bearing: Vec<u8> MUST short-circuit to Value::Bytes
    // (not fall through to Value::List of Value::U8 elements).
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "make-bytes", vec![]).await.expect("call");
    assert_eq!(
        out,
        vec![Value::Bytes(Bytes::from(vec![0xDE, 0xAD, 0xBE, 0xEF]))]
    );
}

#[tokio::test]
async fn return_vec_of_primitive_becomes_value_list() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "make-u32-list", vec![]).await.expect("call");
    assert_eq!(
        out,
        vec![Value::List(vec![
            Value::U32(1),
            Value::U32(2),
            Value::U32(3),
        ])]
    );
}

#[tokio::test]
async fn return_vec_of_string() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "make-string-list", vec![]).await.expect("call");
    assert_eq!(
        out,
        vec![Value::List(vec![
            Value::String("a".into()),
            Value::String("b".into()),
        ])]
    );
}

// ─── Arg tests ─────────────────────────────────────────────────

#[tokio::test]
async fn arg_option_u32_some_lifts() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "accept-opt-u32",
            vec![Value::Option(Some(Box::new(Value::U32(7))))],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(7)]);
}

#[tokio::test]
async fn arg_option_u32_none_lifts_to_none() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b
        .call(&mut ctx, "accept-opt-u32", vec![Value::Option(None)])
        .await
        .expect("call");
    // unwrap_or(0)
    assert_eq!(out, vec![Value::U32(0)]);
}

#[tokio::test]
async fn arg_option_primitive_errors_on_inner_variant_mismatch() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let e = b
        .call(
            &mut ctx,
            "accept-opt-u32",
            vec![Value::Option(Some(Box::new(Value::String("bad".into()))))],
        )
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("U32"), "err missing expected variant: {msg}");
    assert!(msg.contains("Option payload"), "err missing context: {msg}");
}

#[tokio::test]
async fn arg_option_errors_on_outer_variant_mismatch() {
    let b = Containers;
    let mut ctx = stub_ctx();
    // Not a Value::Option at all.
    let e = b
        .call(&mut ctx, "accept-opt-u32", vec![Value::U32(1)])
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("Option"), "err missing expected outer: {msg}");
}

#[tokio::test]
async fn arg_option_value_lifts_raw_value() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "accept-opt-value",
            vec![Value::Option(Some(Box::new(Value::Bool(true))))],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::Bool(true)]);
}

#[tokio::test]
async fn arg_option_value_none_lifts_to_none() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b
        .call(&mut ctx, "accept-opt-value", vec![Value::Option(None)])
        .await
        .expect("call");
    // unwrap_or(Value::Unit)
    assert_eq!(out, vec![Value::Unit]);
}

#[tokio::test]
async fn arg_vec_u8_lifts_from_value_bytes() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "accept-bytes",
            vec![Value::Bytes(Bytes::from(vec![1u8, 2, 3, 4]))],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(10)]);
}

#[tokio::test]
async fn arg_vec_u8_errors_on_non_bytes_value() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let e = b
        .call(&mut ctx, "accept-bytes", vec![Value::U32(1)])
        .await
        .expect_err("must error");
    assert!(e.to_string().contains("Bytes"), "err: {e}");
}

/// ADR-0029 D2 Session 14 — the classifier accepts Vec<u8> args as
/// Value::List<Value::U8> in addition to Value::Bytes. Adapters that
/// unpack `list<u8>` (like wasmtime's component-model async_bridge)
/// hand handlers a Value::List with U8 elements; consumers should
/// see identical Vec<u8> at the handler regardless of wire shape.
#[tokio::test]
async fn arg_vec_u8_lifts_from_value_list_of_u8() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "accept-bytes",
            vec![Value::List(vec![
                Value::U8(1),
                Value::U8(2),
                Value::U8(3),
                Value::U8(4),
            ])],
        )
        .await
        .expect("call");
    // Same result as arg_vec_u8_lifts_from_value_bytes above —
    // consumer handler observes identical bytes.
    assert_eq!(out, vec![Value::U32(10)]);
}

/// Non-U8 elements inside the Value::List still fail the arg lift
/// (mixed-type lists are protocol errors, not silent coercion).
#[tokio::test]
async fn arg_vec_u8_errors_on_list_with_non_u8_element() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let e = b
        .call(
            &mut ctx,
            "accept-bytes",
            vec![Value::List(vec![Value::U8(1), Value::U32(2)])],
        )
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("U8"), "err missing expected U8 hint: {msg}");
    assert!(
        msg.contains("List element"),
        "err missing List element context: {msg}"
    );
}

#[tokio::test]
async fn arg_vec_of_primitive_lifts_from_value_list() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "accept-u32-list",
            vec![Value::List(vec![
                Value::U32(1),
                Value::U32(2),
                Value::U32(3),
            ])],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(6)]);
}

#[tokio::test]
async fn arg_vec_of_primitive_errors_on_inner_variant_mismatch() {
    let b = Containers;
    let mut ctx = stub_ctx();
    // First element is U32, second is Bool — expected all-U32.
    let e = b
        .call(
            &mut ctx,
            "accept-u32-list",
            vec![Value::List(vec![Value::U32(1), Value::Bool(true)])],
        )
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("U32"), "err missing expected inner: {msg}");
    assert!(msg.contains("List element"), "err missing context: {msg}");
}

#[tokio::test]
async fn arg_vec_of_string_lifts() {
    let b = Containers;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "accept-string-list-count",
            vec![Value::List(vec![
                Value::String("x".into()),
                Value::String("y".into()),
                Value::String("z".into()),
            ])],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(3)]);
}
