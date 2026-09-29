// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 2a — wasmos host that round-trips the random component.
// See docs/milestone-5-p2a-random-component.md.
//
// 2026-09-28 — migrated off wasmtime::component::bindgen! + direct
// wasmtime types onto wasmos-runtime-api per the wasmos-bindgen arc
// (docs/design/runtime-abstraction/wasmos-bindgen-arc.md Slice 7).
// Behavioural surface identical; adapter choice is a build-time
// feature on wasmos-runtime-select.

//! Loads the Phase 2a random component and drives its exported
//! `zenoh:runtime@0.1.0/random` interface end-to-end.
//!
//! Scenario:
//!
//! 1. Instantiate the component under a fresh wasmos [`ExecutionContext`]
//!    with a sandboxed WASI environment. The adapter (wasmtime-v48 by
//!    default via `wasmos-runtime-select`) auto-wires WASI 0.2 when
//!    `ExecutionContext.wasi` is populated, so `wasi:random/random`
//!    plus incidental `wasi:cli`/`wasi:io`/`wasi:filesystem` imports
//!    all resolve.
//! 2. Call `random.fill(32)` twice, assert non-empty and inequality of
//!    the two 32-byte buffers.
//! 3. Call `random.next-u64()` twice, assert inequality.
//! 4. Also probe zero-length `fill(0)` for the empty-buffer edge case.
//!
//! On success the binary prints `random roundtrip OK` and exits 0.

use anyhow::{Context, Result, bail};
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, WasiEnvironment};
use wasmos_runtime_select::{RuntimeConfig, SelectedRuntime};

// Generate bindings for the exported interface. Points at the same
// WIT package the component was compiled against, so the generated
// types match byte-for-byte.
wasmos_runtime_bindgen_macro::bindgen!({
    path: "../../wit",
    world: "random-component",
});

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

#[tokio::main]
async fn main() -> Result<()> {
    // -----------------------------------------------------------------
    // 1. wasmos setup — runtime, component, execution context.
    // -----------------------------------------------------------------
    // Second-adapter arc §25 friction: `SelectedRuntime::new`'s
    // signature diverges between adapters (v48 takes `RuntimeConfig`,
    // wamr-cm is nullary). Cfg-gate the construction to keep this
    // binary buildable under `--features wamr-cm` while defaulting
    // to `wasmtime-lts`.
    #[cfg(feature = "wasmtime-lts")]
    let runtime =
        SelectedRuntime::new(RuntimeConfig::default()).context("SelectedRuntime::new")?;
    #[cfg(feature = "wamr-cm")]
    let runtime = SelectedRuntime::new();
    #[cfg(feature = "wamr-cm")]
    let _ = RuntimeConfig::default();

    let path = component_path()?;
    let component = runtime
        .compile_component(
            ComponentSource::Path {
                path: path.clone(),
                name: Some("zenoh-runtime-random-component".to_string()),
            },
            Default::default(),
        )
        .await
        .with_context(|| format!("compile_component({})", path.display()))?;

    // Sandboxed WASI environment. Adapter auto-wires the wasi:* host
    // set when `wasi.is_some()`; no explicit `add_to_linker` needed.
    let ctx = ExecutionContext::new().with_wasi(WasiEnvironment::sandboxed());

    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .context("instantiate random-component")?;

    let mut bindings = RandomComponent::new(&mut instance);
    let mut iface = bindings.zenoh_runtime_random();

    // -----------------------------------------------------------------
    // 2. fill(32) twice, assert difference.
    // -----------------------------------------------------------------
    let a = iface.call_fill(32).await.context("fill #1 failed")?;
    let b = iface.call_fill(32).await.context("fill #2 failed")?;

    assert_eq!(a.len(), 32, "first fill returned {} bytes, expected 32", a.len());
    assert_eq!(b.len(), 32, "second fill returned {} bytes, expected 32", b.len());
    // Probability of a full 32-byte collision from a CSPRNG is 2^-256 —
    // this assertion is effectively certain to hold.
    assert_ne!(a, b, "two 32-byte fills produced identical output");
    // Additional smoke: neither buffer should be all-zero.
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
    let u = iface.call_next_u64().await.context("next-u64 #1 failed")?;
    let v = iface.call_next_u64().await.context("next-u64 #2 failed")?;
    // Collision probability 2^-64 — vanishingly small but not zero.
    assert_ne!(u, v, "two next-u64 calls returned {u}");
    println!("[host] next-u64() x2 OK ({u:016x}, {v:016x})");

    // -----------------------------------------------------------------
    // 4. Empty fill edge case.
    // -----------------------------------------------------------------
    let empty = iface.call_fill(0).await.context("fill(0) failed")?;
    if !empty.is_empty() {
        bail!("fill(0) returned {} bytes, expected 0", empty.len());
    }
    println!("[host] fill(0) OK");

    println!("random roundtrip OK");
    Ok(())
}
