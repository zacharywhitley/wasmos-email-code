// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — wasmos host that round-trips the clock component.
// See docs/milestone-5-p2a-clock-component.md.
//
// 2026-09-28 — migrated off wasmtime::component::bindgen! + direct
// wasmtime types onto wasmos-runtime-api per the wasmos-bindgen arc
// (docs/design/runtime-abstraction/wasmos-bindgen-arc.md Slice 7).

//! Loads the Phase 2a clock component and drives its exported
//! `zenoh:runtime@0.1.0/clock` interface end-to-end.
//!
//! Scenario:
//!
//! 1. Instantiate under a wasmos [`ExecutionContext`] with a sandboxed
//!    WASI environment. The adapter auto-wires the wasi:* host set so
//!    the component's `wasi:clocks/monotonic-clock` +
//!    `wasi:io/poll` imports resolve.
//! 2. Call `clock.monotonic-now` twice; assert `c2 >= c1`.
//! 3. Call `monotonic-now`, `sleep(1_000_000)` (1 ms), `monotonic-now`
//!    and assert the guest-observed delta is >= 1 ms. Cross-check
//!    against `Instant::now()`.
//! 4. `sleep(0)` returns quickly.
//!
//! On success the binary prints `clock roundtrip OK` and exits 0.

use std::time::Instant;

use anyhow::{Context, Result, bail};
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, WasiEnvironment};
use wasmos_runtime_select::{RuntimeConfig, SelectedRuntime};

wasmos_runtime_bindgen_macro::bindgen!({
    path: "../../wit",
    world: "clock-component",
});

fn component_path() -> Result<std::path::PathBuf> {
    let this_crate = env!("CARGO_MANIFEST_DIR");
    let candidate = std::path::Path::new(this_crate)
        .join("..")
        .join("zenoh-runtime-clock-component")
        .join("target")
        .join("wasm32-wasip1")
        .join("release")
        .join("zenoh_runtime_clock_component.wasm");
    if !candidate.exists() {
        bail!(
            "component artifact not found at {}\n\
             build it first:\n  \
             cargo component build --release --manifest-path \
             crates/zenoh-runtime-clock-component/Cargo.toml",
            candidate.display()
        );
    }
    Ok(candidate.canonicalize()?)
}

#[tokio::main]
async fn main() -> Result<()> {
    // -----------------------------------------------------------------
    // 1. wasmos setup.
    // -----------------------------------------------------------------
    let runtime =
        SelectedRuntime::new(RuntimeConfig::default()).context("SelectedRuntime::new")?;

    let path = component_path()?;
    let component = runtime
        .compile_component(
            ComponentSource::Path {
                path: path.clone(),
                name: Some("zenoh-runtime-clock-component".to_string()),
            },
            Default::default(),
        )
        .await
        .with_context(|| format!("compile_component({})", path.display()))?;

    let ctx = ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed());
    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .context("instantiate clock-component")?;

    let mut bindings = ClockComponent::new(&mut instance);
    let mut clock_iface = bindings.zenoh_runtime_clock();

    // -----------------------------------------------------------------
    // 2. Monotonicity.
    // -----------------------------------------------------------------
    let t0 = clock_iface.call_monotonic_now().await.context("monotonic-now #1")?;
    let t1 = clock_iface.call_monotonic_now().await.context("monotonic-now #2")?;
    if t1 < t0 {
        bail!("monotonic clock went backwards: t0={t0} ns, t1={t1} ns");
    }
    println!(
        "[host] monotonicity OK (back-to-back reads: t0={t0} ns, t1={t1} ns, delta={} ns)",
        t1 - t0
    );

    // -----------------------------------------------------------------
    // 3. sleep(1 ms) advances the clock by >= 1 ms.
    // -----------------------------------------------------------------
    let one_ms_ns: u64 = 1_000_000;
    let host_before = Instant::now();
    let before = clock_iface
        .call_monotonic_now()
        .await
        .context("monotonic-now before sleep")?;
    clock_iface.call_sleep(one_ms_ns).await.context("sleep(1 ms)")?;
    let after = clock_iface
        .call_monotonic_now()
        .await
        .context("monotonic-now after sleep")?;
    let host_elapsed = host_before.elapsed();

    let guest_elapsed_ns = after - before;
    if guest_elapsed_ns < one_ms_ns {
        bail!(
            "sleep(1 ms) advanced guest clock by only {guest_elapsed_ns} ns \
             (< {one_ms_ns} ns)"
        );
    }
    if host_elapsed.as_nanos() < one_ms_ns as u128 {
        bail!(
            "sleep(1 ms) returned after only {:?} on the host clock (< 1 ms)",
            host_elapsed
        );
    }
    println!(
        "[host] sleep(1 ms) OK — guest advanced by {guest_elapsed_ns} ns, host {:?}",
        host_elapsed
    );

    // -----------------------------------------------------------------
    // 4. sleep(0) returns quickly.
    // -----------------------------------------------------------------
    let zero_before = Instant::now();
    clock_iface.call_sleep(0).await.context("sleep(0)")?;
    let zero_elapsed = zero_before.elapsed();
    if zero_elapsed.as_millis() > 100 {
        bail!(
            "sleep(0) took {:?} — expected near-immediate return",
            zero_elapsed
        );
    }
    println!("[host] sleep(0) OK (elapsed {:?})", zero_elapsed);

    println!("clock roundtrip OK");
    Ok(())
}
