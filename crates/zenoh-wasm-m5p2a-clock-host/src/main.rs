// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — wasmtime host that round-trips the clock component.
// See docs/milestone-5-p2a-clock-component.md.

//! Loads the Phase 2a clock component and drives its exported
//! `zenoh:runtime@0.1.0/clock` interface end-to-end.
//!
//! Scenario:
//!
//! 1. Instantiate the component in a fresh `wasmtime::Store` with a WASI
//!    context (the component imports `wasi:clocks/monotonic-clock` and
//!    `wasi:io/poll`, which `wasmtime_wasi::p2::add_to_linker_sync`
//!    supplies).
//! 2. Call `clock.monotonic-now` twice back-to-back and assert the second
//!    value is `>=` the first — the WIT surface's monotonicity contract.
//! 3. Call `clock.monotonic-now`, `clock.sleep(1_000_000)` (1 ms), then
//!    `clock.monotonic-now` and assert the elapsed delta is `>= 1 ms`
//!    minus a small slack for host-timer coarseness. WASI's contract
//!    permits sleeping longer than requested (host may resolve on the
//!    next timer tick); no upper bound is enforced.
//! 4. Call `clock.sleep(0)` and assert it returns "quickly" (within
//!    reasonable host slack) — probes the edge-case documented in the
//!    guest's `sleep` method.
//!
//! On success the binary prints `clock roundtrip OK` and exits 0.

use std::time::Instant;

use wasmtime::component::{Component, Linker};
use wasmtime::error::Context;
use wasmtime::{bail, Config, Engine, Result, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Generate bindings for the exported interface. Points at the same WIT
// package the component was compiled against, so the generated types
// match byte-for-byte. `world: "clock-component"` selects the Phase 2a
// world from wit/clock.wit — the same wit/ dir also contains Phase 1's
// `link-component` world, but bindgen! only pulls in what the selected
// world references.
wasmtime::component::bindgen!({
    path: "../../wit",
    world: "clock-component",
});

/// Wasmtime store data — holds the WASI context so the component's
/// `wasi:clocks` / `wasi:io/poll` imports resolve, plus the resource
/// table WASI uses. Same shape as the m5p1-host `HostState`.
struct HostState {
    ctx: WasiCtx,
    table: ResourceTable,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.ctx,
            table: &mut self.table,
        }
    }
}

/// Locate the built component artifact. Emit a helpful diagnostic if it's
/// missing (avoids the "file not found" trap for anyone running the host
/// binary before `cargo component build`).
fn component_path() -> Result<std::path::PathBuf> {
    // Path is relative to the host crate's Cargo.toml directory. Both are
    // sibling directories under `crates/`.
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
             build it first: \n  \
             cargo component build --release --manifest-path \
             crates/zenoh-runtime-clock-component/Cargo.toml",
            candidate.display()
        );
    }
    Ok(candidate.canonicalize()?)
}

fn main() -> Result<()> {
    // -----------------------------------------------------------------
    // 1. Wasmtime setup — engine, component, linker, WASI context.
    // -----------------------------------------------------------------
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).context("Engine::new")?;

    let path = component_path()?;
    let component = Component::from_file(&engine, &path)
        .with_context(|| format!("Component::from_file({})", path.display()))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    // Register the WASI 0.2 host set. The clock component's declared
    // imports are `wasi:clocks/monotonic-clock` and `wasi:io/poll`; both
    // ship with `wasmtime_wasi::p2` and are wired in by this single call.
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
        .context("add wasmtime-wasi to linker")?;

    let ctx = WasiCtxBuilder::new()
        .inherit_stdout()
        .inherit_stderr()
        .build();
    let mut store = Store::new(
        &engine,
        HostState {
            ctx,
            table: ResourceTable::new(),
        },
    );

    let bindings = ClockComponent::instantiate(&mut store, &component, &linker)
        .context("instantiate clock-component")?;

    // -----------------------------------------------------------------
    // 2. Monotonicity: two back-to-back reads produce c2 >= c1.
    // -----------------------------------------------------------------
    let clock_iface = bindings.zenoh_runtime_clock();
    let t0 = clock_iface.call_monotonic_now(&mut store).context("monotonic-now #1")?;
    let t1 = clock_iface.call_monotonic_now(&mut store).context("monotonic-now #2")?;
    if t1 < t0 {
        bail!("monotonic clock went backwards: t0={t0} ns, t1={t1} ns");
    }
    println!(
        "[host] monotonicity OK (back-to-back reads: t0={t0} ns, t1={t1} ns, delta={} ns)",
        t1 - t0
    );

    // -----------------------------------------------------------------
    // 3. Sleep advances the clock by at least the requested duration.
    //     Sleep 1 ms; assert the delta between the guest's own reads is
    //     >= 1 ms (in nanoseconds).
    // -----------------------------------------------------------------
    let one_ms_ns: u64 = 1_000_000;

    // Also cross-check against the host wall clock as a sanity probe —
    // the guest can't lie to us about how long it took to return, and the
    // host's `Instant::elapsed` gives an independent lower bound.
    let host_before = Instant::now();
    let before = clock_iface
        .call_monotonic_now(&mut store)
        .context("monotonic-now before sleep")?;
    clock_iface
        .call_sleep(&mut store, one_ms_ns)
        .context("sleep(1 ms)")?;
    let after = clock_iface
        .call_monotonic_now(&mut store)
        .context("monotonic-now after sleep")?;
    let host_elapsed = host_before.elapsed();

    let guest_elapsed_ns = after - before;
    if guest_elapsed_ns < one_ms_ns {
        bail!(
            "sleep(1 ms) advanced guest clock by only {guest_elapsed_ns} ns \
             (< {one_ms_ns} ns): the guest's monotonic clock claims less time \
             passed than we asked to sleep"
        );
    }
    if host_elapsed.as_nanos() < one_ms_ns as u128 {
        bail!(
            "sleep(1 ms) returned after only {:?} on the host clock \
             (< 1 ms): the WASI sleep short-circuited",
            host_elapsed
        );
    }
    println!(
        "[host] sleep(1 ms) OK — guest clock advanced by {guest_elapsed_ns} ns, \
         host wall clock advanced by {:?}",
        host_elapsed
    );

    // -----------------------------------------------------------------
    // 4. sleep(0) is a valid call — should return quickly.
    //     We're not asserting a specific upper bound (host schedulers
    //     have wide slack); we just probe that it doesn't hang or trap.
    // -----------------------------------------------------------------
    let zero_before = Instant::now();
    clock_iface.call_sleep(&mut store, 0).context("sleep(0)")?;
    let zero_elapsed = zero_before.elapsed();
    // Loose bound: 100 ms is enormous slack for an intended no-op. If a
    // host takes longer than that for sleep(0), something is wrong.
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
