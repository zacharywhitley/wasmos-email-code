//! ADR-0029 §Phase 6.8.b Session 3 — integration tests for
//! `Option<T: WitBridge>` and `Option<Resource<T>>` support in
//! `#[host_iface]` (both arg + return position).
//!
//! Motivated by the wasm-cm CM-host port (`hosts/wasmos-cm`) core-
//! engine surface: `instance-export-func: func(...) ->
//! result<option<function>, error>` needs `Option<Resource<Function>>`
//! returns, and any WIT `option<record|variant|enum>` needs the
//! `Option<T: WitBridge>` codegen.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    HostCall, HostCallContext, HostCallCtxImpl, HostResourceType, Resource, RuntimeError,
    RuntimeResult, Value, WitEnum, WitRecord, host_iface,
};

// ── Ctx that tracks resource creation / rep lookup ────────────────

#[derive(Default)]
struct StubCtxState {
    reps: HashMap<(u64, u64), u32>,
    next_handle: u64,
}

#[derive(Clone, Default)]
struct SharedStubCtxState {
    inner: Arc<Mutex<StubCtxState>>,
}

struct StubCtx {
    shared: SharedStubCtxState,
}

impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        let mut s = self.shared.inner.lock().unwrap();
        let handle_id = s.next_handle;
        s.next_handle += 1;
        let store_id = 0xBEEFu64;
        s.reps.insert((store_id, handle_id), rep);
        Ok(Value::Resource {
            store_id,
            handle_id,
        })
    }
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource {
            store_id,
            handle_id,
        } = value
        else {
            return Err(RuntimeError::msg(format!(
                "stub resource_rep: expected Value::Resource, got {value:?}"
            )));
        };
        let s = self.shared.inner.lock().unwrap();
        s.reps
            .get(&(*store_id, *handle_id))
            .copied()
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "stub resource_rep: no rep for (store_id={store_id}, handle_id={handle_id})"
                ))
            })
    }
}

fn shared_state() -> SharedStubCtxState {
    SharedStubCtxState::default()
}

fn ctx_of(shared: &SharedStubCtxState) -> HostCallContext<'static> {
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx {
        shared: shared.clone(),
    }));
    HostCallContext::new(boxed)
}

// ── Test types ────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, WitEnum)]
enum Kind {
    Alpha,
    Beta,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
struct Entry {
    id: u32,
    label: String,
}

#[derive(HostResourceType)]
#[wit_resource(interface = "test:option-resource/api", name = "handle")]
struct Handle;

struct Backend;

#[host_iface]
impl Backend {
    // ── Returns ────────────────────────────────────────────────

    async fn some_kind(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Option<Kind>> {
        Ok(Some(Kind::Beta))
    }

    async fn none_kind(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Option<Kind>> {
        Ok(None)
    }

    async fn some_entry(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Option<Entry>> {
        Ok(Some(Entry {
            id: 42,
            label: "answer".into(),
        }))
    }

    async fn some_handle(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Option<Resource<Handle>>> {
        Ok(Some(Resource::<Handle>::from_raw(77, true)))
    }

    async fn none_handle(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Option<Resource<Handle>>> {
        Ok(None)
    }

    // ── Args (echo pattern) ────────────────────────────────────

    async fn echo_opt_kind(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Option<Kind>,
    ) -> RuntimeResult<Option<Kind>> {
        Ok(v)
    }

    async fn echo_opt_entry(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Option<Entry>,
    ) -> RuntimeResult<u32> {
        Ok(v.map(|e| e.id).unwrap_or(0))
    }

    async fn extract_handle_rep(
        &self,
        _ctx: &mut HostCallContext<'_>,
        v: Option<Resource<Handle>>,
    ) -> RuntimeResult<u32> {
        Ok(v.map(|h| h.handle()).unwrap_or(0))
    }
}

// ── Return tests ─────────────────────────────────────────────

#[tokio::test]
async fn option_wit_enum_some_lowers() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let out = b.call(&mut ctx, "some-kind", vec![]).await.expect("call");
    assert_eq!(
        out,
        vec![Value::Option(Some(Box::new(Value::Enum("beta".into()))))]
    );
}

#[tokio::test]
async fn option_wit_enum_none_lowers() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let out = b.call(&mut ctx, "none-kind", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::Option(None)]);
}

#[tokio::test]
async fn option_wit_record_some_lowers() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let out = b.call(&mut ctx, "some-entry", vec![]).await.expect("call");
    match &out[0] {
        Value::Option(Some(boxed)) => match boxed.as_ref() {
            Value::Record(_) => {}
            other => panic!("expected inner Value::Record, got {other:?}"),
        },
        other => panic!("expected Value::Option(Some), got {other:?}"),
    }
}

#[tokio::test]
async fn option_resource_some_wires_via_ctx() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let out = b.call(&mut ctx, "some-handle", vec![]).await.expect("call");
    // Inner should be a Value::Resource whose rep is 77.
    match &out[0] {
        Value::Option(Some(boxed)) => match boxed.as_ref() {
            Value::Resource {
                store_id,
                handle_id,
            } => {
                let rep = shared.inner.lock().unwrap().reps[&(*store_id, *handle_id)];
                assert_eq!(rep, 77);
            }
            other => panic!("expected inner Value::Resource, got {other:?}"),
        },
        other => panic!("expected Value::Option(Some), got {other:?}"),
    }
}

#[tokio::test]
async fn option_resource_none_short_circuits() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let out = b.call(&mut ctx, "none-handle", vec![]).await.expect("call");
    assert_eq!(out, vec![Value::Option(None)]);
    // Ctx should have received zero new_host_resource calls — nothing minted.
    assert_eq!(shared.inner.lock().unwrap().next_handle, 0);
}

// ── Arg tests ────────────────────────────────────────────────

#[tokio::test]
async fn arg_option_wit_enum_some_lifts() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let out = b
        .call(
            &mut ctx,
            "echo-opt-kind",
            vec![Value::Option(Some(Box::new(Value::Enum("alpha".into()))))],
        )
        .await
        .expect("call");
    assert_eq!(
        out,
        vec![Value::Option(Some(Box::new(Value::Enum("alpha".into()))))]
    );
}

#[tokio::test]
async fn arg_option_wit_enum_none_lifts() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let out = b
        .call(&mut ctx, "echo-opt-kind", vec![Value::Option(None)])
        .await
        .expect("call");
    assert_eq!(out, vec![Value::Option(None)]);
}

#[tokio::test]
async fn arg_option_wit_record_some_lifts() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    // Build a Value::Record via WitBridge to match the expected shape.
    use wasmos_runtime_api::WitBridge;
    let entry = Entry {
        id: 99,
        label: "x".into(),
    };
    let out = b
        .call(
            &mut ctx,
            "echo-opt-entry",
            vec![Value::Option(Some(Box::new(entry.to_value())))],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(99)]);
}

#[tokio::test]
async fn arg_option_resource_some_lifts_via_ctx() {
    let shared = shared_state();
    // Pre-mint a Value::Resource carrying rep=12345.
    let mut ctx_setup = StubCtx {
        shared: shared.clone(),
    };
    let handle_v = ctx_setup
        .new_host_resource("test:option-resource/api", "handle", 12345)
        .unwrap();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let out = b
        .call(
            &mut ctx,
            "extract-handle-rep",
            vec![Value::Option(Some(Box::new(handle_v)))],
        )
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(12345)]);
}

#[tokio::test]
async fn arg_option_resource_none_lifts() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let out = b
        .call(&mut ctx, "extract-handle-rep", vec![Value::Option(None)])
        .await
        .expect("call");
    assert_eq!(out, vec![Value::U32(0)]);
}

#[tokio::test]
async fn arg_option_wrong_outer_errors() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let b = Backend;
    let e = b
        .call(&mut ctx, "echo-opt-kind", vec![Value::U32(1)])
        .await
        .expect_err("wrong outer");
    let msg = e.to_string();
    assert!(msg.contains("Value::Option"), "err: {msg}");
    assert!(
        msg.contains("echo-opt-kind"),
        "err missing method name: {msg}"
    );
}
