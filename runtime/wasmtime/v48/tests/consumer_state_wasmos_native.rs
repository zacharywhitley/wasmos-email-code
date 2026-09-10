//! ADR-0029 Phase 6.5.e Session 5 (2026-09-02) — end-to-end test
//! for `ExecutionContext::consumer_state` plumbing through
//! wasmos-native `Runtime::instantiate`.
//!
//! Companion to the sqlink-pattern Session 15b `consumer_state`
//! fix on the external-Linker install path (v48 async_bridge). Both
//! flows must expose the same handler API — a `#[host_iface]`
//! handler calling `ctx.consumer_state::<T>()` should get the
//! caller's `T` back regardless of which install flow the instance
//! came through.
//!
//! Shape:
//! - Build a WIT component that imports one interface with one
//!   method (`ping: func()`) it calls at instantiate time.
//! - Register a wasmos-native handler that pulls `Counter` (the
//!   consumer state) from `ctx.consumer_state` and increments it.
//! - Instantiate through `Runtime::instantiate` with
//!   `ExecutionContext::with_consumer_state(Counter::new())`.
//! - Prove the increment fired.

use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, HostCall, HostCallContext, HostImports, Runtime,
    RuntimeError, RuntimeResult, host_iface,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

const PING_WAT: &str = r#"
(component
  (import "test:iface/ping@0.1.0" (instance $i
    (export "ping" (func))
  ))
  (core module $M
    (import "ping" "ping" (func $ping))
    (func $entry (export "entry") (call $ping))
  )
  (core func $ping (canon lower (func $i "ping")))
  (core instance $mi (instantiate $M
    (with "ping" (instance (export "ping" (func $ping))))
  ))
  (func (export "entry")
    (canon lift (core func $mi "entry"))
  )
)
"#;

/// Per-instance state the test's `#[host_iface]` handler pulls
/// via `ctx.consumer_state::<Counter>()`.
struct Counter {
    n: Arc<Mutex<u32>>,
}

/// Wasmos-native handler. Stateless wrapper; per-call it pulls
/// the `Counter` state from `ctx.consumer_state`.
struct PingHost;

#[host_iface]
impl PingHost {
    async fn ping(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<()> {
        let counter = ctx
            .consumer_state::<Counter>()
            .ok_or_else(|| RuntimeError::msg("no Counter in consumer_state"))?;
        *counter.n.lock().unwrap() += 1;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn consumer_state_plumbs_through_wasmos_native_instantiate()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime = WasmtimeV48Runtime::new(Default::default())?;

    let wasm = wat::parse_str(PING_WAT)?;
    let compiled = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: wasmos_runtime_api::Bytes::from(wasm),
                name: None,
            },
            Default::default(),
        )
        .await?;

    let observed = Arc::new(Mutex::new(0u32));
    let counter = Counter {
        n: Arc::clone(&observed),
    };

    let ctx = ExecutionContext::default()
        .with_host_imports(HostImports::new().register(
            "test:iface/ping@0.1.0",
            Arc::new(PingHost) as Arc<dyn HostCall>,
        ))
        .with_consumer_state(counter);

    let mut instance = runtime.instantiate(&compiled, ctx).await?;

    // Call the guest export; it invokes the host `ping` once.
    let _ = instance.call_export("entry", &[]).await?;

    assert_eq!(
        *observed.lock().unwrap(),
        1,
        "PingHost::ping should have run once and incremented the shared Counter — proving \
         ctx.consumer_state::<Counter>() reached the caller's state through the wasmos-\
         native instantiate flow"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_consumer_state_returns_none() -> Result<(), Box<dyn std::error::Error>> {
    // The default ExecutionContext has no consumer_state — verify
    // the handler sees None and surfaces its own diagnostic.
    let runtime = WasmtimeV48Runtime::new(Default::default())?;

    let wasm = wat::parse_str(PING_WAT)?;
    let compiled = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: wasmos_runtime_api::Bytes::from(wasm),
                name: None,
            },
            Default::default(),
        )
        .await?;

    let ctx = ExecutionContext::default().with_host_imports(HostImports::new().register(
        "test:iface/ping@0.1.0",
        Arc::new(PingHost) as Arc<dyn HostCall>,
    ));

    let mut instance = runtime.instantiate(&compiled, ctx).await?;
    // Handler returns Err — wasmos surfaces this via a runtime
    // error / trap on the guest side. We don't rely on the exact
    // message text (wasmtime's trap chain reformats it); the key
    // assertion is that the guest export FAILED, proving
    // ctx.consumer_state::<Counter>() returned None (the trait
    // default) rather than downcasting to some stale type.
    let result = instance.call_export("entry", &[]).await;
    assert!(
        result.is_err(),
        "expected guest export to fail when consumer_state is absent; got Ok({result:?})"
    );
    Ok(())
}
