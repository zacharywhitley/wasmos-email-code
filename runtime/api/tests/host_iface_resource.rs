//! ADR-0029 §Phase 6.7.e — integration tests for `Resource<T>`
//! marshalling in `#[host_iface]`.
//!
//! Structurally different from the other WitBridge types:
//! Resource<T> lift/lower goes through `HostCallContext` because
//! the abstraction owns the (store_id, handle_id) ↔ rep mapping.
//! Verifies:
//!
//!   1. `#[derive(HostResourceType)]` implements the trait with
//!      the interface + name from `#[wit_resource(...)]`.
//!   2. `ctx.new_typed_resource::<T>(rep)` calls
//!      `new_host_resource(T::INTERFACE, T::NAME, rep)`.
//!   3. `#[host_iface]` classifier detects `Resource<T>` arg + return
//!      and emits ctx-mediated lift/lower.
//!   4. A Resource<T> round-trip through a `#[host_iface]` method
//!      preserves the rep.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCall, HostCallContext, HostCallCtxImpl, HostResourceType, Resource,
    RuntimeError, RuntimeResult, Value,
};

// ─── Rich stub ctx that tracks new_host_resource / resource_rep ───

/// The stub records every new_host_resource call and hands back a
/// synthetic Value::Resource whose handle_id is a monotonic counter.
/// resource_rep looks up the recorded rep by (store_id, handle_id).
#[derive(Default)]
struct StubCtxState {
    /// Every (interface, name, rep) tuple we've minted a handle for.
    creations: Vec<(String, String, u32)>,
    /// (store_id, handle_id) → rep — for resource_rep lookups.
    reps: HashMap<(u64, u64), u32>,
    /// Next handle_id to hand out.
    next_handle: u64,
}

#[derive(Clone, Default)]
struct SharedStubCtxState {
    inner: Arc<Mutex<StubCtxState>>,
}

impl SharedStubCtxState {
    fn creations(&self) -> Vec<(String, String, u32)> {
        self.inner.lock().unwrap().creations.clone()
    }
}

struct StubCtx {
    shared: SharedStubCtxState,
}

impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        let mut s = self.shared.inner.lock().unwrap();
        s.creations.push((interface.to_string(), resource_name.to_string(), rep));
        let handle_id = s.next_handle;
        s.next_handle += 1;
        let store_id = 0xCAFEu64;
        s.reps.insert((store_id, handle_id), rep);
        Ok(Value::Resource { store_id, handle_id })
    }
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource { store_id, handle_id } = value else {
            return Err(RuntimeError::msg(format!(
                "test stub resource_rep: expected Value::Resource, got {value:?}"
            )));
        };
        let s = self.shared.inner.lock().unwrap();
        s.reps
            .get(&(*store_id, *handle_id))
            .copied()
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "test stub resource_rep: no rep for (store_id={store_id}, handle_id={handle_id})"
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

// ─── HostResourceType derive tests ────────────────────────────

#[derive(HostResourceType)]
#[wit_resource(interface = "duckdb:extension/runtime", name = "scalar-callback")]
struct ScalarCallback;

#[derive(HostResourceType)]
#[wit_resource(interface = "duckdb:extension/runtime", name = "table-callback")]
struct TableCallback;

#[test]
fn derive_populates_associated_consts() {
    assert_eq!(ScalarCallback::INTERFACE, "duckdb:extension/runtime");
    assert_eq!(ScalarCallback::NAME, "scalar-callback");
    assert_eq!(TableCallback::NAME, "table-callback");
}

#[test]
fn new_typed_resource_calls_through_with_interface_and_name() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let v = ctx.new_typed_resource::<ScalarCallback>(42).expect("new_typed_resource");
    // Handle is opaque; verify the ctx recorded the right creation.
    assert!(matches!(v, Value::Resource { .. }));
    assert_eq!(
        shared.creations(),
        vec![(
            "duckdb:extension/runtime".to_string(),
            "scalar-callback".to_string(),
            42
        )]
    );
}

#[test]
fn typed_resource_rep_recovers_the_rep() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let v = ctx.new_typed_resource::<ScalarCallback>(7).unwrap();
    let recovered = ctx.typed_resource_rep::<ScalarCallback>(&v).unwrap();
    assert_eq!(recovered, 7);
}

// ─── #[host_iface] Resource<T> arg + return integration ───────

struct RuntimeHost {
    /// Simulate the ducklink-shape "backend keeps a registry keyed
    /// by rep" pattern.
    scalar_registry: Arc<Mutex<HashMap<u32, String>>>,
    next_id: Arc<Mutex<u32>>,
}

impl RuntimeHost {
    fn new() -> Self {
        Self {
            scalar_registry: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(Mutex::new(1)),
        }
    }
    fn alloc(&self) -> u32 {
        let mut id = self.next_id.lock().unwrap();
        let out = *id;
        *id += 1;
        out
    }
}

#[host_iface]
impl RuntimeHost {
    // Returns a fresh Resource<ScalarCallback> — the classifier
    // emits ctx.new_typed_resource::<ScalarCallback>(handle) as
    // the lower.
    async fn mint_scalar(
        &self,
        _ctx: &mut HostCallContext<'_>,
        label: String,
    ) -> RuntimeResult<Resource<ScalarCallback>> {
        let id = self.alloc();
        self.scalar_registry.lock().unwrap().insert(id, label);
        Ok(Resource::<ScalarCallback>::from_raw(id, true))
    }

    // Accepts a Resource<ScalarCallback> arg — the classifier
    // emits ctx.typed_resource_rep::<ScalarCallback>(&v)? +
    // Resource::from_raw(rep, true) as the lift. The consumer
    // body extracts the rep via handle() and looks up the label.
    async fn lookup_scalar(
        &self,
        _ctx: &mut HostCallContext<'_>,
        cb: Resource<ScalarCallback>,
    ) -> RuntimeResult<String> {
        let rep = cb.handle();
        self.scalar_registry
            .lock()
            .unwrap()
            .get(&rep)
            .cloned()
            .ok_or_else(|| RuntimeError::msg(format!("no scalar at rep {rep}")))
    }

    // Full round-trip: takes a Resource<T> arg, returns a fresh
    // Resource<T> — proves both directions dispatch on the same
    // call frame.
    async fn round_trip(
        &self,
        _ctx: &mut HostCallContext<'_>,
        cb: Resource<ScalarCallback>,
    ) -> RuntimeResult<Resource<ScalarCallback>> {
        Ok(cb) // echo — no re-registration
    }
}

#[tokio::test]
async fn host_iface_wraps_resource_return_through_ctx() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let host = RuntimeHost::new();
    let out = host
        .call(&mut ctx, "mint-scalar", vec![Value::String("first".into())])
        .await
        .expect("call");
    // The return should be a single Value::Resource, freshly minted
    // via new_typed_resource::<ScalarCallback>.
    let [Value::Resource { .. }] = out.as_slice() else {
        panic!("expected [Value::Resource], got {out:?}");
    };
    // The ctx recorded exactly one creation with the right
    // interface + name and rep=1 (RuntimeHost's alloc counter).
    assert_eq!(
        shared.creations(),
        vec![(
            "duckdb:extension/runtime".to_string(),
            "scalar-callback".to_string(),
            1
        )]
    );
    // The backend's registry now holds the labeled entry.
    assert_eq!(
        host.scalar_registry.lock().unwrap().get(&1),
        Some(&"first".to_string())
    );
}

#[tokio::test]
async fn host_iface_lifts_resource_arg_and_recovers_rep() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let host = RuntimeHost::new();
    // Pre-mint via the ctx path so the stub has a rep to recover.
    // Register the same label in the backend directly.
    host.scalar_registry.lock().unwrap().insert(42, "prebuilt".into());
    let handle_v = ctx.new_typed_resource::<ScalarCallback>(42).unwrap();

    let out = host
        .call(&mut ctx, "lookup-scalar", vec![handle_v])
        .await
        .expect("call");
    assert_eq!(out, vec![Value::String("prebuilt".into())]);
}

#[tokio::test]
async fn host_iface_full_round_trip_takes_and_returns_resource() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let host = RuntimeHost::new();
    // Mint a resource + capture the value.
    let handle_v = ctx.new_typed_resource::<ScalarCallback>(99).unwrap();

    let out = host
        .call(&mut ctx, "round-trip", vec![handle_v])
        .await
        .expect("call");
    // Returned value is a FRESH Value::Resource (new_typed_resource
    // hands back a new handle_id each time), but the underlying
    // rep is preserved — proves the arg-lift recovered the rep
    // correctly and the return-lower re-registered it.
    let [Value::Resource { .. }] = out.as_slice() else {
        panic!("expected [Value::Resource], got {out:?}");
    };
    // Two creations recorded: the pre-mint + the round-trip
    // return path. Both with rep=99.
    let creations = shared.creations();
    assert_eq!(creations.len(), 2, "expected 2 creations, got {creations:?}");
    assert_eq!(creations[1], (
        "duckdb:extension/runtime".to_string(),
        "scalar-callback".to_string(),
        99,
    ));
}

#[tokio::test]
async fn host_iface_resource_arg_error_propagates_from_ctx() {
    let shared = shared_state();
    let mut ctx = ctx_of(&shared);
    let host = RuntimeHost::new();
    // Fabricate a Value::Resource with a handle_id the stub has
    // never recorded — resource_rep will error, and the classifier
    // propagates via `?`.
    let bogus = Value::Resource { store_id: 0xCAFE, handle_id: 999 };
    let e = host
        .call(&mut ctx, "lookup-scalar", vec![bogus])
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("no rep") || msg.contains("999"), "err: {msg}");
}
