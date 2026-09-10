//! ADR-0029 §Phase 6.7.a — integration tests for `#[host_iface]`
//! typed-return support.
//!
//! Verifies the macro auto-wraps `RuntimeResult<T>` returns for each
//! supported T. Complements `host_iface_macro.rs` (Phase 6.6 MVP —
//! `Vec<Value>` passthrough only).

use std::any::Any;

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, RuntimeError, RuntimeResult, Value, host_iface,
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

// Silence the `Any` unused-import when this variant grows: keep the
// `_ = std::mem::size_of::<&dyn Any>();`-style anchor via the
// StubCtx impl above. We import Any so future test additions can
// downcast without re-adding the import.
#[allow(dead_code)]
fn _any_use() -> Option<&'static dyn Any> {
    None
}

fn stub_ctx() -> HostCallContext<'static> {
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
    HostCallContext::new(boxed)
}

/// One method per supported return shape — the macro must generate
/// the right wrapping for each.
struct TypedReturns;

#[host_iface]
impl TypedReturns {
    // Passthrough — Vec<Value> stays as-is.
    async fn passthrough(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        Ok(vec![Value::U32(1), Value::U32(2)])
    }

    // Unit — becomes Ok(vec![]).
    async fn void_method(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<()> {
        Ok(())
    }

    // Value — becomes Ok(vec![v]).
    async fn one_value(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<Value> {
        Ok(Value::String("hi".into()))
    }

    // Each primitive → matching Value variant.
    async fn get_bool(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<bool> {
        Ok(true)
    }
    async fn get_i32(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<i32> {
        Ok(-7)
    }
    async fn get_u32(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<u32> {
        Ok(42)
    }
    async fn get_i64(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<i64> {
        Ok(-1_000_000)
    }
    async fn get_u64(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<u64> {
        Ok(1_000_000_000_000)
    }
    async fn get_f32(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<f32> {
        Ok(2.5)
    }
    async fn get_f64(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<f64> {
        Ok(3.14159)
    }
    async fn get_char(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<char> {
        Ok('W')
    }
    async fn get_string(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<String> {
        Ok("hello".into())
    }

    // Method that returns an error — Err propagates through the
    // wrap unchanged.
    async fn always_errors(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _args: Vec<Value>,
    ) -> RuntimeResult<u32> {
        Err(RuntimeError::msg("deliberate test failure"))
    }
}

#[tokio::test]
async fn passthrough_vec_value_returns_unchanged() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "passthrough", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::U32(1), Value::U32(2)]);
}

#[tokio::test]
async fn unit_return_wraps_as_empty_vec() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "void-method", vec![]).await.expect("call");
    assert!(
        out.is_empty(),
        "unit return must map to empty vec, got {out:?}"
    );
}

#[tokio::test]
async fn value_return_wraps_as_single_element_vec() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "one-value", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::String("hi".into())]);
}

#[tokio::test]
async fn primitive_bool() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "get-bool", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::Bool(true)]);
}

#[tokio::test]
async fn primitive_i32_maps_to_s32() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "get-i32", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::S32(-7)]);
}

#[tokio::test]
async fn primitive_u32() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "get-u32", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::U32(42)]);
}

#[tokio::test]
async fn primitive_i64_maps_to_s64() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "get-i64", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::S64(-1_000_000)]);
}

#[tokio::test]
async fn primitive_u64() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "get-u64", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::U64(1_000_000_000_000)]);
}

#[tokio::test]
async fn primitive_f32() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "get-f32", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::F32(2.5)]);
}

#[tokio::test]
async fn primitive_f64() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "get-f64", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::F64(3.14159)]);
}

#[tokio::test]
async fn primitive_char() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "get-char", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::Char('W')]);
}

#[tokio::test]
async fn primitive_string() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "get-string", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::String("hello".into())]);
}

#[tokio::test]
async fn error_return_propagates_through_wrap() {
    let b = TypedReturns;
    let mut ctx = stub_ctx();
    let e = b
        .call(&mut ctx, "always-errors", vec![])
        .await
        .expect_err("must error");
    assert!(
        e.to_string().contains("deliberate test failure"),
        "error message lost: {e}"
    );
}
