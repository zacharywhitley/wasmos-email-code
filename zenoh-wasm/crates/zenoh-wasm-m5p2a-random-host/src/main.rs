// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — wasmtime host that round-trips the random component.
// See docs/milestone-5-p2a-random-component.md.

//! Loads the Phase 2a random component and drives its exported
//! `zenoh:runtime@0.1.0/random` interface end-to-end.
//!
//! Scenario:
//!
//! 1. Instantiate the component in a fresh `wasmtime::Store` with a WASI
//!    context. `wasmtime-wasi`'s host set supplies `wasi:random/random`
//!    (and every incidental `wasi:*` import), so the component's WIT-
//!    level `import wasi:random/random` resolves to wasmtime's real
//!    entropy source.
//! 2. Call `random.fill(32)` twice, assert non-empty and inequality of
//!    the two 32-byte buffers — a CSPRNG collision on 32 bytes has
//!    probability 2^-256, so treating any equality as a test failure is
//!    fine (mirrors the `Random` trait test suite in
//!    `crates/zenoh-wasm-runtime/src/lib.rs`).
//! 3. Call `random.next-u64()` twice, assert inequality (collision
//!    probability 2^-64).
//! 4. Also probe zero-length `fill(0)` for the empty-buffer edge case
//!    (the Rust trait's `empty_fill_is_ok` test exercises the same).
//!
//! On success the binary prints `random roundtrip OK` and exits 0.

use wasmtime::component::{Component, Linker};
use wasmtime::error::Context;
use wasmtime::{bail, Config, Engine, Result, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Generate bindings for the exported interface. Points at the same WIT
// package the component was compiled against, so the generated types
// match byte-for-byte.
wasmtime::component::bindgen!({
    path: "../../wit",
    world: "random-component",
});

/// Wasmtime store data — holds the WASI context so the component's
/// `wasi:random/random` import (plus incidental `wasi:cli/*` / `wasi:io/*`
/// / `wasi:filesystem/*` imports pulled in by Rust `std`) resolve.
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

/// Locate the built component artifact. Emit a helpful diagnostic if
/// it's missing.
fn component_path() -> Result<std::path::PathBuf> {
    let this_crate = env!("CARGO_MANIFEST_DIR");
    let candidate = std::path::Path::new(this_crate)
        .join("..")
        .join("zenoh-runtime-random-component")
        .join("target")
        .join("wasm32-wasip1")
        .join("release")
        .join("zenoh_runtime_random_component.wasm");
    if !candidate.exists() {
        bail!(
            "component artifact not found at {}\n\
             build it first:\n  \
             cargo component build --release --manifest-path \
             crates/zenoh-runtime-random-component/Cargo.toml",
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

    let bindings = RandomComponent::instantiate(&mut store, &component, &linker)
        .context("instantiate random-component")?;

    let iface = bindings.zenoh_runtime_random();

    // -----------------------------------------------------------------
    // 2. fill(32) twice, assert difference.
    // -----------------------------------------------------------------
    let a = iface.call_fill(&mut store, 32).context("fill #1 failed")?;
    let b = iface.call_fill(&mut store, 32).context("fill #2 failed")?;

    assert_eq!(a.len(), 32, "first fill returned {} bytes, expected 32", a.len());
    assert_eq!(b.len(), 32, "second fill returned {} bytes, expected 32", b.len());
    // Probability of a full 32-byte collision from a CSPRNG is 2^-256 —
    // this assertion is effectively certain to hold.
    assert_ne!(a, b, "two 32-byte fills produced identical output");
    // Additional smoke: neither buffer should be all-zero. Probability
    // 2^-256 per call, but a bug in the passthrough would collapse both
    // to zero.
    assert_ne!(a, vec![0u8; 32], "first fill returned all-zero");
    assert_ne!(b, vec![0u8; 32], "second fill returned all-zero");
    println!(
        "[host] fill(32) x2 OK (buf1 head = {:02x?}, buf2 head = {:02x?})",
        &a[..4],
        &b[..4],
    );

    // -----------------------------------------------------------------
    // 3. next-u64() twice, assert difference.
    // -----------------------------------------------------------------
    let u = iface
        .call_next_u64(&mut store)
        .context("next-u64 #1 failed")?;
    let v = iface
        .call_next_u64(&mut store)
        .context("next-u64 #2 failed")?;
    // Collision probability 2^-64 — vanishingly small but not zero.
    // We treat equality as a test failure because in practice it never
    // happens; if a future WASI polyfill returns constants, this fires.
    assert_ne!(u, v, "two next-u64 calls returned {u}");
    println!("[host] next-u64() x2 OK ({u:016x}, {v:016x})");

    // -----------------------------------------------------------------
    // 4. Empty fill edge case — the Rust trait test suite requires
    //    `fill(&mut [])` to succeed. WIT's `fill(0)` is the same shape.
    // -----------------------------------------------------------------
    let empty = iface
        .call_fill(&mut store, 0)
        .context("fill(0) failed")?;
    if !empty.is_empty() {
        bail!("fill(0) returned {} bytes, expected 0", empty.len());
    }
    println!("[host] fill(0) OK");

    println!("random roundtrip OK");
    Ok(())
}
