//! ADR-0026 (wasmos) §F.6e step 1 — verify host-provider registration
//! + memory-context attach round-trip through the runtime-guest.
//!
//! Doesn't yet exercise the callback dispatch path (that needs a
//! test component that imports a provider-satisfied interface); this
//! test just proves the two new `RuntimeGuest` methods
//! (`register_host_provider` + `attach_host_provider_memory`) actually
//! reach the runtime-guest's C-ABI exports and produce a stable
//! non-zero handle.
//!
//! # Fixture requirement
//!
//! `runtime-guest.wasm` must exist. `#[ignore]`-gated because it's
//! a workspace-built artefact.

#![allow(deprecated)]

use wasmcm_cm_host::component_runtime::RuntimeGuest;

fn runtime_guest_path() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent() // hosts/
        .and_then(|p| p.parent()) // repo root
        .expect("workspace root")
        .join("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm")
}

#[test]
#[ignore = "requires wasmcm_runtime_guest.wasm; run `just build-runtime-guest` first"]
fn register_host_provider_returns_non_zero_stable_handle() {
    let path = runtime_guest_path();
    if !path.exists() {
        eprintln!(
            "skipping: runtime-guest.wasm not present at {}",
            path.display()
        );
        return;
    }
    let bytes = std::fs::read(&path).expect("read runtime-guest bytes");
    let rt = RuntimeGuest::new(&bytes).expect("construct RuntimeGuest");

    // First registration — handle > 0 (slot 0 is reserved sentinel).
    let h1 = rt
        .register_host_provider("wasmos:host/grants-introspect@0.1.0", 2)
        .expect("first register must succeed");
    assert!(h1 > 0, "handle must be non-zero; got {h1}");

    // Distinct interface → distinct handle.
    let h2 = rt
        .register_host_provider("wasi:io/poll@0.2.6", 0)
        .expect("second register must succeed");
    assert!(h2 > 0);
    assert_ne!(h1, h2, "distinct interfaces must produce distinct handles");
}

#[test]
#[ignore = "requires wasmcm_runtime_guest.wasm; run `just build-runtime-guest` first"]
fn attach_host_provider_memory_accepts_stub_context_on_valid_handle() {
    let path = runtime_guest_path();
    if !path.exists() {
        eprintln!("skipping: runtime-guest.wasm not present at {}", path.display());
        return;
    }
    let bytes = std::fs::read(&path).expect("read runtime-guest bytes");
    let rt = RuntimeGuest::new(&bytes).expect("construct RuntimeGuest");

    let h = rt
        .register_host_provider("wasmos:host/grants-introspect@0.1.0", 2)
        .expect("register must succeed");
    // Stub memory + realloc handles: opaque `u64` on the wire.
    // The runtime-guest side just stashes them; no wasmtime callback
    // gets minted until the target workload actually invokes the
    // provider. So arbitrary sentinel u64s here are fine for a
    // registration-round-trip proof.
    rt.attach_host_provider_memory(
        h, /*memory_handle=*/ 0x0000_0000_0000_0001,
        /*realloc_handle=*/ 0x0000_0000_0000_0002,
        /*string_encoding_tag=*/ 0, // utf-8
    )
    .expect("attach must succeed on a valid handle + valid encoding tag");
}

#[test]
#[ignore = "requires wasmcm_runtime_guest.wasm; run `just build-runtime-guest` first"]
fn attach_host_provider_memory_rejects_invalid_string_encoding_tag() {
    let path = runtime_guest_path();
    if !path.exists() {
        eprintln!("skipping: runtime-guest.wasm not present at {}", path.display());
        return;
    }
    let bytes = std::fs::read(&path).expect("read runtime-guest bytes");
    let rt = RuntimeGuest::new(&bytes).expect("construct RuntimeGuest");

    let h = rt
        .register_host_provider("wasmos:host/grants-introspect@0.1.0", 2)
        .expect("register must succeed");
    let err = rt
        .attach_host_provider_memory(h, 1, 2, /*string_encoding_tag=*/ 42)
        .expect_err("out-of-range encoding tag must fail");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("wasmcm_host_provider_attach_memory failed"),
        "diagnostic must name the attach export; got: {msg}"
    );
}
