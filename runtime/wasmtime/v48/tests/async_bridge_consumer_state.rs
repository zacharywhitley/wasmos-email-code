//! ADR-0029 Phase 6.9 D2 Session 15b — end-to-end test for
//! `HostCallContext::consumer_state<T>()` populated by v48's
//! `async_bridge::install_host_imports` dispatch closure.
//!
//! Session 15b closed the gap where the stateless async bridge left
//! `consumer_state()` at the default `None`, blocking wasmos-native
//! handlers that follow the `ctx.consumer_state::<S>().as_mut()`
//! pattern (sqlink `install_tvm_memory_imports` + tvm-wasm
//! `install_tvm_imports_per_actor`). This test confirms the fix:
//! a `#[host_iface(sync)]` handler installed via async_bridge reads
//! the consumer's own wasmtime `Store<S>` data through
//! `ctx.consumer_state::<S>()`, mutates it, and the mutation is
//! visible after the guest call returns.

use async_trait::async_trait;
use wasmos_runtime_api::{
    HostCall, HostCallContext, HostImports, RuntimeError, RuntimeResult, Value,
};
use wasmos_runtime_wasmtime_v48::async_bridge;
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};

/// Consumer's own store data — analogous to sqlink's `RunState` /
/// tvm-wasm's `TvmHost` in the per-actor path. Held IN the wasmtime
/// Store; handler reaches it via
/// `ctx.consumer_state::<CounterState>()`.
#[derive(Default)]
struct CounterState {
    calls: u32,
    last_arg: u32,
}

/// Component that imports `example:host/echo` (one method
/// `bump(v: u32) -> u32`) and exports `run(v: u32) -> u32` — same
/// shape as the sibling `host_imports.rs` test but here we install
/// the handler through `async_bridge::install_host_imports` into a
/// consumer-owned `Linker<CounterState>`, not through the wasmos
/// Runtime's built-in path.
const CALLER_COMPONENT_WAT: &str = r#"
(component
  (import "example:host/echo"
    (instance $host
      (export "bump" (func (param "v" u32) (result u32)))))

  (core module $shim
    (import "" "bump" (func $bump (param i32) (result i32)))
    (func (export "run") (param i32) (result i32)
      local.get 0
      call $bump))

  (core func $bump (canon lower (func $host "bump")))
  (core instance $inst (instantiate $shim
    (with "" (instance
      (export "bump" (func $bump))))))

  (func (export "run") (param "v" u32) (result u32)
    (canon lift (core func $inst "run"))))
"#;

/// Async HostCall that pulls `&mut CounterState` from consumer_state
/// and mutates it. Uses `HostCall` directly (rather than
/// `#[host_iface(sync)]`) to keep the test's dep surface minimal.
struct BumpHandler;

#[async_trait]
impl HostCall for BumpHandler {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        assert_eq!(method, "bump");
        let n = match args.as_slice() {
            [Value::U32(v)] => *v,
            other => {
                return Err(RuntimeError::msg(format!(
                    "bump: expected [U32], got {other:?}"
                )));
            }
        };
        // The whole point: pull the consumer's per-actor state
        // through the ctx slot the async_bridge populates at
        // Session 15b.
        let state = ctx
            .consumer_state::<CounterState>()
            .ok_or_else(|| RuntimeError::msg("bump: no CounterState in ctx"))?;
        state.calls += 1;
        state.last_arg = n;
        Ok(vec![Value::U32(n + 100)])
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn consumer_state_reaches_wasmtime_store_data_through_async_bridge()
-> Result<(), Box<dyn std::error::Error>> {
    let mut config = Config::new();
    #[allow(deprecated)]
    config.async_support(true);
    // Component-model instantiation.
    let engine = Engine::new(&config)?;
    let component = Component::new(&engine, CALLER_COMPONENT_WAT)?;

    let imports =
        HostImports::new().register("example:host/echo", std::sync::Arc::new(BumpHandler));

    // Consumer-owned Linker<CounterState>. The async_bridge threads
    // `store.data_mut()` into the ctx's consumer_state slot per
    // call, so the handler mutates THIS store's counter directly —
    // no Arc<Mutex<>> clone, no separate state instance.
    let mut linker: Linker<CounterState> = Linker::new(&engine);
    async_bridge::install_host_imports(&engine, &mut linker, &component, &imports)?;

    let mut store = Store::new(&engine, CounterState::default());
    let instance = linker.instantiate_async(&mut store, &component).await?;
    let run = instance.get_typed_func::<(u32,), (u32,)>(&mut store, "run")?;

    // Three sequential guest calls; each mutates the per-actor
    // state through the ctx.
    let (out1,) = run.call_async(&mut store, (10,)).await?;
    let (out2,) = run.call_async(&mut store, (20,)).await?;
    let (out3,) = run.call_async(&mut store, (30,)).await?;

    // Handler returns arg + 100.
    assert_eq!(out1, 110);
    assert_eq!(out2, 120);
    assert_eq!(out3, 130);

    // Post-run: the store still owns the mutated state — no
    // divergent copy behind an Arc, no cross-copy drift.
    let state = store.data();
    assert_eq!(state.calls, 3);
    assert_eq!(state.last_arg, 30);
    Ok(())
}

/// Wrong-type downcast returns None instead of tripping the wrong
/// state — mirrors the HostCallContext::consumer_state contract
/// documented on `runtime/api/src/host_imports.rs`.
struct WrongTypeHandler;

#[async_trait]
impl HostCall for WrongTypeHandler {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        _method: &str,
        _args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Store data is CounterState, not u64. The typed downcast
        // must return None.
        match ctx.consumer_state::<u64>() {
            None => Ok(vec![Value::U32(0)]),
            Some(_) => Err(RuntimeError::msg(
                "consumer_state::<u64>() returned Some against CounterState store data",
            )),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn consumer_state_wrong_type_returns_none_through_async_bridge()
-> Result<(), Box<dyn std::error::Error>> {
    let mut config = Config::new();
    #[allow(deprecated)]
    config.async_support(true);
    let engine = Engine::new(&config)?;
    let component = Component::new(&engine, CALLER_COMPONENT_WAT)?;

    let imports =
        HostImports::new().register("example:host/echo", std::sync::Arc::new(WrongTypeHandler));

    let mut linker: Linker<CounterState> = Linker::new(&engine);
    async_bridge::install_host_imports(&engine, &mut linker, &component, &imports)?;

    let mut store = Store::new(&engine, CounterState::default());
    let instance = linker.instantiate_async(&mut store, &component).await?;
    let run = instance.get_typed_func::<(u32,), (u32,)>(&mut store, "run")?;
    let (out,) = run.call_async(&mut store, (42,)).await?;
    // Handler returned Value::U32(0) — wrong-type downcast was None.
    assert_eq!(out, 0);
    Ok(())
}
