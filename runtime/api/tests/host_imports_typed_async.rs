//! ADR-0029 D2 polish (2026-09-02) — TypedMethodHandler + async
//! `HostCallBuilder::method_typed` companion tests.
//!
//! Sibling of `host_imports_typed.rs` for the async path. Verifies
//! the typed_method_handler! macro expands correctly, the async
//! typed handler dispatches through the built `Arc<dyn HostCall>`,
//! precedence over untyped async registrations, and diagnostic
//! quality on shape mismatch.

use wasmos_runtime_api::{
    HostCallBuilder, HostCallContext, HostCallCtxImpl, RuntimeError, RuntimeResult, Value,
    typed_method_handler,
};

struct StubCtx;
impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(&mut self, _iface: &str, _res: &str, _rep: u32) -> RuntimeResult<Value> {
        Err(RuntimeError::msg("stub ctx: no resource allocation"))
    }
    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        Err(RuntimeError::msg("stub ctx: no resource rep recovery"))
    }
}

// ── typed_method_handler! macro end-to-end ────────────────────

#[tokio::test]
async fn async_method_typed_scalar_dispatches_end_to_end() {
    let hc = HostCallBuilder::new()
        .method_typed(
            "double",
            typed_method_handler!(|_ctx, n: i32| -> i32 { Ok(n * 2) }),
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let out = hc
        .call(&mut ctx, "double", vec![Value::S32(21)])
        .await
        .unwrap();
    assert_eq!(out, vec![Value::S32(42)]);
}

#[tokio::test]
async fn async_method_typed_tuple_i32_i32_add() {
    let hc = HostCallBuilder::new()
        .method_typed(
            "add",
            typed_method_handler!(|_ctx, args: (i32, i32)| -> i32 {
                let (a, b) = args;
                Ok(a + b)
            }),
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let out = hc
        .call(&mut ctx, "add", vec![Value::S32(3), Value::S32(4)])
        .await
        .unwrap();
    assert_eq!(out, vec![Value::S32(7)]);
}

#[tokio::test]
async fn async_method_typed_returns_option_string() {
    let hc = HostCallBuilder::new()
        .method_typed(
            "maybe_greet",
            typed_method_handler!(|_ctx, name: String| -> Option<String> {
                Ok(if name.is_empty() {
                    None
                } else {
                    Some(format!("hi, {name}"))
                })
            }),
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);

    let some = hc
        .call(&mut ctx, "maybe_greet", vec![Value::String("zw".into())])
        .await
        .unwrap();
    assert_eq!(
        some,
        vec![Value::Option(Some(Box::new(Value::String(
            "hi, zw".into()
        ))))]
    );

    let none = hc
        .call(&mut ctx, "maybe_greet", vec![Value::String(String::new())])
        .await
        .unwrap();
    assert_eq!(none, vec![Value::Option(None)]);
}

// ── Async body actually awaits ────────────────────────────────

#[tokio::test]
async fn async_method_typed_body_awaits_a_real_future() {
    // A handler body that does a `.await` compiles + runs — the
    // macro-wrapped `Box::pin(async move { ... })` is a real
    // async block, not a ready-future sham.
    let hc = HostCallBuilder::new()
        .method_typed(
            "delayed",
            typed_method_handler!(|_ctx, n: i32| -> i32 {
                // yield_now takes a poll cycle — proves the future
                // is a real async body.
                tokio::task::yield_now().await;
                Ok(n + 1)
            }),
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let out = hc
        .call(&mut ctx, "delayed", vec![Value::S32(41)])
        .await
        .unwrap();
    assert_eq!(out, vec![Value::S32(42)]);
}

// ── Shape-mismatch surfaces from TypedHostArgs verbatim ───────

#[tokio::test]
async fn async_method_typed_shape_mismatch_error() {
    let hc = HostCallBuilder::new()
        .method_typed(
            "add",
            typed_method_handler!(|_ctx, args: (i32, i32)| -> i32 {
                let (a, b) = args;
                Ok(a + b)
            }),
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let err = hc
        .call(&mut ctx, "add", vec![Value::S32(1)])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("expected 2 values"), "err: {err}");
}

// ── Precedence: typed > untyped on same method name ───────────

#[tokio::test]
async fn async_typed_takes_precedence_over_untyped() {
    let hc = HostCallBuilder::new()
        .method(
            "pick_me",
            wasmos_runtime_api::method_handler!(|_ctx, _args| async move {
                Ok(vec![Value::String("untyped".into())])
            }),
        )
        .method_typed(
            "pick_me",
            typed_method_handler!(|_ctx, _args: ()| -> i32 { Ok(99) }),
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let out = hc.call(&mut ctx, "pick_me", vec![]).await.unwrap();
    assert_eq!(out, vec![Value::S32(99)]);
}

// ── Unknown method lists both untyped + typed keys ────────────

#[tokio::test]
async fn async_unknown_method_lists_all_registrations() {
    let hc = HostCallBuilder::new()
        .method(
            "known",
            wasmos_runtime_api::method_handler!(|_ctx, _args| async move { Ok(vec![]) }),
        )
        .method_typed(
            "typed_known",
            typed_method_handler!(|_ctx, _args: ()| -> () { Ok(()) }),
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let err = hc.call(&mut ctx, "missing", vec![]).await.unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("missing"), "err: {msg}");
    assert!(msg.contains("known"), "err should list 'known'; got: {msg}");
    assert!(
        msg.contains("typed_known"),
        "err should list 'typed_known'; got: {msg}"
    );
}
