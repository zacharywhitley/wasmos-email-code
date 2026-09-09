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

use std::sync::Arc;

use wasmcm_cm_host::cm_hosted_linker::ProviderCallback;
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
        eprintln!(
            "skipping: runtime-guest.wasm not present at {}",
            path.display()
        );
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
        h,
        /*memory_handle=*/ 0x0000_0000_0000_0001,
        /*realloc_handle=*/ 0x0000_0000_0000_0002,
        /*string_encoding_tag=*/ 0, // utf-8
    )
    .expect("attach must succeed on a valid handle + valid encoding tag");
}

#[test]
#[ignore = "requires wasmcm_runtime_guest.wasm; run `just build-runtime-guest` first"]
fn register_provider_callback_stores_closure_in_shared_registry() {
    // F.6e step 2 — RuntimeGuest::register_provider_callback
    // stores the closure in the CmHostedLinker's shared
    // CallbackRegistry. The `__callbacks()` accessor exposes the
    // registry for observation without needing to trigger a
    // runtime-guest export call.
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

    let h = rt
        .register_host_provider("wasmos:host/grants-introspect@0.1.0", 2)
        .expect("register provider");

    // Register two callbacks: func_idx 0 for `list-grants`, 1 for
    // `has-grant`. Sentinel body values so we can distinguish.
    let list_grants: ProviderCallback = Arc::new(|_args| Ok(vec![0xAA]));
    let has_grant: ProviderCallback = Arc::new(|_args| Ok(vec![0xBB]));
    rt.register_provider_callback(h, 0, list_grants)
        .expect("register 0");
    rt.register_provider_callback(h, 1, has_grant)
        .expect("register 1");

    let callbacks = rt.__callbacks();
    assert_eq!(callbacks.len(), 2);
    let cb0 = callbacks.lookup(h, 0).expect("must find");
    assert_eq!(cb0(&[]).unwrap(), vec![0xAA]);
    let cb1 = callbacks.lookup(h, 1).expect("must find");
    assert_eq!(cb1(&[]).unwrap(), vec![0xBB]);
    // Miss on wrong pair.
    assert!(callbacks.lookup(h, 2).is_none());
    assert!(callbacks.lookup(h + 100, 0).is_none());
}

/// ADR-0026 §F.6e step 4a (2026-08-12) — smoke test the two new
/// core-export handle sourcing wrappers on `RuntimeGuest`. Uses a
/// hand-rolled minimal component whose main core module exports
/// `memory` and `cabi_realloc`; instantiates it through the
/// runtime-guest and asserts both accessors return a non-zero
/// `u64` handle. Companion `_negative` case asserts an unknown
/// export name surfaces the diagnostic err-tag rather than
/// silently returning zero.
///
/// This is the prerequisite plumbing for wiring a memory-mode
/// host provider whose `attach_host_provider_memory` call now
/// has real workload handles to consume — the wire the test
/// asserts is the u64 shape that pre-existing export accepts.
#[test]
#[ignore = "requires wasmcm_runtime_guest.wasm; run `just build-runtime-guest` first"]
fn get_instance_core_export_handles_return_non_zero_on_named_exports() {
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

    // Minimal component: one core module exporting `memory` and a
    // `cabi_realloc`-shaped func (`(func (param i32 i32 i32 i32)
    // (result i32))`). No canonical opts, no imports — just enough
    // for the runtime-guest to instantiate an Engine core instance
    // whose exports the two new accessors can walk.
    let wat = r#"
(component
  (core module $M
    (memory (export "memory") 1)
    (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
      i32.const 0
    )
  )
  (core instance (instantiate $M))
)
"#;
    let component_bytes = wat::parse_str(wat).expect("wat parse");
    let component_handle = rt
        .parse_component(&component_bytes)
        .expect("parse minimal component");
    let instance_handle = rt
        .instantiate_component(component_handle)
        .expect("instantiate minimal component");

    let mem_raw = rt
        .get_instance_memory_handle(instance_handle, "memory")
        .expect("memory export sourceable");
    assert!(
        mem_raw != 0,
        "memory handle raw u64 must be non-zero on a real memory export; got {mem_raw:#x}"
    );

    let realloc_raw = rt
        .get_instance_export_func_handle(instance_handle, "cabi_realloc")
        .expect("cabi_realloc export sourceable");
    assert!(
        realloc_raw != 0,
        "func handle raw u64 must be non-zero on a real func export; got {realloc_raw:#x}"
    );

    // Negative case: a name no core instance exports must surface
    // as a diagnostic error, NOT a silent zero. This protects the
    // downstream `attach_host_provider_memory` call from getting
    // wired against a stub handle that would then trap on first
    // dispatch.
    let missing = rt.get_instance_memory_handle(instance_handle, "no-such-memory");
    let err = missing.expect_err("unknown export must surface an error");
    let s = format!("{err:?}");
    assert!(
        s.contains("wasmcm_instance_get_memory_handle failed"),
        "diagnostic must name the failing export; got: {s}"
    );

    // Stale instance handle likewise surfaces as an error rather
    // than a silent zero.
    let stale = rt.get_instance_export_func_handle(9999, "cabi_realloc");
    let err = stale.expect_err("stale instance handle must surface an error");
    let s = format!("{err:?}");
    assert!(
        s.contains("wasmcm_instance_get_export_func_handle failed"),
        "diagnostic must name the failing export; got: {s}"
    );
}

#[test]
#[ignore = "requires wasmcm_runtime_guest.wasm; run `just build-runtime-guest` first"]
fn attach_host_provider_memory_rejects_invalid_string_encoding_tag() {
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
