//! ADR-0029 D2 typed-args slice 3 (2026-09-02) — SyncTypedMethodHandler
//! + `SyncHostCallBuilder::method_typed`.
//!
//! Companion to `core_imports_typed.rs`. Verifies typed dispatch
//! on the component-model host-call surface: lift + lower for the
//! primitive + tuple + option + string/bytes vocabulary,
//! end-to-end dispatch through a built `Arc<dyn HostCall>`,
//! typed-vs-untyped precedence, and diagnostic quality on shape
//! mismatch.

use wasmos_runtime_api::{
    Bytes, HostCallContext, HostCallCtxImpl, RuntimeError, RuntimeResult, SyncHostCallBuilder,
    TypedHostArgs, TypedHostRet, Value,
};

/// Stub ctx that panics on unexpected uses — the tests here don't
/// allocate resources.
struct StubCtx;
impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _iface: &str,
        _res: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        Err(RuntimeError::msg("stub ctx: no resource allocation"))
    }
    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        Err(RuntimeError::msg("stub ctx: no resource rep recovery"))
    }
}

// ── TypedHostArgs / TypedHostRet primitive lift+lower ──────────

#[test]
fn scalar_i32_arg_and_return() {
    let n: i32 = TypedHostArgs::from_values(vec![Value::S32(42)]).expect("lift");
    assert_eq!(n, 42);
    assert_eq!((n * 2).to_values(), vec![Value::S32(84)]);
}

#[test]
fn scalar_u64_arg_and_return() {
    let n: u64 = TypedHostArgs::from_values(vec![Value::U64(0xdead_beef)]).expect("lift");
    assert_eq!(n, 0xdead_beef);
    assert_eq!(n.to_values(), vec![Value::U64(0xdead_beef)]);
}

#[test]
fn scalar_bool_and_char_and_string() {
    let b: bool = TypedHostArgs::from_values(vec![Value::Bool(true)]).unwrap();
    assert!(b);
    assert_eq!(b.to_values(), vec![Value::Bool(true)]);

    let c: char = TypedHostArgs::from_values(vec![Value::Char('π')]).unwrap();
    assert_eq!(c, 'π');
    assert_eq!(c.to_values(), vec![Value::Char('π')]);

    let s: String = TypedHostArgs::from_values(vec![Value::String("hello".into())]).unwrap();
    assert_eq!(s, "hello");
    assert_eq!(
        String::from("world").to_values(),
        vec![Value::String("world".into())]
    );
}

#[test]
fn scalar_widened_carriers_i8_i16_u16() {
    // i8 arrives as Value::S32; lowers back to Value::S32.
    let n: i8 = TypedHostArgs::from_values(vec![Value::S32(-5)]).unwrap();
    assert_eq!(n, -5i8);
    assert_eq!((-5i8).to_values(), vec![Value::S32(-5)]);

    let n: i16 = TypedHostArgs::from_values(vec![Value::S32(1234)]).unwrap();
    assert_eq!(n, 1234i16);
    assert_eq!(1234i16.to_values(), vec![Value::S32(1234)]);

    let n: u16 = TypedHostArgs::from_values(vec![Value::U32(42_000)]).unwrap();
    assert_eq!(n, 42_000u16);
    assert_eq!(42_000u16.to_values(), vec![Value::U32(42_000)]);
}

#[test]
fn scalar_bytes_arg_and_return() {
    let b = Bytes::from(vec![0x11u8, 0x22, 0x33]);
    let lifted: Bytes = TypedHostArgs::from_values(vec![Value::Bytes(b.clone())]).unwrap();
    assert_eq!(lifted.as_ref(), b.as_ref());
    assert_eq!(b.clone().to_values(), vec![Value::Bytes(b)]);
}

#[test]
fn unit_arg_and_return_are_empty_vec() {
    let _: () = TypedHostArgs::from_values(vec![]).unwrap();
    assert!(().to_values().is_empty());
}

// ── Tuple arities ──────────────────────────────────────────────

#[test]
fn tuple_i32_i32_lifts_from_two_s32_values() {
    let vals = vec![Value::S32(3), Value::S32(4)];
    let (a, b): (i32, i32) = TypedHostArgs::from_values(vals).unwrap();
    assert_eq!((a, b), (3, 4));
    assert_eq!(
        (a, b).to_values(),
        vec![Value::S32(3), Value::S32(4)]
    );
}

#[test]
fn tuple_string_u32_bool_arity_3() {
    let vals = vec![Value::String("a".into()), Value::U32(7), Value::Bool(false)];
    let (s, n, b): (String, u32, bool) = TypedHostArgs::from_values(vals).unwrap();
    assert_eq!((s.as_str(), n, b), ("a", 7, false));
}

#[test]
fn tuple_arity_6_round_trip() {
    let inp: (i32, i64, u32, u64, f32, f64) = (1, 2, 3, 4, 5.0, 6.0);
    let lowered = inp.to_values();
    let back: (i32, i64, u32, u64, f32, f64) =
        TypedHostArgs::from_values(lowered).unwrap();
    assert_eq!(back, inp);
}

// ── Option ─────────────────────────────────────────────────────

#[test]
fn option_none_and_some_i32() {
    let none: Option<i32> = TypedHostArgs::from_values(vec![Value::Option(None)]).unwrap();
    assert_eq!(none, None);
    assert_eq!(
        Option::<i32>::None.to_values(),
        vec![Value::Option(None)]
    );

    let some: Option<i32> =
        TypedHostArgs::from_values(vec![Value::Option(Some(Box::new(Value::S32(9))))]).unwrap();
    assert_eq!(some, Some(9));
    assert_eq!(
        Some(9i32).to_values(),
        vec![Value::Option(Some(Box::new(Value::S32(9))))]
    );
}

// ── Wrong-shape diagnostics ────────────────────────────────────

#[test]
fn wrong_arity_names_expected_count() {
    let e = <(i32, i32) as TypedHostArgs>::from_values(vec![Value::S32(1)]).unwrap_err();
    assert!(e.to_string().contains("expected 2 values, got 1"), "err: {e}");
}

#[test]
fn wrong_variant_names_expected_value_variant() {
    let e = <i32 as TypedHostArgs>::from_values(vec![Value::U32(0)]).unwrap_err();
    assert!(e.to_string().contains("expected [Value::S32]"), "err: {e}");
}

// ── End-to-end: SyncHostCallBuilder::method_typed dispatch ────

#[tokio::test]
async fn method_typed_dispatches_through_built_host_call() {
    // Typed handler taking (i32, i32) and returning i32.
    let host_call = SyncHostCallBuilder::new()
        .method_typed(
            "add",
            |_ctx: &mut HostCallContext<'_>, (a, b): (i32, i32)| -> RuntimeResult<i32> {
                Ok(a + b)
            },
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let out = host_call
        .call(&mut ctx, "add", vec![Value::S32(3), Value::S32(4)])
        .await
        .expect("dispatch");
    assert_eq!(out, vec![Value::S32(7)]);
}

#[tokio::test]
async fn method_typed_shape_mismatch_returns_lift_error_verbatim() {
    let host_call = SyncHostCallBuilder::new()
        .method_typed(
            "add",
            |_ctx: &mut HostCallContext<'_>, (a, b): (i32, i32)| -> RuntimeResult<i32> {
                Ok(a + b)
            },
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let err = host_call
        .call(&mut ctx, "add", vec![Value::U32(1)])
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("expected 2 values"), "err: {msg}");
}

// ── Precedence: typed > untyped on same method name ────────────

#[tokio::test]
async fn typed_registration_takes_precedence_over_untyped() {
    // Untyped registered first returning "untyped"; typed registered
    // for the same name returning 99. Dispatch must hit typed.
    let host_call = SyncHostCallBuilder::new()
        .method(
            "dispatch_me",
            wasmos_runtime_api::sync_method_handler!(|_ctx, _args| {
                Ok(vec![Value::String("untyped".into())])
            }),
        )
        .method_typed(
            "dispatch_me",
            |_ctx: &mut HostCallContext<'_>, _: ()| -> RuntimeResult<i32> { Ok(99) },
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let out = host_call
        .call(&mut ctx, "dispatch_me", vec![])
        .await
        .expect("dispatch");
    // Typed must win — result is Value::S32(99), not "untyped".
    assert_eq!(out, vec![Value::S32(99)]);
}

// ── Unknown method still produces a diagnostic naming registered names ─

#[tokio::test]
async fn unknown_method_lists_both_untyped_and_typed_registrations() {
    // D2 slice 3 polish: the diagnostic must list registrations
    // from BOTH the untyped `methods` map and the `typed_methods`
    // map. A consumer that registered only typed methods and
    // mis-typed a name now sees the typed keys instead of an
    // empty list.
    let host_call = SyncHostCallBuilder::new()
        .method(
            "known",
            wasmos_runtime_api::sync_method_handler!(|_ctx, _args| Ok(vec![])),
        )
        .method_typed(
            "typed_known",
            |_ctx: &mut HostCallContext<'_>, _: ()| -> RuntimeResult<()> { Ok(()) },
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let err = host_call
        .call(&mut ctx, "missing", vec![])
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("missing"), "err: {msg}");
    assert!(msg.contains("known"), "diagnostic should list untyped 'known'; got: {msg}");
    assert!(
        msg.contains("typed_known"),
        "diagnostic should list typed 'typed_known'; got: {msg}"
    );
}

#[tokio::test]
async fn unknown_method_diagnostic_when_only_typed_registrations_exist() {
    // Regression guard for the pre-polish behaviour: a builder
    // with no untyped `method` calls at all still surfaces the
    // typed registrations in the diagnostic.
    let host_call = SyncHostCallBuilder::new()
        .method_typed(
            "only_typed",
            |_ctx: &mut HostCallContext<'_>, _: ()| -> RuntimeResult<()> { Ok(()) },
        )
        .build();

    let mut stub = StubCtx;
    let mut ctx = HostCallContext::new(&mut stub);
    let err = host_call
        .call(&mut ctx, "missing", vec![])
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("only_typed"), "err should list typed-only registrations; got: {msg}");
}
