// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 1 — wasmos host that round-trips the memory link
// component. Retargeted at the Phase 2b `link-memory-component` world
// (see docs/milestone-5-p2b-wit-split.md).
//
// 2026-09-28 — migrated off wasmtime::component::bindgen! + direct
// wasmtime types onto wasmos-runtime-api per the wasmos-bindgen arc
// (docs/design/runtime-abstraction/wasmos-bindgen-arc.md Slice 7).
// Exercises Slice 3c end-to-end (exported resource `link` with 8
// methods, plus a `create-pair` factory returning a tuple of two).

//! Loads the memory link component and drives its exported
//! `zenoh:runtime@0.1.0/link` + `.../link-memory` interfaces
//! end-to-end.

use anyhow::{Context, Result, bail};
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, WasiEnvironment};
use wasmos_runtime_select::{RuntimeConfig, SelectedRuntime};

wasmos_runtime_bindgen_macro::bindgen!({
    path: "../../wit",
    world: "link-memory-component",
});

fn component_path() -> Result<std::path::PathBuf> {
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

#[tokio::main]
async fn main() -> Result<()> {
    // -----------------------------------------------------------------
    // 1. wasmos setup — runtime, component, context.
    // -----------------------------------------------------------------
    let runtime =
        SelectedRuntime::new(RuntimeConfig::default()).context("SelectedRuntime::new")?;

    let path = component_path()?;
    let component = runtime
        .compile_component(
            ComponentSource::Path {
                path: path.clone(),
                name: Some("zenoh-wasm-link-component".to_string()),
            },
            Default::default(),
        )
        .await
        .with_context(|| format!("compile_component({})", path.display()))?;

    let ctx = ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed());
    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .context("instantiate link-memory-component")?;

    let mut bindings = LinkMemoryComponent::new(&mut instance);

    // -----------------------------------------------------------------
    // 2. Mint a pair.
    // -----------------------------------------------------------------
    let mut link_memory_iface = bindings.zenoh_runtime_link_memory();
    let (a, b) = link_memory_iface
        .call_create_pair()
        .await
        .context("create-pair failed")?;
    println!("[host] create-pair -> two link resources minted");

    // -----------------------------------------------------------------
    // 3. Metadata invariants.
    // -----------------------------------------------------------------
    let mut link_ops = bindings.zenoh_runtime_link();

    let a_local = link_ops.call_link_local_address(a.clone()).await?;
    let a_remote = link_ops.call_link_remote_address(a.clone()).await?;
    let b_local = link_ops.call_link_local_address(b.clone()).await?;
    let b_remote = link_ops.call_link_remote_address(b.clone()).await?;
    assert_eq!(a_local, b_remote, "address symmetry: a.local == b.remote");
    assert_eq!(a_remote, b_local, "address symmetry: a.remote == b.local");
    assert_ne!(a_local, a_remote, "same-side local != remote");
    println!("[host] address symmetry OK ({a_local} <-> {b_local})");

    let mtu = link_ops.call_link_mtu(a.clone()).await?;
    assert_eq!(mtu, u16::MAX, "memory link MTU must be u16::MAX");
    let reliability = link_ops.call_link_reliability(a.clone()).await?;
    assert!(
        matches!(reliability, Reliability::Reliable),
        "memory link is reliable"
    );
    let framing = link_ops.call_link_framing(a.clone()).await?;
    assert!(
        matches!(framing, Framing::Streamed),
        "memory link is streamed"
    );
    println!("[host] metadata OK (mtu=u16::MAX, reliable, streamed)");

    // -----------------------------------------------------------------
    // 4. Round-trip bytes both directions.
    // -----------------------------------------------------------------
    let ping = b"ping-from-a".to_vec();
    let n = link_ops
        .call_link_write(a.clone(), ping.clone())
        .await?
        .map_err(|e| anyhow::anyhow!("write a->b failed: {e:?}"))?;
    assert_eq!(n as usize, ping.len(), "write accepted full payload");

    let got = link_ops
        .call_link_read(b.clone(), ping.len() as u32)
        .await?
        .map_err(|e| anyhow::anyhow!("read b failed: {e:?}"))?;
    assert_eq!(got.as_slice(), ping.as_slice(), "b received exactly what a sent");
    println!("[host] a -> b round-trip OK ({:?})", String::from_utf8_lossy(&got));

    let pong = b"pong-from-b".to_vec();
    let n = link_ops
        .call_link_write(b.clone(), pong.clone())
        .await?
        .map_err(|e| anyhow::anyhow!("write b->a failed: {e:?}"))?;
    assert_eq!(n as usize, pong.len());

    let got = link_ops
        .call_link_read(a.clone(), pong.len() as u32)
        .await?
        .map_err(|e| anyhow::anyhow!("read a failed: {e:?}"))?;
    assert_eq!(got.as_slice(), pong.as_slice(), "a received exactly what b sent");
    println!("[host] b -> a round-trip OK ({:?})", String::from_utf8_lossy(&got));

    // -----------------------------------------------------------------
    // 5. Close semantics — after a.close(), b's next read returns
    //    LinkError::Closed once the queue drains.
    // -----------------------------------------------------------------
    let last = b"last-word".to_vec();
    link_ops
        .call_link_write(a.clone(), last.clone())
        .await?
        .map_err(|e| anyhow::anyhow!("final write failed: {e:?}"))?;
    link_ops
        .call_link_close(a.clone())
        .await?
        .map_err(|e| anyhow::anyhow!("close a failed: {e:?}"))?;
    let drained = link_ops
        .call_link_read(b.clone(), last.len() as u32)
        .await?
        .map_err(|e| anyhow::anyhow!("drain read failed: {e:?}"))?;
    assert_eq!(drained.as_slice(), last.as_slice(), "b drains queued bytes after peer close");

    let after_close = link_ops.call_link_read(b.clone(), 16).await?;
    match after_close {
        Err(LinkError::Closed) => {
            println!("[host] close semantics OK — peer read returned link-error::closed");
        }
        other => bail!("expected link-error::closed after peer close+drain, got {other:?}"),
    }

    // -----------------------------------------------------------------
    // 6. Resource cleanup happens automatically on Instance drop
    //    (arc doc Gap 3 — wasmos-runtime-api uses instance-scoped
    //    resource lifetimes; there's no explicit resource_drop
    //    entry point today. See ResourceHierarchy in runtime-api).
    // -----------------------------------------------------------------

    println!("link roundtrip OK");
    Ok(())
}
