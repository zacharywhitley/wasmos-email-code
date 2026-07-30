// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 1 — wasmtime host that round-trips the memory link
// component. Retargeted at the Phase 2b `link-memory-component` world
// (see docs/milestone-5-p2b-wit-split.md); no longer probes the
// removed `connect` stub because the WIT split means the memory
// component's world does not declare `connect` at all.
// See docs/milestone-5-p1-link-wit-round-trip.md for the original
// design record.

//! Loads the memory link component and drives its exported
//! `zenoh:runtime@0.1.0/link` + `.../link-memory` interfaces
//! end-to-end.
//!
//! Scenario:
//!
//! 1. Instantiate the component in a fresh `wasmtime::Store` with a WASI
//!    context (the component was built for `wasm32-wasip2` and imports
//!    some `wasi:cli` interfaces incidentally).
//! 2. Call `link-memory.create-pair` to mint two paired link resources
//!    `(a, b)`.
//! 3. Probe metadata on both resources — MTU, reliability, framing, and
//!    the address-symmetry invariant (`a.local == b.remote`).
//! 4. Round-trip bytes through the pair in both directions.
//! 5. Test end-of-stream semantics by dropping / closing one end and
//!    verifying the peer sees `link-error::closed`.
//! 6. Drop the resources cleanly.
//!
//! Prior to the Phase 2b WIT split (see
//! docs/milestone-5-p2b-wit-split.md) this host also probed
//! `connect(...) -> link-error::other`. That branch is gone because
//! the memory component's `link-memory-component` world does not
//! declare a `connect` at all — the call site would fail to compile
//! rather than round-trip an error. That's the whole point of the
//! split.
//!
//! On success the binary prints `link roundtrip OK` and exits 0.

use wasmtime::component::{Component, Linker, ResourceAny};
use wasmtime::error::Context;
use wasmtime::{bail, Config, Engine, Result, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Generate bindings for the exported world. Points at the same WIT
// package the component was compiled against, so the generated types
// match byte-for-byte. `world: "link-memory-component"` selects the
// world that combines `interface link` (the shared resource type +
// methods) and `interface link-memory` (`create-pair`). The generated
// `LinkMemoryComponent` binding exposes both interfaces via distinct
// accessor methods; see the call sites below.
wasmtime::component::bindgen!({
    path: "../../wit",
    world: "link-memory-component",
});

/// Wasmtime store data — holds the WASI context so the component's
/// incidental WASI imports resolve, plus the resource table WASI uses.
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
        .join("zenoh-wasm-link-component")
        .join("target")
        .join("wasm32-wasip1")
        .join("release")
        .join("zenoh_wasm_link_component.wasm");
    if !candidate.exists() {
        bail!(
            "component artifact not found at {}\n\
             build it first: \n  \
             cargo component build --release --manifest-path \
             crates/zenoh-wasm-link-component/Cargo.toml",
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
    // The component imports a few `wasi:cli` / `wasi:io` interfaces
    // incidentally (they get linked in when a Rust `cdylib` wasip2
    // component pulls in `std`); register the WASI 0.2 host set so
    // instantiation succeeds.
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

    let bindings = LinkMemoryComponent::instantiate(&mut store, &component, &linker)
        .context("instantiate link-memory-component")?;

    // -----------------------------------------------------------------
    // 2. Mint a pair. Post-split, `create-pair` lives on the sibling
    //    interface `link-memory`; the generated bindings expose it via
    //    `zenoh_runtime_link_memory()` rather than the old
    //    `zenoh_runtime_link()`. The per-endpoint methods still live on
    //    `zenoh_runtime_link()` — same resource type, same ABI.
    // -----------------------------------------------------------------
    let link_iface = bindings.zenoh_runtime_link();
    let link_memory_iface = bindings.zenoh_runtime_link_memory();
    let (a, b) = link_memory_iface
        .call_create_pair(&mut store)
        .context("create-pair failed")?;

    println!("[host] create-pair -> two link resources minted");

    // -----------------------------------------------------------------
    // 3. Metadata invariants.
    // -----------------------------------------------------------------
    // Use the resource-method entry points on the generated `GuestLink`
    // proxy. Each of these is a call through the WIT canonical ABI to the
    // component's `GuestLink` methods, returning normal Rust types.
    let link_ops = link_iface.link();

    let a_local = link_ops.call_local_address(&mut store, a)?;
    let a_remote = link_ops.call_remote_address(&mut store, a)?;
    let b_local = link_ops.call_local_address(&mut store, b)?;
    let b_remote = link_ops.call_remote_address(&mut store, b)?;
    assert_eq!(a_local, b_remote, "address symmetry: a.local == b.remote");
    assert_eq!(a_remote, b_local, "address symmetry: a.remote == b.local");
    assert_ne!(a_local, a_remote, "same-side local != remote");
    println!("[host] address symmetry OK ({a_local} <-> {b_local})");

    let mtu = link_ops.call_mtu(&mut store, a)?;
    assert_eq!(mtu, u16::MAX, "memory link MTU must be u16::MAX");
    let reliability = link_ops.call_reliability(&mut store, a)?;
    assert!(
        matches!(
            reliability,
            exports::zenoh::runtime::link::Reliability::Reliable
        ),
        "memory link is reliable"
    );
    let framing = link_ops.call_framing(&mut store, a)?;
    assert!(
        matches!(framing, exports::zenoh::runtime::link::Framing::Streamed),
        "memory link is streamed"
    );
    println!("[host] metadata OK (mtu=u16::MAX, reliable, streamed)");

    // -----------------------------------------------------------------
    // 4. Round-trip bytes both directions.
    // -----------------------------------------------------------------
    let ping = b"ping-from-a";
    let n = link_ops
        .call_write(&mut store, a, ping)?
        .map_err(|e| wasmtime::format_err!("write a->b failed: {e:?}"))?;
    assert_eq!(n as usize, ping.len(), "write accepted full payload");

    let got = link_ops
        .call_read(&mut store, b, ping.len() as u32)?
        .map_err(|e| wasmtime::format_err!("read b failed: {e:?}"))?;
    assert_eq!(got.as_slice(), ping, "b received exactly what a sent");
    println!("[host] a -> b round-trip OK ({:?})", String::from_utf8_lossy(&got));

    let pong = b"pong-from-b";
    let n = link_ops
        .call_write(&mut store, b, pong)?
        .map_err(|e| wasmtime::format_err!("write b->a failed: {e:?}"))?;
    assert_eq!(n as usize, pong.len());

    let got = link_ops
        .call_read(&mut store, a, pong.len() as u32)?
        .map_err(|e| wasmtime::format_err!("read a failed: {e:?}"))?;
    assert_eq!(got.as_slice(), pong, "a received exactly what b sent");
    println!("[host] b -> a round-trip OK ({:?})", String::from_utf8_lossy(&got));

    // -----------------------------------------------------------------
    // 5. Close semantics — after `a.close()`, the peer's next read
    //    returns `link-error::closed` once the queue drains.
    // -----------------------------------------------------------------
    // First queue a "last" chunk on a, then close a, then confirm b can
    // still drain it before hitting the closed signal.
    let last = b"last-word";
    link_ops
        .call_write(&mut store, a, last)?
        .map_err(|e| wasmtime::format_err!("final write failed: {e:?}"))?;
    link_ops
        .call_close(&mut store, a)?
        .map_err(|e| wasmtime::format_err!("close a failed: {e:?}"))?;
    let drained = link_ops
        .call_read(&mut store, b, last.len() as u32)?
        .map_err(|e| wasmtime::format_err!("drain read failed: {e:?}"))?;
    assert_eq!(drained.as_slice(), last, "b drains queued bytes after peer close");

    let after_close = link_ops.call_read(&mut store, b, 16)?;
    match after_close {
        Err(exports::zenoh::runtime::link::LinkError::Closed) => {
            println!("[host] close semantics OK — peer read returned link-error::closed");
        }
        other => bail!("expected link-error::closed after peer close+drain, got {other:?}"),
    }

    // -----------------------------------------------------------------
    // 6. Drop resources cleanly. Explicit `resource_drop` returns the
    //    resource to the component's table; on the host side this is
    //    what `Resource::drop` does under the hood.
    // -----------------------------------------------------------------
    resource_drop(&mut store, a)?;
    resource_drop(&mut store, b)?;

    // No connect() probe post-split — the memory component's world
    // does not declare `connect` at all, so there is no stub to
    // exercise. That's the whole point of the Phase 2b WIT split; the
    // trap-stub and error-stub anti-patterns are gone. See
    // docs/milestone-5-p2b-wit-split.md.

    println!("link roundtrip OK");
    Ok(())
}

/// Explicitly drop a resource handle. wasmtime's `ResourceAny::resource_drop`
/// is the direct-drop entry point; the generated bindings expose it as
/// a method on the resource handle.
fn resource_drop(store: &mut Store<HostState>, r: ResourceAny) -> Result<()> {
    r.resource_drop(store).context("resource_drop")
}
