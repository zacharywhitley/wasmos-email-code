//! Phase 6.8.b Session 2 — end-to-end integration tests for the full
//! 5-method `ComponentRuntimeHost` surface with real
//! `Resource<Component>` / `Resource<Instance>` marshaling.
//!
//! Each test:
//!   1. Registers a `FakeHost` (which tracks compiled components and
//!      live instances in in-memory maps keyed by rep) via
//!      `add_component_runtime_to_wasmos_imports`.
//!   2. Dispatches through the wasmos public API path
//!      (`HostImports.get`, `HostCall::call`) with a `HostCallContext`
//!      whose stub implements the full `new_host_resource` +
//!      `resource_rep` contract (rep round-trip through
//!      `(store_id, handle_id)`).
//!   3. Asserts the returned wire `Value`s match the WIT-defined shape
//!      and that the rep the consumer allocated survives the
//!      round-trip.
//!
//! A regression in the macro's `Resource<T>` classifier, the
//! `WitBridge` codec for aggregate types (Vec<u8>, Vec<Capability>,
//! Vec<Value>), or the error bridge surfaces here.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use wasmos_runtime_api::{
    Bytes, HostCallContext, HostCallCtxImpl, HostImports, Resource, RuntimeError, RuntimeResult,
    Value,
};

use wasmcm_cmhost_wasmos::{
    add_component_runtime_to_wasmos_imports, Capability, Component, ComponentRuntimeHost, Instance,
    WasmcmError, WasmcmValue, COMPONENT_RUNTIME_IFACE,
};

// ─── HostCallCtx stub that actually implements the resource path ───
//
// Modeled after the SharedStubCtxState pattern in wasmos's own
// host_iface_resource.rs — the (store_id, handle_id) ↔ rep map is
// the single source of truth for what the macro's typed_resource_rep
// / new_typed_resource dispatches see.

#[derive(Default)]
struct StubCtxState {
    /// (store_id, handle_id) → rep.
    reps: HashMap<(u64, u64), u32>,
    /// Next handle_id to hand out (deterministic per test).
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
        // store_id constant across a single test — the macro's lift
        // reads (store_id, handle_id) verbatim.
        let store_id = 0xCAFEu64;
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
    // Leak matches the wasmos-side host_iface tests — the tests are
    // single-shot so a leaked Box keeps the ctx borrow 'static-clean.
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx {
        shared: shared.clone(),
    }));
    HostCallContext::new(boxed)
}

/// Manually mint a `Value::Resource` that the host adapter's
/// typed-resource lift can decode back to `rep`. Used by the tests
/// that pass a component / instance handle IN to a method — the wire
/// shape must go through the same `new_host_resource` path the return
/// values use so the reps stay consistent.
fn mint_resource(shared: &SharedStubCtxState, rep: u32) -> Value {
    let mut ctx = StubCtx {
        shared: shared.clone(),
    };
    ctx.new_host_resource("wasmcm:host/component-runtime", "component", rep)
        .expect("mint")
}

// ─── FakeHost — mimics a real consumer's ComponentRuntimeHost impl ───

/// In-memory host that assigns monotonic reps to components +
/// instances. The `by_rep` maps let tests assert reps survive the
/// round-trip through the wire.
#[derive(Default)]
struct FakeHostState {
    /// component rep → the bytes originally passed to compile.
    components: HashMap<u32, Vec<u8>>,
    /// instance rep → (component rep, capabilities).
    instances: HashMap<u32, (u32, Vec<Capability>)>,
    /// last (export_name, args) seen by invoke — for assertion.
    last_invoke: Option<(u32, String, Vec<WasmcmValue>)>,
    /// Monotonic rep counter shared across components + instances.
    next_rep: u32,
}

struct FakeHost {
    state: Mutex<FakeHostState>,
}

impl FakeHost {
    fn new() -> Self {
        Self {
            state: Mutex::new(FakeHostState {
                next_rep: 100,
                ..Default::default()
            }),
        }
    }
    fn alloc(&self) -> u32 {
        let mut s = self.state.lock().unwrap();
        let r = s.next_rep;
        s.next_rep += 1;
        r
    }
}

#[async_trait]
impl ComponentRuntimeHost for FakeHost {
    async fn compile(&self, bytes: Vec<u8>) -> Result<Resource<Component>, WasmcmError> {
        if bytes.is_empty() {
            return Err(WasmcmError::Malformed("empty bytes".into()));
        }
        let rep = self.alloc();
        self.state.lock().unwrap().components.insert(rep, bytes);
        Ok(Resource::<Component>::from_raw(rep, true))
    }

    async fn instantiate(
        &self,
        component: Resource<Component>,
        caps: Vec<Capability>,
    ) -> Result<Resource<Instance>, WasmcmError> {
        let c_rep = component.handle();
        let mut s = self.state.lock().unwrap();
        if !s.components.contains_key(&c_rep) {
            return Err(WasmcmError::InvalidHandle);
        }
        let i_rep = s.next_rep;
        s.next_rep += 1;
        s.instances.insert(i_rep, (c_rep, caps));
        Ok(Resource::<Instance>::from_raw(i_rep, true))
    }

    async fn invoke(
        &self,
        instance: Resource<Instance>,
        export_name: String,
        args: Vec<WasmcmValue>,
    ) -> Result<Vec<WasmcmValue>, WasmcmError> {
        let i_rep = instance.handle();
        let mut s = self.state.lock().unwrap();
        if !s.instances.contains_key(&i_rep) {
            return Err(WasmcmError::InvalidHandle);
        }
        s.last_invoke = Some((i_rep, export_name.clone(), args.clone()));
        // Echo args back so the test can assert Value round-tripped.
        Ok(args)
    }

    async fn component_export_names(&self, component: Resource<Component>) -> Vec<String> {
        // Return a rep-tagged shape so tests can assert the right rep
        // reached the handler.
        vec![format!("c-rep={}", component.handle()), "run".into()]
    }

    async fn instance_export_names(&self, instance: Resource<Instance>) -> Vec<String> {
        vec![format!("i-rep={}", instance.handle()), "run".into()]
    }
}

// ─── compile ───────────────────────────────────────────────────────

#[tokio::test]
async fn compile_returns_resource_component_carrying_the_rep() {
    let shared = shared_state();
    let mut imports = HostImports::new();
    let host = Arc::new(FakeHost::new());
    add_component_runtime_to_wasmos_imports(&mut imports, host.clone());
    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();

    let mut ctx = ctx_of(&shared);
    let out = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![0x00u8, 0x61, 0x73, 0x6d]))],
        )
        .await
        .expect("compile ok");

    // Expect a single Value::Resource carrying the freshly-minted
    // component handle. rep should be 100 (FakeHost's first alloc).
    assert_eq!(out.len(), 1);
    let (store_id, handle_id) = match &out[0] {
        Value::Resource {
            store_id,
            handle_id,
        } => (*store_id, *handle_id),
        other => panic!("expected Value::Resource, got {other:?}"),
    };
    let rep = shared.inner.lock().unwrap().reps[&(store_id, handle_id)];
    assert_eq!(rep, 100);
    // And the consumer state should reflect the compile.
    assert_eq!(
        host.state.lock().unwrap().components[&100],
        vec![0x00, 0x61, 0x73, 0x6d]
    );
}

#[tokio::test]
async fn compile_error_bridges_via_from_wasmcm_error() {
    let shared = shared_state();
    let mut imports = HostImports::new();
    add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(FakeHost::new()));
    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();

    let mut ctx = ctx_of(&shared);
    let err = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(Vec::<u8>::new()))],
        )
        .await
        .expect_err("empty bytes → Malformed");
    let msg = err.to_string();
    assert!(msg.contains("malformed"), "msg: {msg}");
    assert!(msg.contains("empty bytes"), "msg: {msg}");
    assert!(
        msg.contains("wasmcm:host/component-runtime"),
        "iface-tag missing: {msg}"
    );
}

// ─── instantiate ─────────────────────────────────────────────────

#[tokio::test]
async fn instantiate_round_trips_component_handle_and_capabilities() {
    let shared = shared_state();
    let mut imports = HostImports::new();
    let host = Arc::new(FakeHost::new());
    add_component_runtime_to_wasmos_imports(&mut imports, host.clone());
    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();

    // 1. compile something so the handler has a known rep.
    let mut ctx = ctx_of(&shared);
    let compile_out = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![1u8]))],
        )
        .await
        .expect("compile");
    let c_handle = compile_out[0].clone();

    // 2. instantiate with a WitRecord Capability list.
    let caps = Value::List(vec![
        Capability {
            name: "wasi:filesystem".into(),
            scope: Some("/tmp".into()),
        }
        .to_value(),
        Capability {
            name: "wasi:network".into(),
            scope: None,
        }
        .to_value(),
    ]);
    let inst_out = handler
        .call(&mut ctx, "instantiate", vec![c_handle, caps])
        .await
        .expect("instantiate");
    let (store_id, handle_id) = match &inst_out[0] {
        Value::Resource {
            store_id,
            handle_id,
        } => (*store_id, *handle_id),
        other => panic!("expected Value::Resource for instance, got {other:?}"),
    };
    let inst_rep = shared.inner.lock().unwrap().reps[&(store_id, handle_id)];

    // 3. FakeHost's state should show the instance mapped to c_rep=100 with 2 caps.
    let s = host.state.lock().unwrap();
    let (recorded_c_rep, recorded_caps) = s.instances.get(&inst_rep).unwrap();
    assert_eq!(*recorded_c_rep, 100);
    assert_eq!(recorded_caps.len(), 2);
    assert_eq!(recorded_caps[0].name, "wasi:filesystem");
    assert_eq!(recorded_caps[0].scope, Some("/tmp".into()));
    assert_eq!(recorded_caps[1].name, "wasi:network");
    assert_eq!(recorded_caps[1].scope, None);
}

#[tokio::test]
async fn instantiate_unknown_component_returns_invalid_handle() {
    let shared = shared_state();
    let mut imports = HostImports::new();
    add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(FakeHost::new()));
    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();

    // Mint a Value::Resource that the ctx knows about (rep=999) but
    // that FakeHost has never seen — instantiate should surface
    // InvalidHandle.
    let fake_component = mint_resource(&shared, 999);
    let mut ctx = ctx_of(&shared);
    let err = handler
        .call(
            &mut ctx,
            "instantiate",
            vec![fake_component, Value::List(vec![])],
        )
        .await
        .expect_err("unknown component");
    let msg = err.to_string();
    assert!(msg.contains("invalid handle"), "msg: {msg}");
}

// ─── invoke ───────────────────────────────────────────────────────

#[tokio::test]
async fn invoke_round_trips_value_list_through_the_wire() {
    let shared = shared_state();
    let mut imports = HostImports::new();
    let host = Arc::new(FakeHost::new());
    add_component_runtime_to_wasmos_imports(&mut imports, host.clone());
    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();

    // Prep: compile + instantiate.
    let mut ctx = ctx_of(&shared);
    let c = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![0u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let inst = handler
        .call(&mut ctx, "instantiate", vec![c, Value::List(vec![])])
        .await
        .expect("instantiate")
        .remove(0);

    // Assemble a Vec<Value> covering three WitVariant arms.
    let args_list = Value::List(vec![
        WasmcmValue::VI32(-42).to_value(),
        WasmcmValue::VString("hello".into()).to_value(),
        WasmcmValue::VNull.to_value(),
    ]);
    let out = handler
        .call(
            &mut ctx,
            "invoke",
            vec![inst, Value::String("run".into()), args_list.clone()],
        )
        .await
        .expect("invoke");

    // FakeHost echoes args → one return Value::List with three elements.
    assert_eq!(out.len(), 1);
    match &out[0] {
        Value::List(items) => {
            assert_eq!(items.len(), 3);
            // Decode each back into WasmcmValue to confirm survives round-trip.
            let decoded: Vec<_> = items
                .iter()
                .cloned()
                .map(|v| WasmcmValue::from_value(v).expect("decode"))
                .collect();
            assert_eq!(
                decoded,
                vec![
                    WasmcmValue::VI32(-42),
                    WasmcmValue::VString("hello".into()),
                    WasmcmValue::VNull,
                ]
            );
        }
        other => panic!("expected Value::List, got {other:?}"),
    }
    // And the host saw the same export_name.
    let last = host.state.lock().unwrap().last_invoke.clone().unwrap();
    assert_eq!(last.1, "run");
}

// ─── {component,instance}-export-names ────────────────────────────

#[tokio::test]
async fn component_export_names_carries_the_component_rep() {
    let shared = shared_state();
    let mut imports = HostImports::new();
    add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(FakeHost::new()));
    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();

    let mut ctx = ctx_of(&shared);
    let c = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![0u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let out = handler
        .call(&mut ctx, "component-export-names", vec![c])
        .await
        .expect("component-export-names");

    let list = match &out[0] {
        Value::List(v) => v,
        o => panic!("{o:?}"),
    };
    assert_eq!(list[0], Value::String("c-rep=100".into()));
    assert_eq!(list[1], Value::String("run".into()));
}

#[tokio::test]
async fn instance_export_names_carries_the_instance_rep() {
    let shared = shared_state();
    let mut imports = HostImports::new();
    add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(FakeHost::new()));
    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();

    let mut ctx = ctx_of(&shared);
    let c = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![0u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let inst = handler
        .call(&mut ctx, "instantiate", vec![c, Value::List(vec![])])
        .await
        .expect("instantiate")
        .remove(0);
    let out = handler
        .call(&mut ctx, "instance-export-names", vec![inst])
        .await
        .expect("instance-export-names");

    let list = match &out[0] {
        Value::List(v) => v,
        o => panic!("{o:?}"),
    };
    // FakeHost's alloc counter runs shared: compile=100, instance=101.
    assert_eq!(list[0], Value::String("i-rep=101".into()));
    assert_eq!(list[1], Value::String("run".into()));
}

// ─── dispatch surface ────────────────────────────────────────────

#[tokio::test]
async fn unknown_method_returns_clean_error() {
    let shared = shared_state();
    let mut imports = HostImports::new();
    add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(FakeHost::new()));
    let handler = imports.get(COMPONENT_RUNTIME_IFACE).unwrap().clone();

    let mut ctx = ctx_of(&shared);
    let err = handler
        .call(&mut ctx, "does-not-exist", vec![])
        .await
        .expect_err("unknown method");
    let msg = err.to_string();
    assert!(msg.contains("does-not-exist"), "msg: {msg}");
}

// Bring WitBridge into scope for the tests that build wire args from
// Rust types (Capability::to_value(), WasmcmValue::to_value/from_value).
use wasmos_runtime_api::WitBridge;
