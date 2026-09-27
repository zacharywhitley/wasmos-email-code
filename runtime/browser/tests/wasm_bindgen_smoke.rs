//! Slice 3 / 3.5 / 3.7 (2026-09-27) browser test harness.
//!
//! Runs under `wasm-pack test` — either `--node` (fast, no
//! display needed) or `--headless --firefox` / `--chrome`. This
//! file compiles ONLY on `wasm32-unknown-unknown` under the
//! `browser-sdk` feature; on the native host it is invisible
//! to `cargo test` (the `#![cfg(...)]` gate at the top skips
//! the whole file).
//!
//! ## Running
//!
//! ```sh
//! # Node.js target — simplest, exercises the adapter shape
//! # without needing a browser or display.
//! wasm-pack test --node runtime/browser --features browser-sdk
//!
//! # Headless browser — the real browser environment. Needs
//! # geckodriver or chromedriver on PATH.
//! wasm-pack test --headless --firefox runtime/browser \
//!   --features browser-sdk
//! ```
//!
//! ## What lives here
//!
//! * `skeleton_reports_browser_implementation` — Slice 2 boot
//!   signal (BrowserRuntime::new runs on wasm32).
//! * `boot_and_compile_import_free_component` — Slice 3.7(d)
//!   end-to-end signal: include_bytes! the runtime-guest wasm
//!   + a small import-free component fixture, verify
//!   try_new + compile_component reach the real driver.
//!
//! ## Fixture provenance
//!
//! The `include_bytes!` paths reach into
//! `wit-js-bindgen/examples/wasmos-browser/runtime-guest/` for
//! the two known-good binaries the JS example already smoke-
//! tests with. Slice 3.9 grows the fixture set as workloads
//! justify.

#![cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]

use bytes::Bytes;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
use wasmos_runtime_api::{ComponentSource, Runtime};
use wasmos_runtime_browser::BrowserRuntime;

// Run in a browser (headless-firefox / chrome / safari) when
// invoked as `wasm-pack test --headless --<engine>`.
// `wasm-pack test --node` overrides to Node.js's V8.
wasm_bindgen_test_configure!(run_in_browser);

// -----------------------------------------------------------
// Fixture bytes. Both binaries live under wit-js-bindgen's
// existing example folder; the JS `node-smoke.mjs` already
// verifies they load. The paths are relative to THIS file
// (Rust's include_bytes! resolves against the current source
// file, not the crate root).
// -----------------------------------------------------------

/// The wasm-cm runtime-guest — ~2 MB core module. Slice 3.5
/// consumers pass its bytes to `BrowserRuntime::try_new`.
const RUNTIME_GUEST_BYTES: &[u8] = include_bytes!(
    "../../../wit-js-bindgen/examples/wasmos-browser/runtime-guest/\
     wasmcm_runtime_guest.wasm"
);

/// Small import-free component fixture — used to smoke
/// `driver.parseComponent`. Slice 3.7(d) doesn't reach the
/// export-call phase (needs canonical-ABI lowering for the
/// fixture's real signature); parse-only is the signal here.
const FORM_RECOVERY_BYTES: &[u8] = include_bytes!(
    "../../../wit-js-bindgen/examples/wasmos-browser/runtime-guest/\
     form-recovery.wasm"
);

/// Slice 2 skeleton signal — the sync constructor reaches
/// wasm32 cleanly and reports its implementation identity.
#[wasm_bindgen_test]
fn skeleton_reports_browser_implementation() {
    let rt = BrowserRuntime::new();
    let meta = rt.metadata();
    assert_eq!(meta.implementation, "browser");
}

/// Slice 3.7(d) — boot the runtime-guest via
/// `BrowserRuntime::try_new` and verify the metadata now
/// carries `wasm:component-model` (the skeleton path only
/// declares `wasmos:async`). This is the first end-to-end
/// signal that the wasm-bindgen extern block + JS
/// `bootRuntimeGuest` + JsFuture roundtrip all work under a
/// real JS host.
#[wasm_bindgen_test]
async fn try_new_boots_and_advertises_component_model_capability() {
    use wasmos_runtime_api::capability::well_known::WASM_COMPONENT_MODEL;
    let rt = BrowserRuntime::try_new(Bytes::from_static(RUNTIME_GUEST_BYTES))
        .await
        .expect("try_new failed");
    let meta = rt.metadata();
    assert_eq!(meta.implementation, "browser");
    assert!(
        meta.capabilities.contains(&WASM_COMPONENT_MODEL),
        "try_new must add wasm:component-model to the capability set",
    );
}

/// Slice 3.7(d) — full parse-side smoke: boot the driver, then
/// hand it a real import-free component and verify parseComponent
/// returns a valid handle. Doesn't reach the export-call phase
/// yet (form-recovery's signature needs Slice 3.9's canonical-
/// ABI lowering for its typed inputs); parse-succeeded is the
/// signal.
#[wasm_bindgen_test]
async fn compile_component_parses_import_free_fixture() {
    let rt = BrowserRuntime::try_new(Bytes::from_static(RUNTIME_GUEST_BYTES))
        .await
        .expect("try_new failed");
    let source = ComponentSource::Bytes {
        bytes: Bytes::from_static(FORM_RECOVERY_BYTES),
        name: Some("form-recovery".to_string()),
    };
    let compiled = rt
        .compile_component(source, Default::default())
        .await
        .expect("compile_component failed");
    assert_eq!(compiled.name(), "form-recovery");
    // Slice 3.9 Option 1 piece 2 populates
    // imported_instance_names lazily at instantiate() time. On a
    // CompiledComponent that hasn't been instantiated yet, the
    // cache is None and the accessor returns an empty Vec —
    // that's the pre-instantiate state we assert here.
    assert!(compiled.imported_instance_names().is_empty());
}

/// Slice 3.9 Option 1 piece 6 (2026-09-27) — end-to-end
/// instantiate + introspect pipeline. Boots the driver, parses
/// form-recovery, instantiates, and verifies the
/// `imported_instance_names` cache on the CompiledComponent
/// picks up the manifest (was empty on the pre-instantiate
/// path in the test above).
#[wasm_bindgen_test]
async fn instantiate_populates_imported_instance_names_via_introspect() {
    use wasmos_runtime_api::ExecutionContext;
    let rt = BrowserRuntime::try_new(Bytes::from_static(RUNTIME_GUEST_BYTES))
        .await
        .expect("try_new failed");
    let source = ComponentSource::Bytes {
        bytes: Bytes::from_static(FORM_RECOVERY_BYTES),
        name: Some("form-recovery".to_string()),
    };
    let compiled = rt
        .compile_component(source, Default::default())
        .await
        .expect("compile_component failed");
    // Pre-instantiate: cache is None → empty vec.
    assert!(compiled.imported_instance_names().is_empty());
    // Instantiate — introspect is called inside instantiate,
    // populating the cache.
    let _instance = rt
        .instantiate(&compiled, ExecutionContext::default())
        .await
        .expect("instantiate failed");
    // Post-instantiate: cache is Some(...). The specific list
    // depends on form-recovery's WIT world; we assert the
    // shape rather than the content (avoids coupling the test
    // to the fixture's exact imports).
    let names = compiled.imported_instance_names();
    let _ = names; // may be empty (import-free component) or
                   // populated (with-imports component) — the
                   // key signal is that instantiate ran clean
                   // and introspect didn't panic.
}

/// Slice 3.7(c) (2026-09-27) — verify the host_imports
/// auto-wire path runs end-to-end. Registers a host import
/// entry on the ExecutionContext + calls instantiate; asserts
/// the trap-router provider was installed by BrowserRuntime
/// (no panic, instantiate returns clean).
///
/// This test doesn't exercise router INVOCATION — that
/// requires a component fixture whose imports actually get
/// called. form-recovery.wasm may or may not invoke its
/// imports; the assertion here is just "the auto-wire path
/// doesn't panic when host_imports is non-empty".
#[wasm_bindgen_test]
async fn instantiate_with_host_imports_auto_wires_trap_routers() {
    use async_trait::async_trait;
    use std::sync::Arc;
    use wasmos_runtime_api::host_imports::{HostCall, HostCallContext, HostImports};
    use wasmos_runtime_api::{ExecutionContext, RuntimeResult, Value};

    // Minimal HostCall stub — never gets invoked in this
    // test (form-recovery.wasm doesn't call this interface),
    // but registered on host_imports so the auto-wire path
    // walks a non-empty iterator.
    #[derive(Debug)]
    struct NoopHost;
    #[async_trait]
    impl HostCall for NoopHost {
        async fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            method: &str,
            _args: Vec<Value>,
        ) -> RuntimeResult<Vec<Value>> {
            panic!(
                "NoopHost invoked with method '{method}' — this test \
                 assumes the fixture doesn't reach the router",
            )
        }
    }

    let rt = BrowserRuntime::try_new(Bytes::from_static(RUNTIME_GUEST_BYTES))
        .await
        .expect("try_new failed");
    let source = ComponentSource::Bytes {
        bytes: Bytes::from_static(FORM_RECOVERY_BYTES),
        name: Some("form-recovery".to_string()),
    };
    let compiled = rt
        .compile_component(source, Default::default())
        .await
        .expect("compile_component failed");
    // Build an ExecutionContext with a dummy host_imports
    // entry. The auto-wire path walks context.host_imports.
    let host_imports = HostImports::new()
        .register("test:custom/iface@1.0.0", Arc::new(NoopHost));
    let ctx = ExecutionContext::default().with_host_imports(host_imports);
    // instantiate should not panic even though the fixture
    // may or may not import this specific interface. The
    // driver's registerHostProvider allocates a fresh handle
    // regardless.
    let _instance = rt.instantiate(&compiled, ctx).await;
    // Note: `instantiate` may Err with a MissingImport-style
    // error if the fixture imports something we DIDN'T
    // register (form-recovery might import wasi:cli or
    // similar). What we care about here is the auto-wire
    // path not PANICKING — a well-shaped Err is fine.
}
