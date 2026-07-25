//! End-to-end acceptance test for `wasmos:runtime/timers`.
//!
//! Two layers, both driven by the same host implementation:
//!
//! 1. **Direct trait exercise** — call `Host::sleep_for_nanos` on a
//!    `HostState` inside a tokio task and verify the elapsed wall-clock
//!    time is at least the requested duration. Bypasses the WIT boundary
//!    entirely; smallest possible test of the impl.
//! 2. **Through `adapter-wasmtime.wasm`** — instantiate the adapter
//!    against a Rust linker that wires `host:wasmtime/timers` (via
//!    `add_all_to_linker`) and call the exported
//!    `wasmos:runtime/timers.wait-for-nanos` export directly. Exercises
//!    the full guest→host round-trip a portable control plane would
//!    hit at runtime.
//!
//! Both cases assert bounds on both sides of the sleep duration:
//! – a lower bound proves the call actually blocked;
//! – a generous upper bound (100× the requested nanos, floored at
//!   100ms) guards against the impl accidentally returning without
//!   sleeping while keeping the assertion stable on slow CI runners.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};
use wasmos_runtime::{caps, host, HostState};

const NANOS_PER_MS: u64 = 1_000_000;

/// Direct trait exercise — no WIT round-trip, just the Rust impl.
#[tokio::test(flavor = "multi_thread")]
async fn timers_direct_trait_sleep_for_nanos_blocks() {
    use host::wasmtime::timers::Host as TimersHost;

    let mut s = HostState::new();
    let start = Instant::now();
    <HostState as TimersHost>::sleep_for_nanos(&mut s, NANOS_PER_MS).await;
    let elapsed = start.elapsed();

    assert!(
        elapsed >= Duration::from_nanos(NANOS_PER_MS),
        "sleep_for_nanos(1ms) returned in {elapsed:?} — expected >= 1ms",
    );
    assert!(
        elapsed < Duration::from_millis(200),
        "sleep_for_nanos(1ms) took {elapsed:?} — expected < 200ms sanity bound",
    );
}

/// Deadline-in-the-past returns immediately (Ok, not error).
#[tokio::test(flavor = "multi_thread")]
async fn timers_direct_trait_sleep_until_past_returns_now() {
    use host::wasmtime::timers::Host as TimersHost;

    let mut s = HostState::new();
    // Force the epoch to initialise and grab a "now" reading.
    let now_ns = <HostState as TimersHost>::monotonic_now_ns(&mut s).await;
    // Deadline 1ms in the past.
    let past = now_ns.saturating_sub(NANOS_PER_MS);
    let start = Instant::now();
    <HostState as TimersHost>::sleep_until_monotonic_ns(&mut s, past).await;
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(50),
        "sleep_until with past deadline took {elapsed:?} — expected near-instant return",
    );
}

/// Deadline in the future blocks for at least that duration.
#[tokio::test(flavor = "multi_thread")]
async fn timers_direct_trait_sleep_until_future_blocks() {
    use host::wasmtime::timers::Host as TimersHost;

    let mut s = HostState::new();
    let now_ns = <HostState as TimersHost>::monotonic_now_ns(&mut s).await;
    let deadline = now_ns + NANOS_PER_MS;
    let start = Instant::now();
    <HostState as TimersHost>::sleep_until_monotonic_ns(&mut s, deadline).await;
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_nanos(NANOS_PER_MS),
        "sleep_until(+1ms) returned in {elapsed:?} — expected >= 1ms",
    );
    assert!(
        elapsed < Duration::from_millis(200),
        "sleep_until(+1ms) took {elapsed:?} — expected < 200ms sanity bound",
    );
}

fn adapter_wasm_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("target/wasm32-wasip1/release/adapter_wasmtime.wasm");
    p
}

/// End-to-end: instantiate `adapter-wasmtime.wasm` against a linker
/// wired with the real `host:wasmtime/timers` impl, then call the
/// exported `wasmos:runtime/timers.wait-for-nanos`. Rebuild recipe
/// (rerun if the adapter or its WIT change):
///
///   cargo component build --release --package adapter-wasmtime
#[tokio::test(flavor = "multi_thread")]
async fn timers_adapter_wasmtime_wait_for_nanos_via_component() {
    let adapter = adapter_wasm_path();
    if !adapter.exists() {
        panic!(
            "missing adapter at {}. Rebuild via:\n\
             cargo component build --release --package adapter-wasmtime",
            adapter.display()
        );
    }

    let engine = Engine::default();
    let component = Component::from_file(&engine, &adapter).expect("load adapter");

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::add_all_to_linker(&mut linker, |s| s)
        .expect("wire host:wasmtime + host:bootstrap + host:caps + host:grants + timers");
    caps::wasi_p2(&mut linker).expect("wire wasi:p2 for the adapter's cargo-component shim imports");

    let mut store = Store::new(&engine, HostState::new());
    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate adapter-wasmtime");

    // Locate the `wasmos:runtime/timers@0.2.0` export and its
    // `wait-for-nanos` func inside it. Component-level exports are
    // addressed by the same string wit-bindgen uses on the guest side.
    let timers_idx = instance
        .get_export_index(&mut store, None, "wasmos:runtime/timers@0.2.0")
        .expect("no wasmos:runtime/timers export on adapter");
    let wait_idx = instance
        .get_export_index(&mut store, Some(&timers_idx), "wait-for-nanos")
        .expect("no wait-for-nanos on the timers export");
    let wait = instance
        .get_func(&mut store, wait_idx)
        .expect("wait-for-nanos not a function");

    // Result signature is `result<_, error>` — canonical ABI lowers
    // that as a single `Val::Result`. We only care that it's Ok.
    let mut results = [Val::Bool(false)];
    let start = Instant::now();
    wait.call_async(&mut store, &[Val::U64(NANOS_PER_MS)], &mut results)
        .await
        .expect("wait-for-nanos call failed at wasmtime level");
    let elapsed = start.elapsed();

    assert!(
        elapsed >= Duration::from_nanos(NANOS_PER_MS),
        "adapter wait-for-nanos(1ms) returned in {elapsed:?} — host didn't actually sleep",
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "adapter wait-for-nanos(1ms) took {elapsed:?} — expected < 500ms sanity bound",
    );

    match &results[0] {
        Val::Result(Ok(_)) => { /* expected — sleep succeeded */ }
        Val::Result(Err(e)) => panic!("adapter returned err from wait-for-nanos: {e:?}"),
        other => panic!("expected result-typed return, got {other:?}"),
    }
}
