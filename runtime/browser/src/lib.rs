//! `wasmos-runtime-browser` — browser adapter for
//! [`wasmos_runtime_api::Runtime`].
//!
//! Second-adapter Path B arc (`docs/design/runtime-abstraction/
//! second-adapter-path-b-arc.md`) Path B. Composes:
//!
//! * `wasmcm-runtime-guest.wasm` — the CM-in-guest layer, loaded
//!   in-browser as ordinary core Wasm.
//! * `@tegmentum/wasmos-browser` — the JS driver that boots the
//!   runtime-guest via wit-js-bindgen's `--role runtime-guest`
//!   output and exposes `parseComponent` /
//!   `instantiateWithImports` / `callExport` / etc.
//! * `wasm-bindgen` — the Rust ↔ JS binding layer this adapter
//!   uses to reach the JS driver.
//!
//! ...into a `wasmos_runtime_api::Runtime` implementation whose
//! engine is the browser's own `WebAssembly.instantiate`. This is
//! WasmOS Runtime API Redesign proposal §25 Test E's browser
//! variant — the strongest falsification signal (JS-native
//! engine, non-Rust-shaped canonical-ABI implementation).
//!
//! # Landing sequence
//!
//! * **Session 1 (this landing) — skeleton.** `BrowserRuntime`
//!   struct + `Runtime` trait impl where every capability-gated
//!   method returns `RuntimeError::CapabilityUnavailable`. The
//!   `browser-sdk` feature is defined but does nothing until
//!   Session 3; the workspace `cargo check` path builds cleanly
//!   without wasm-bindgen.
//! * **Session 2 — reserved.** No planned scope.
//! * **Session 3 — `compile_component` + `instantiate`.** Wire
//!   `@tegmentum/wasmos-browser` via wasm-bindgen. First real
//!   in-browser roundtrip through `wasm-bindgen-test` +
//!   `wasm-pack test --headless --chrome`.
//! * **Session 4 — differential extension.** Add `browser` to
//!   `runtime/differential/tests/` — likely via a
//!   headless-browser CI harness (recon Q7).
//! * **Session 5 — selector integration.** Add a `browser`
//!   feature to `wasmos-runtime-select`; mutual-exclusion
//!   alternation extends to `wasmtime-lts` × `wasmtime-edge` ×
//!   `wamr-cm` × `browser` pairs.
//! * **Session 6 — cross-adapter smoke.** vela-wasm's own SDK
//!   smoke through this adapter (or another WASI-free consumer).
//!
//! # Architecture (Path B, per recon)
//!
//! ```text
//! wasmos-runtime-api::Runtime          ← this crate implements
//!             ↓ (translate Value ↔ JS canonical, via
//!                @tegmentum/wasmos-browser's byte-frame codec)
//! @tegmentum/wasmos-browser (JS)       ← wit-js-bindgen'd
//!             ↓
//! wasmcm-runtime-guest.wasm (CM-in-guest)
//!             ↓
//! browser WebAssembly.instantiate      ← the actual engine
//! ```
//!
//! Architecturally symmetric with `runtime/wamr-cm/` (Path A):
//! both wrap `wasmcm-runtime`, wamr-cm on WAMR-hosted core wasm,
//! Path B on browser-hosted core wasm.
//!
//! # `Send + Sync` on a `!Send` platform
//!
//! `wasmos_runtime_api::Runtime` requires `Send + Sync + 'static`.
//! `BrowserRuntime` holds `JsValue` (the wit-js-bindgen'd driver
//! handle) and per-instance state in `Rc<RefCell<...>>` — both
//! `!Send` in the wasm-bindgen type system.
//!
//! On `wasm32-unknown-unknown`, the browser main thread is the
//! ONLY thread wasm-bindgen ever addresses; there is no
//! cross-thread access path. The trait's `Send + Sync` bound is
//! satisfied via `unsafe impl` because the "cross-thread" panic
//! path is unreachable on this platform. See recon Q3.
//!
//! ```
//! use wasmos_runtime_browser::BrowserRuntime;
//! use wasmos_runtime_api::Runtime;
//!
//! let rt = BrowserRuntime::new();
//! assert_eq!(rt.metadata().implementation, "browser");
//! ```

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::borrow::Cow;

use async_trait::async_trait;

use wasmos_runtime_api::capability::well_known::{
    WASM_COMPONENT_MODEL, WASMOS_ASYNC, WASMOS_SHARED_MEMORY,
};
use wasmos_runtime_api::error::CapabilityError;
use wasmos_runtime_api::{
    CapabilityId, CompileOptions, CompiledComponent, CompiledModule, ComponentSource,
    ExecutionContext, Instance, ModuleInstance, Runtime, RuntimeApiVersion, RuntimeCapabilities,
    RuntimeChannel, RuntimeError, RuntimeMetadata, RuntimeResult, SharedMemory,
    SharedMemoryDescriptor,
};

#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
mod sdk;

// Slice 3 (2026-09-27) — Slice-3 real-body sdk-mode helpers.
// Compiled ONLY on wasm32 under browser-sdk; native check
// paths skip it. Not yet wired into BrowserRuntime's Runtime
// trait impl — those bridging pieces (CompiledComponent state
// carrying the component_handle, ExecutionContext →
// instantiateWithImports translation, canonical-ABI-encoded
// value framing for call_export) land in Slice 3.5. Helpers
// live here so both the wiring code and the wasm-bindgen-test
// smoke can drive them from a single seam.
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
#[allow(dead_code)] // wired in Slice 3.5
mod sdk_mode {
    use bytes::Bytes;
    use js_sys::{Array, Uint8Array};
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    use super::sdk::{boot_runtime_guest, BootResult, JsDriver};

    /// Boot the runtime-guest and hand back the driver. Async
    /// because `bootRuntimeGuest` returns a Promise.
    pub(super) async fn boot_driver(bytes: Bytes) -> Result<JsDriver, String> {
        let arr = Uint8Array::from(bytes.as_ref());
        let promise = boot_runtime_guest(&arr).map_err(|e| format!("boot: {e:?}"))?;
        let result =
            JsFuture::from(promise).await.map_err(|e| format!("boot-await: {e:?}"))?;
        let boot: BootResult = result.dyn_into().map_err(|_| {
            "boot result is not an Object".to_string()
        })?;
        Ok(boot.driver())
    }

    /// Parse a component blob through the driver. Returns the
    /// component handle (opaque u32).
    pub(super) fn parse_component(
        driver: &JsDriver,
        bytes: Bytes,
    ) -> Result<u32, String> {
        let arr = Uint8Array::from(bytes.as_ref());
        driver
            .parse_component(&arr)
            .map_err(|e| format!("parseComponent: {e:?}"))
    }

    /// Instantiate a previously-parsed component with no
    /// imports. Slice-3 supports the WASI-free / import-free
    /// path only; imports plumb in Slice 3.5+.
    pub(super) fn instantiate_no_imports(
        driver: &JsDriver,
        component_handle: u32,
    ) -> Result<u32, String> {
        let empty_imports = Array::new();
        driver
            .instantiate_with_imports(component_handle, empty_imports.as_ref())
            .map_err(|e| format!("instantiateWithImports: {e:?}"))
    }

    /// Call a component export. `arg_frame` is the canonical-
    /// ABI-encoded argument bytes; the return is the result
    /// frame (possibly empty). Sync-mode only for Slice 3.
    pub(super) fn call_export(
        driver: &JsDriver,
        instance_handle: u32,
        name: &str,
        arg_frame: Bytes,
    ) -> Result<Vec<u8>, String> {
        let arr = Uint8Array::from(arg_frame.as_ref());
        let result = driver
            .call_export(instance_handle, name, &arr)
            .map_err(|e| format!("callExport: {e:?}"))?;
        Ok(result.to_vec())
    }
}

/// The browser adapter's `Runtime` implementation.
///
/// **Session-1 skeleton.** Metadata is populated for diagnostics
/// (`implementation: "browser"`, `channel: Dev`, capability set =
/// only `wasmos:async`). Every capability-gated method returns
/// `RuntimeError::CapabilityUnavailable` naming the specific
/// capability that would need to light up.
///
/// Consumers construct via [`BrowserRuntime::new`]. Session 3
/// adds a `try_new()` fallible variant that initialises the
/// underlying `@tegmentum/wasmos-browser` driver via
/// `wasm-bindgen`.
#[derive(Debug)]
pub struct BrowserRuntime {
    metadata: RuntimeMetadata,
    #[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
    _driver: sdk::JsDriver,
}

// SAFETY: on `wasm32-unknown-unknown` the browser main thread is
// the only thread the wasm-bindgen type system ever addresses. The
// `Send + Sync` bounds are satisfied vacuously — there is no
// cross-thread access path that could witness a data race. See
// recon Q3 (docs/design/runtime-abstraction/
// second-adapter-path-b-recon.md) for the full rationale.
//
// These impls are ONLY compiled under the browser-sdk feature +
// wasm32 target; the native rlib build carries no JsValue-holding
// state and needs no unsafe impls.
// Slice 3 (2026-09-27): the workspace `-D unsafe-code` lint
// applies here — narrowly allow it for these two impls only.
// The safety rationale (browser main-thread singularity)
// is documented in the comment block above.
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
#[allow(unsafe_code)]
unsafe impl Send for BrowserRuntime {}
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
#[allow(unsafe_code)]
unsafe impl Sync for BrowserRuntime {}

impl BrowserRuntime {
    /// Construct a browser adapter instance.
    ///
    /// With the default features (no `browser-sdk`), returns a
    /// skeleton whose every capability-gated method returns
    /// [`RuntimeError::CapabilityUnavailable`].
    ///
    /// Session 3 adds a `try_new()` fallible variant that
    /// initialises the underlying `@tegmentum/wasmos-browser`
    /// driver via wasm-bindgen. Until then, this constructor
    /// works from any host — the skeleton has no browser
    /// dependency.
    pub fn new() -> Self {
        Self::new_skeleton()
    }

    /// Skeleton constructor — the only constructor until Session
    /// 3 wires the SDK path.
    fn new_skeleton() -> Self {
        let mut caps = RuntimeCapabilities::new();
        // Async satisfied at the trait boundary via
        // wasm-bindgen-futures (recon Q2). Declaring it up-front
        // lets consumers who require async accept this adapter at
        // construction time.
        caps.insert(WASMOS_ASYNC);
        Self {
            metadata: RuntimeMetadata {
                api_version: RuntimeApiVersion::new(1),
                implementation: Cow::Borrowed("browser"),
                implementation_version: Cow::Borrowed("0.0.0-skeleton"),
                channel: RuntimeChannel::Dev,
                capabilities: caps,
                adapter: Cow::Borrowed(concat!(
                    "wasmos-runtime-browser ",
                    env!("CARGO_PKG_VERSION"),
                )),
            },
            #[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
            _driver: sdk::JsDriver::skeleton(),
        }
    }

    /// Helper: build a `CapabilityUnavailable` error against the
    /// current metadata's capability set.
    fn unavailable(&self, required: CapabilityId) -> RuntimeError {
        RuntimeError::CapabilityUnavailable(CapabilityError::new(
            required,
            self.metadata.capabilities.iter().cloned().collect(),
        ))
    }
}

impl Default for BrowserRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Runtime for BrowserRuntime {
    fn metadata(&self) -> &RuntimeMetadata {
        &self.metadata
    }

    async fn compile_component(
        &self,
        _source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        // Session 3 wires @tegmentum/wasmos-browser's
        // `driver.parseComponent(bytes)` here.
        Err(self.unavailable(WASM_COMPONENT_MODEL))
    }

    async fn compile_module(
        &self,
        _source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledModule> {
        // Browser adapter is Component-Model-focused; the
        // core-Wasm-only path isn't a target (browsers have
        // `WebAssembly.compile` for that).
        Err(self.unavailable(CapabilityId::from("wasm:core-wasm")))
    }

    async fn instantiate(
        &self,
        _component: &CompiledComponent,
        _context: ExecutionContext,
    ) -> RuntimeResult<Instance> {
        // Session 3 wires `driver.instantiateWithImports(...)`.
        Err(self.unavailable(WASM_COMPONENT_MODEL))
    }

    async fn instantiate_module(
        &self,
        _module: &CompiledModule,
        _context: ExecutionContext,
    ) -> RuntimeResult<ModuleInstance> {
        Err(self.unavailable(CapabilityId::from("wasm:core-wasm")))
    }

    async fn create_shared_memory(
        &self,
        _descriptor: SharedMemoryDescriptor,
    ) -> RuntimeResult<SharedMemory> {
        Err(self.unavailable(WASMOS_SHARED_MEMORY))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_reports_browser() {
        let rt = BrowserRuntime::new();
        let meta = rt.metadata();
        assert_eq!(meta.implementation, "browser");
        assert_eq!(meta.channel, RuntimeChannel::Dev);
        // Skeleton — only async declared.
        assert!(meta.capabilities.contains(&WASMOS_ASYNC));
        assert!(!meta.capabilities.contains(&WASM_COMPONENT_MODEL));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn compile_component_reports_missing_cm() {
        let rt = BrowserRuntime::new();
        let err = rt
            .compile_component(
                ComponentSource::Bytes {
                    bytes: bytes::Bytes::from_static(b"\0asm\x01\0\0\0"),
                    name: None,
                },
                CompileOptions::default(),
            )
            .await
            .expect_err("skeleton returns CapabilityUnavailable");
        match err {
            RuntimeError::CapabilityUnavailable(cap_err) => {
                assert_eq!(cap_err.required, WASM_COMPONENT_MODEL);
            }
            other => panic!("expected CapabilityUnavailable, got {other:?}"),
        }
    }
}
