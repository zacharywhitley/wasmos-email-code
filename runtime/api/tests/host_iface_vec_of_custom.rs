//! ADR-0029 §Phase 6.8.b — integration tests for `Vec<T: WitBridge>`
//! support in `#[host_iface]` (both arg + return position).
//!
//! Motivated by the wasm-cm CM-host port (`hosts/wasmos-cm`), whose
//! `component-runtime.instantiate` needs `Vec<Capability>` (WitRecord)
//! args and whose `component-runtime.invoke` needs `Vec<Value>`
//! (WitVariant) both directions.
//!
//! Covers:
//!   1. Return position — `Vec<T: WitEnum>`, `Vec<T: WitRecord>`,
//!      `Vec<T: WitVariant>` all lower to `Value::List(...)` via
//!      per-element `WitBridge::to_value`.
//!   2. Arg position — same three shapes lift from `Value::List(...)`
//!      via per-element `WitBridge::from_value`.
//!   3. Empty vec round-trips.
//!   4. Element decode error surfaces cleanly via `?`.

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, RuntimeResult, Value, WitEnum, WitRecord,
    WitVariant, host_iface,
};

struct StubCtx;
impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        panic!("no resource path exercised")
    }
    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        panic!("no resource path exercised")
    }
}

fn stub_ctx() -> HostCallContext<'static> {
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
    HostCallContext::new(boxed)
}

#[derive(Debug, Clone, PartialEq, WitEnum)]
enum Level {
    Low,
    High,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
struct Cap {
    name: String,
    scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, WitVariant)]
enum Msg {
    Ping,
    Echo(String),
}

struct Backend;

#[host_iface]
impl Backend {
    // ── Return position ────────────────────────────────────────

    async fn make_levels(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<Level>> {
        Ok(vec![Level::Low, Level::High, Level::Low])
    }

    async fn make_caps(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<Cap>> {
        Ok(vec![
            Cap {
                name: "a".into(),
                scope: Some("s".into()),
            },
            Cap {
                name: "b".into(),
                scope: None,
            },
        ])
    }

    async fn make_msgs(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<Msg>> {
        Ok(vec![Msg::Ping, Msg::Echo("hi".into())])
    }

    async fn make_empty(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<Cap>> {
        Ok(vec![])
    }

    // ── Arg position (lift + count) ────────────────────────────

    async fn count_levels(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Vec<Level>,
    ) -> RuntimeResult<u32> {
        Ok(v.iter().filter(|l| **l == Level::High).count() as u32)
    }

    async fn first_cap_name(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Vec<Cap>,
    ) -> RuntimeResult<String> {
        Ok(v.into_iter().next().map(|c| c.name).unwrap_or_default())
    }

    async fn count_pings(&self, _ctx: &mut HostCallContext<'_>, v: Vec<Msg>) -> RuntimeResult<u32> {
        Ok(v.iter().filter(|m| matches!(m, Msg::Ping)).count() as u32)
    }
}

// ── Return tests ────────────────────────────────────────────

#[tokio::test]
async fn return_vec_of_wit_enum_lowers_via_bridge() {
    let b = Backend;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "make-levels", vec![]).await.expect("call");
    assert_eq!(
        out,
        vec![Value::List(vec![
            Value::Enum("low".into()),
            Value::Enum("high".into()),
            Value::Enum("low".into()),
        ])]
    );
}

#[tokio::test]
async fn return_vec_of_wit_record_lowers_via_bridge() {
    let b = Backend;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "make-caps", vec![]).await.expect("call");
    let Value::List(items) = &out[0] else {
        panic!("expected List: {out:?}");
    };
    assert_eq!(items.len(), 2);
    // Each item is a Value::Record; probe field values without pinning field-order.
    for item in items {
        assert!(matches!(item, Value::Record(_)), "not a Record: {item:?}");
    }
}

#[tokio::test]
async fn return_vec_of_wit_variant_lowers_via_bridge() {
    let b = Backend;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "make-msgs", vec![]).await.expect("call");
    assert_eq!(
        out,
        vec![Value::List(vec![
            Value::Variant {
                discriminant: "ping".into(),
                payload: None
            },
            Value::Variant {
                discriminant: "echo".into(),
                payload: Some(Box::new(Value::String("hi".into()))),
            },
        ])]
    );
}

#[tokio::test]
async fn return_empty_vec_of_custom_is_empty_list() {
    let b = Backend;
    let mut ctx = stub_ctx();
    let out = b.call(&mut ctx, "make-empty", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::List(vec![])]);
}

// ── Arg tests ──────────────────────────────────────────────

#[tokio::test]
async fn arg_vec_of_wit_enum_lifts_via_bridge() {
    let b = Backend;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "count-levels",
            vec![Value::List(vec![
                Value::Enum("high".into()),
                Value::Enum("high".into()),
                Value::Enum("low".into()),
            ])],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(2)]);
}

#[tokio::test]
async fn arg_vec_of_wit_record_lifts_via_bridge() {
    let b = Backend;
    let mut ctx = stub_ctx();
    let cap = Cap {
        name: "first".into(),
        scope: Some("s".into()),
    };
    // Round-trip: use WitBridge itself to build the wire arg.
    use wasmos_runtime_api::WitBridge;
    let out = b
        .call(
            &mut ctx,
            "first-cap-name",
            vec![Value::List(vec![cap.clone().to_value()])],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::String("first".into())]);
}

#[tokio::test]
async fn arg_vec_of_wit_variant_lifts_via_bridge() {
    let b = Backend;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "count-pings",
            vec![Value::List(vec![
                Value::Variant {
                    discriminant: "ping".into(),
                    payload: None,
                },
                Value::Variant {
                    discriminant: "echo".into(),
                    payload: Some(Box::new(Value::String("x".into()))),
                },
                Value::Variant {
                    discriminant: "ping".into(),
                    payload: None,
                },
            ])],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(2)]);
}

#[tokio::test]
async fn arg_vec_of_custom_element_decode_error_propagates() {
    let b = Backend;
    let mut ctx = stub_ctx();
    // Feed a Value::Enum whose discriminant isn't in Level's set —
    // WitBridge::from_value returns Err, and the lift `?`-propagates.
    let e = b
        .call(
            &mut ctx,
            "count-levels",
            vec![Value::List(vec![Value::Enum("bogus".into())])],
        )
        .await
        .expect_err("bogus enum variant");
    let msg = e.to_string();
    assert!(msg.contains("bogus") || msg.contains("Level"), "err: {msg}");
}

#[tokio::test]
async fn arg_vec_of_custom_wrong_outer_shape_errors() {
    let b = Backend;
    let mut ctx = stub_ctx();
    // Not a Value::List at all → outer mismatch message.
    let e = b
        .call(&mut ctx, "count-levels", vec![Value::U32(1)])
        .await
        .expect_err("wrong outer");
    let msg = e.to_string();
    assert!(msg.contains("Value::List"), "err: {msg}");
    assert!(
        msg.contains("count-levels"),
        "err missing method name: {msg}"
    );
}
