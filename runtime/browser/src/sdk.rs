//! wasm-bindgen bindings to `@tegmentum/wasmos-browser`'s
//! `RuntimeGuestDriver` surface.
//!
//! Slice 3 (2026-09-27) grows this from a compile-only stub to a
//! typed extern block that names the real driver methods
//! (`bootRuntimeGuest`, `parseComponent`,
//! `instantiateWithImports`, `callExport`, `introspect`,
//! `provideprecompiledModule`, ...). The methods are still
//! declared — not invoked yet from `BrowserRuntime`'s
//! `Runtime` impl. Session 3's "first roundtrip" bodies plug
//! the extern methods into `compile_component` / `instantiate`
//! / one export call. The bindings match the TypeScript type
//! surface in `wit-js-bindgen/examples/wasmos-browser/src/
//! wasmcm-runtime-guest-loader.d.mts`.
//!
//! The extern block compiles ONLY on `wasm32` under the
//! `browser-sdk` feature; native `cargo check` never sees it.

#![allow(missing_docs)] // wasm-bindgen extern blocks don't accept rustdoc

use js_sys::{Promise, Uint8Array};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "@tegmentum/wasmos-browser")]
extern "C" {
    /// Slice 3 (2026-09-27) — top-level boot function. Returns a
    /// Promise<{ driver, transport, backend, ... }> object. The
    /// caller `await`s it (in Rust via `wasm-bindgen-futures`)
    /// then reads `.driver` off the result.
    #[wasm_bindgen(js_name = "bootRuntimeGuest", catch)]
    pub fn boot_runtime_guest(bytes: &Uint8Array) -> Result<Promise, JsValue>;

    /// The boot result — a JS object with `.driver`,
    /// `.transport`, `.backend`, `.jspi`. Structurally-typed via
    /// property getters below.
    #[wasm_bindgen(js_name = "Object")]
    pub type BootResult;

    /// Extract the `driver` field from a `bootRuntimeGuest`
    /// result.
    #[wasm_bindgen(method, getter, structural)]
    pub fn driver(this: &BootResult) -> JsDriver;

    /// The `RuntimeGuestDriver` object `bootRuntimeGuest`
    /// resolves with. Method bindings below name the surface
    /// Slice 3 wires. The JS side returns either sync or
    /// Promise-wrapped values depending on backend; the Rust
    /// bindings model the sync-mode signatures for simplicity
    /// and grow JSPI variants in a follow-on.
    #[wasm_bindgen(js_name = "Driver")]
    pub type JsDriver;

    /// Parse a component `.wasm` blob. Returns the component
    /// handle (opaque u32 slot minted by the runtime-guest).
    ///
    /// See `RuntimeGuestDriverBase.parseComponent` in the JS
    /// type definitions for the full contract.
    #[wasm_bindgen(method, catch, js_name = "parseComponent")]
    pub fn parse_component(
        this: &JsDriver,
        bytes: &Uint8Array,
    ) -> Result<u32, JsValue>;

    /// Instantiate a parsed component, wiring imports to host
    /// providers. The `imports` argument is a JS array of
    /// `RuntimeImportBinding` records. Returns the instance
    /// handle.
    #[wasm_bindgen(method, catch, js_name = "instantiateWithImports")]
    pub fn instantiate_with_imports(
        this: &JsDriver,
        component_handle: u32,
        imports: &JsValue,
    ) -> Result<u32, JsValue>;

    /// Invoke a component export by canonical name. `arg_frame`
    /// is the raw canonical-ABI-encoded argument bytes; the
    /// returned `Uint8Array` is the result frame (empty for
    /// void returns).
    #[wasm_bindgen(method, catch, js_name = "callExport")]
    pub fn call_export(
        this: &JsDriver,
        instance_handle: u32,
        name: &str,
        arg_frame: &Uint8Array,
    ) -> Result<Uint8Array, JsValue>;

    /// Introspect a parsed component and return its WIT
    /// manifest as a JS object.
    #[wasm_bindgen(method, catch, js_name = "introspect")]
    pub fn introspect(
        this: &JsDriver,
        instance_handle: u32,
    ) -> Result<JsValue, JsValue>;

    /// Task-92 decomposer flow — hand the runtime-guest a
    /// `(hash → host module handle)` pair so
    /// `HostEngineWasm::compile` short-circuits to a
    /// pre-registered `WebAssembly.Module` instead of asking
    /// the (potentially banned) `host-compile` primitive to
    /// compile fresh bytes.
    #[wasm_bindgen(method, catch, js_name = "provideprecompiledModule")]
    pub fn provide_precompiled_module(
        this: &JsDriver,
        hash: &Uint8Array,
        host_module_handle: u32,
    ) -> Result<(), JsValue>;
}

impl std::fmt::Debug for JsDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsDriver").finish_non_exhaustive()
    }
}

impl JsDriver {
    /// Skeleton constructor — returns a placeholder that the
    /// Slice-3 real-body implementation replaces with a driver
    /// obtained from an `await bootRuntimeGuest(bytes)` call.
    /// The skeleton value is never actually reached because the
    /// `Runtime` trait's gated methods return
    /// `CapabilityUnavailable` before touching the driver.
    pub(crate) fn skeleton() -> Self {
        JsValue::UNDEFINED.unchecked_into::<JsDriver>()
    }
}

// ----------------------------------------------------------------
// SharedDriver — Arc-cloneable, Send+Sync-asserting wrapper. Same
// browser-main-thread-singularity argument as BrowserRuntime's
// unsafe impls at lib.rs. Slice 3.5 (2026-09-27).
// ----------------------------------------------------------------

/// Reference-counted, Send+Sync-asserting share of a JsDriver.
/// Cloned into each `BrowserCompiledComponent` +
/// `BrowserInstance` so a compile → instantiate → call chain
/// keeps the driver alive without borrowing back from the
/// Runtime.
#[derive(Clone)]
pub struct SharedDriver(std::sync::Arc<JsDriver>);

impl SharedDriver {
    /// Wrap a `JsDriver` obtained from `boot_runtime_guest`.
    pub fn new(driver: JsDriver) -> Self {
        Self(std::sync::Arc::new(driver))
    }

    /// Borrow the underlying driver for a single method call.
    pub fn as_driver(&self) -> &JsDriver {
        &self.0
    }
}

impl std::fmt::Debug for SharedDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedDriver").finish_non_exhaustive()
    }
}

// SAFETY: same rationale as `BrowserRuntime`'s unsafe impls at
// runtime/browser/src/lib.rs — browser main thread is the only
// thread wasm-bindgen's type system ever addresses on wasm32.
#[allow(unsafe_code)]
unsafe impl Send for SharedDriver {}
#[allow(unsafe_code)]
unsafe impl Sync for SharedDriver {}
