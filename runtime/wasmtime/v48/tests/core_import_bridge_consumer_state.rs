//! ADR-0029 Phase 6.9.d Session 4 — end-to-end test for
//! `CoreImportContext::consumer_state<T>()` on the v48 core-import
//! bridge.
//!
//! Confirms the per-actor state gap is closed: a wasmos-native
//! CoreImportFn dispatched through
//! `core_import_bridge::install_core_imports` reads AND MUTATES the
//! consumer's own wasmtime `Store<S>` data through
//! `ctx.consumer_state::<S>()`, matching the wit-bindgen
//! `caller.data_mut().as_mut()` pattern that tvm-wasm's
//! `raw_linker.rs` (and girder's `RawTvmActorInstance`) depend on.

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::{
    CoreImportContext, CoreImportFn, CoreImports, CoreValue, RuntimeError,
    RuntimeResult,
};
use wasmos_runtime_wasmtime_v48::core_import_bridge;
use wasmtime::{Config, Engine, Linker, Module, Store};

/// The consumer's own store data — analogous to tvm-wasm's
/// per-actor `TvmHost`. Held IN the wasmtime Store; handler reaches
/// it via `ctx.consumer_state::<CounterState>()`.
#[derive(Default)]
struct CounterState {
    calls: u32,
    last_arg: i32,
}

struct IncrFn;

#[async_trait]
impl CoreImportFn for IncrFn {
    async fn call(
        &self,
        ctx: &mut CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        let n = match args.as_slice() {
            [CoreValue::I32(n)] => *n,
            _ => return Err(RuntimeError::msg("incr: expected [I32]")),
        };
        // The whole point: pull the consumer's per-actor state
        // through the ctx slot the v48 core_import_bridge populates.
        let state = ctx
            .consumer_state::<CounterState>()
            .ok_or_else(|| RuntimeError::msg("incr: no CounterState in ctx"))?;
        state.calls += 1;
        state.last_arg = n;
        Ok(vec![CoreValue::I32(state.calls as i32)])
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn consumer_state_reaches_wasmtime_store_data_through_ctx()
-> Result<(), Box<dyn std::error::Error>> {
    // Guest module: imports `state::incr(i32) -> i32`; exports
    // `bump(i32) -> i32` that calls the import once.
    let wat = r#"
        (module
            (import "state" "incr" (func $incr (param i32) (result i32)))
            (func (export "bump") (param i32) (result i32)
                local.get 0
                call $incr)
        )
    "#;

    let mut config = Config::new();
    config.async_support(true);
    let engine = Engine::new(&config)?;
    let module = Module::new(&engine, wat)?;

    let imports = CoreImports::new().register("state", "incr", Arc::new(IncrFn));

    // Consumer-owned Linker<CounterState>. The bridge threads
    // `caller.data_mut()` into the ctx's consumer_state slot per
    // call, so the handler mutates THIS store's counter directly —
    // no Arc<Mutex<>> clone, no separate state instance.
    let mut linker: Linker<CounterState> = Linker::new(&engine);
    core_import_bridge::install_core_imports(&mut linker, &module, &imports)?;

    let mut store = Store::new(&engine, CounterState::default());
    let instance = linker.instantiate_async(&mut store, &module).await?;
    let bump = instance.get_typed_func::<i32, i32>(&mut store, "bump")?;

    // Three sequential guest calls; each mutates the per-actor
    // state through the ctx.
    let n1 = bump.call_async(&mut store, 10).await?;
    let n2 = bump.call_async(&mut store, 20).await?;
    let n3 = bump.call_async(&mut store, 30).await?;

    assert_eq!(n1, 1);
    assert_eq!(n2, 2);
    assert_eq!(n3, 3);

    // Post-run: the store still owns the mutated state — no
    // divergent copy behind an Arc.
    let state = store.data();
    assert_eq!(state.calls, 3);
    assert_eq!(state.last_arg, 30);
    Ok(())
}

/// Wrong-type downcast returns None instead of tripping the wrong
/// state — mirrors the HostCallContext::consumer_state contract.
struct WrongTypeFn;

#[async_trait]
impl CoreImportFn for WrongTypeFn {
    async fn call(
        &self,
        ctx: &mut CoreImportContext<'_>,
        _args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        // Wrong type: the store data is CounterState, not u64. The
        // typed downcast must return None (not panic, not silently
        // reinterpret bytes).
        match ctx.consumer_state::<u64>() {
            None => Ok(vec![CoreValue::I32(0)]),
            Some(_) => Err(RuntimeError::msg(
                "consumer_state::<u64>() returned Some against CounterState store data",
            )),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn consumer_state_wrong_type_returns_none()
-> Result<(), Box<dyn std::error::Error>> {
    let wat = r#"
        (module
            (import "state" "probe" (func $probe (result i32)))
            (func (export "run") (result i32) call $probe)
        )
    "#;
    let mut config = Config::new();
    config.async_support(true);
    let engine = Engine::new(&config)?;
    let module = Module::new(&engine, wat)?;

    let imports = CoreImports::new().register("state", "probe", Arc::new(WrongTypeFn));
    let mut linker: Linker<CounterState> = Linker::new(&engine);
    core_import_bridge::install_core_imports(&mut linker, &module, &imports)?;
    let mut store = Store::new(&engine, CounterState::default());
    let instance = linker.instantiate_async(&mut store, &module).await?;
    let run = instance.get_typed_func::<(), i32>(&mut store, "run")?;
    let n = run.call_async(&mut store, ()).await?;
    assert_eq!(n, 0, "wrong-type consumer_state<u64> must return None");
    Ok(())
}
