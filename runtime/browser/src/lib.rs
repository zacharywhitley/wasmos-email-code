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
    RuntimeChannel, RuntimeConfig, RuntimeError, RuntimeMetadata, RuntimeResult, SharedMemory,
    SharedMemoryDescriptor,
};

#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
mod sdk;

/// Slice 3.7(c) (2026-09-27) — re-export `SharedDriver` so
/// consumers who want to wire host-import providers directly
/// can name the type without reaching into the private
/// module. Only available on wasm32+browser-sdk (matches the
/// underlying module).
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
pub use sdk::SharedDriver;

/// Slice 3.7 (2026-09-27) — scalar `Value` ↔ byte-frame codec.
/// Slice 3.9(a) (2026-09-27) grew a `GuestMemory` trait +
/// String/Bytes lowering. Compiled unconditionally so its
/// unit tests run on native via `cargo test -p
/// wasmos-runtime-browser` without needing wasm-pack.
mod codec;

/// Path B 3.9 Option 1 (2026-09-27) — Value ↔ ComponentValue
/// converter, bridging `wasmos_runtime_api::Value` (runtime-API
/// surface) with `wasmcm_canonical::ComponentValue` (canonical-
/// ABI machinery). Compiled unconditionally; runs on native.
mod value_convert;

/// Path B 3.9 Option 1 (2026-09-27) — parse the JS
/// `ComponentIntrospection` object into a Rust manifest via
/// `js_sys::Reflect`. Only wasm32+browser-sdk needs it.
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
mod manifest;

/// Path B 3.9 Option 1 piece 3 (2026-09-27) — minimal WIT
/// signature-string parser. Compiled unconditionally; runs
/// host-side tests without a wasm-bindgen dependency.
mod wit_sig;

// Slice 3.9(a) (2026-09-27) — implement the codec's
// `GuestMemory` trait for `SharedDriver`. `driver.alloc`
// requests dispatch scratch; `write_guest_bytes` copies into
// the guest's linear memory at the returned pointer.
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
impl codec::GuestMemory for sdk::SharedDriver {
    fn alloc(&self, size: u32, align: u32) -> Result<u32, String> {
        let ptr = self
            .as_driver()
            .alloc(size, align)
            .map_err(|e| format!("driver.alloc({size},{align}): {e:?}"))?;
        Ok(ptr)
    }
    fn write_bytes(&self, ptr: u32, bytes: &[u8]) {
        self.write_guest_bytes(ptr, bytes);
    }
    fn read_bytes(&self, ptr: u32, len: u32) -> Vec<u8> {
        self.read_guest_bytes(ptr, len)
    }
}

// Slice 3 (2026-09-27) — Slice-3 real-body sdk-mode helpers.
// Compiled ONLY on wasm32 under browser-sdk; native check
// paths skip it. Slice 3.5 wires these into the Runtime trait
// impl via `BrowserCompiledComponent` + `BrowserInstance`
// below.
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
mod sdk_mode {
    use bytes::Bytes;
    use js_sys::{Array, Uint8Array};
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

    use super::sdk::{BootResult, JsDriver, SharedDriver, boot_runtime_guest};

    /// Boot the runtime-guest and hand back the driver + its
    /// guest memory. Async because `bootRuntimeGuest` returns
    /// a Promise.
    ///
    /// Landmine-sweep 2026-09-27: forces `{jspi: false}` so the
    /// returned driver's method returns are sync `u32` /
    /// `Uint8Array` (matching our extern block's types). Under
    /// `{jspi: "auto"}` — the JS-side default on modern hosts —
    /// those methods would return `Promise<u32>` /
    /// `Promise<Uint8Array>`, and our sync extern would coerce
    /// the Promise to a numeric handle silently. Real async
    /// dispatch is a follow-on that adds JSPI-aware extern
    /// variants + async router bodies.
    pub(super) async fn boot_driver(bytes: Bytes) -> Result<SharedDriver, String> {
        let arr = Uint8Array::from(bytes.as_ref());
        let options = js_sys::Object::new();
        js_sys::Reflect::set(
            &options,
            &wasm_bindgen::JsValue::from_str("jspi"),
            &wasm_bindgen::JsValue::from_bool(false),
        )
        .map_err(|e| format!("boot: setting options.jspi=false: {e:?}"))?;
        let promise =
            boot_runtime_guest(&arr, options.as_ref()).map_err(|e| format!("boot: {e:?}"))?;
        let result = JsFuture::from(promise)
            .await
            .map_err(|e| format!("boot-await: {e:?}"))?;
        let boot: BootResult = result
            .dyn_into()
            .map_err(|_| "boot result is not an Object".to_string())?;
        Ok(SharedDriver::new(boot.driver(), boot.memory()))
    }

    /// Parse a component blob through the driver. Returns the
    /// component handle (opaque u32).
    pub(super) fn parse_component(driver: &JsDriver, bytes: Bytes) -> Result<u32, String> {
        let arr = Uint8Array::from(bytes.as_ref());
        driver
            .parse_component(&arr)
            .map_err(|e| format!("parseComponent: {e:?}"))
    }

    /// Instantiate a previously-parsed component with no
    /// imports. Slice-3 supports the WASI-free / import-free
    /// path.
    pub(super) fn instantiate_no_imports(
        driver: &JsDriver,
        component_handle: u32,
    ) -> Result<u32, String> {
        let empty_imports = Array::new();
        driver
            .instantiate_with_imports(component_handle, empty_imports.as_ref())
            .map_err(|e| format!("instantiateWithImports: {e:?}"))
    }

    /// Slice 3.7(c) (2026-09-27) — instantiate a component with
    /// pre-registered provider handles. Each handle in
    /// `provider_handles` corresponds to one imported
    /// interface, in the WIT-canonical import order the
    /// manifest surfaces. The handles are wrapped into the JS
    /// array `instantiateWithImports` expects.
    pub(super) fn instantiate_with_provider_handles(
        driver: &JsDriver,
        component_handle: u32,
        provider_handles: &[u32],
    ) -> Result<u32, String> {
        let arr = Array::new();
        for h in provider_handles {
            arr.push(&wasm_bindgen::JsValue::from_f64(f64::from(*h)));
        }
        driver
            .instantiate_with_imports(component_handle, arr.as_ref())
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

// Slice 3.5 (2026-09-27) — CompiledComponentImpl + InstanceImpl
// bridging. Compiled ONLY on wasm32 under browser-sdk.
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
mod bridge {
    use std::any::Any;

    use async_trait::async_trait;
    use wasmos_runtime_api::component::CompiledComponentImpl;
    use wasmos_runtime_api::runtime::InstanceImpl;
    use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};

    use super::codec;
    use super::manifest::ComponentManifest;
    use super::sdk::SharedDriver;
    use super::sdk_mode;
    use super::wit_sig;
    use std::sync::Mutex;

    /// A `CompiledComponent` returned by
    /// `BrowserRuntime::compile_component`. Carries the
    /// runtime-guest's `component_handle` back to `instantiate`.
    ///
    /// Slice 3.9 Option 1 (2026-09-27) grew a Mutex cache for
    /// `imported_instance_names` — populated lazily on the
    /// first instantiate call (which is when `driver.introspect`
    /// can be called; the JS API requires an instance handle).
    /// Before instantiate, the list is `None` and the accessor
    /// returns an empty Vec.
    #[derive(Debug)]
    pub(super) struct BrowserCompiledComponent {
        pub(super) name: String,
        pub(super) component_handle: u32,
        pub(super) driver: SharedDriver,
        pub(super) imported_instance_names: Mutex<Option<Vec<String>>>,
    }

    impl CompiledComponentImpl for BrowserCompiledComponent {
        fn name(&self) -> &str {
            &self.name
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn imported_instance_names(&self) -> Vec<String> {
            self.imported_instance_names
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_default()
        }
    }

    /// An `Instance` returned by `BrowserRuntime::instantiate`.
    /// Carries the `instance_handle` for follow-on
    /// `call_export` invocations.
    ///
    /// Slice 3.9 Option 1 (2026-09-27) grew a cached
    /// `ComponentManifest` populated at instantiate time via
    /// `driver.introspect`. Consumers can peek export
    /// signatures without a second FFI hop.
    pub(super) struct BrowserInstance {
        pub(super) name: String,
        pub(super) instance_handle: u32,
        pub(super) driver: SharedDriver,
        pub(super) manifest: Option<ComponentManifest>,
    }

    impl std::fmt::Debug for BrowserInstance {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("BrowserInstance")
                .field("name", &self.name)
                .field("instance_handle", &self.instance_handle)
                .field(
                    "manifest_exports",
                    &self.manifest.as_ref().map(|m| m.exports.len()).unwrap_or(0),
                )
                .finish_non_exhaustive()
        }
    }

    #[async_trait]
    impl InstanceImpl for BrowserInstance {
        fn name(&self) -> &str {
            &self.name
        }

        async fn call_wasi_command(&mut self) -> RuntimeResult<Result<(), ()>> {
            // wasi:cli/run's result is `result<_, _>` — the
            // guest signals success with a discriminant slot;
            // full canonical-ABI decoder is a follow-on. For
            // now treat any clean return as Ok(()) — trap
            // surfaces via the sdk_mode::call_export Err path.
            let arg_frame = codec::encode_value_frame_with_memory(&[], &self.driver)
                .map_err(RuntimeError::msg)?;
            let _ = sdk_mode::call_export(
                self.driver.as_driver(),
                self.instance_handle,
                "wasi:cli/run@0.2.0#run",
                arg_frame,
            )
            .map_err(RuntimeError::msg)?;
            Ok(Ok(()))
        }

        async fn call_export(&mut self, name: &str, args: &[Value]) -> RuntimeResult<Vec<Value>> {
            // Look up the WIT signature from the manifest once
            // — used on both encode + decode when parseable.
            let signature = self.manifest.as_ref().and_then(|m| {
                let entry = m.export(name)?;
                let parsed = wit_sig::parse(&entry.signature)?;
                if parsed.is_fully_known() {
                    Some(parsed)
                } else {
                    None
                }
            });
            // Encode: use typed encoder when we have a full
            // WIT signature, so all container shapes (Option,
            // Result, Variant, Enum, Tuple, Record) encode
            // canonical-ABI-correctly. Falls back to the
            // scalar+String+Bytes-only encoder without.
            let arg_frame = match &signature {
                Some(sig) => codec::encode_value_frame_typed(args, &sig.params, &self.driver)
                    .map_err(RuntimeError::msg)?,
                None => codec::encode_value_frame_with_memory(args, &self.driver)
                    .map_err(RuntimeError::msg)?,
            };
            let result_bytes = sdk_mode::call_export(
                self.driver.as_driver(),
                self.instance_handle,
                name,
                arg_frame,
            )
            .map_err(RuntimeError::msg)?;
            // Decode: use typed decoder when the signature has
            // a fully-known result type; otherwise fall back
            // to the untyped decoder (scalar-only).
            match signature.and_then(|s| s.result) {
                Some(result_ty) => {
                    codec::decode_value_frame_typed(&result_bytes, &[result_ty], &self.driver)
                        .map_err(RuntimeError::msg)
                }
                None => codec::decode_value_frame(&result_bytes).map_err(RuntimeError::msg),
            }
        }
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
    /// Slice 3.5 (2026-09-27) — populated by `try_new(...)` on
    /// wasm32+browser-sdk. `None` on the skeleton path
    /// (`new()`), which the trait's gated methods short-circuit
    /// with `CapabilityUnavailable` before touching it.
    #[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
    driver: Option<sdk::SharedDriver>,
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

    /// Skeleton constructor — the only constructor until
    /// Slice 3.5's `try_new(...)` wires the SDK path.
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
            driver: None,
        }
    }

    /// Slice 3.5 (2026-09-27) — fallible async constructor. Boots
    /// the JS-side runtime-guest driver from the given
    /// `runtime_guest_bytes` (the compiled `wasmcm_runtime_guest.wasm`
    /// core module) and caches the resulting driver. Adds
    /// `WASM_COMPONENT_MODEL` to the capability set.
    ///
    /// Only available on `wasm32-unknown-unknown` under the
    /// `browser-sdk` feature — the native rlib carries no driver
    /// path.
    #[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
    pub async fn try_new(runtime_guest_bytes: bytes::Bytes) -> RuntimeResult<Self> {
        let driver = sdk_mode::boot_driver(runtime_guest_bytes)
            .await
            .map_err(RuntimeError::msg)?;
        let mut caps = RuntimeCapabilities::new();
        caps.insert(WASMOS_ASYNC);
        caps.insert(WASM_COMPONENT_MODEL);
        Ok(Self {
            metadata: RuntimeMetadata {
                api_version: RuntimeApiVersion::new(1),
                implementation: Cow::Borrowed("browser"),
                implementation_version: Cow::Borrowed(env!("CARGO_PKG_VERSION")),
                channel: RuntimeChannel::Dev,
                capabilities: caps,
                adapter: Cow::Borrowed(concat!(
                    "wasmos-runtime-browser ",
                    env!("CARGO_PKG_VERSION"),
                )),
            },
            driver: Some(driver),
        })
    }

    /// Helper: build a `CapabilityUnavailable` error against the
    /// current metadata's capability set.
    fn unavailable(&self, required: CapabilityId) -> RuntimeError {
        RuntimeError::CapabilityUnavailable(CapabilityError::new(
            required,
            self.metadata.capabilities.iter().cloned().collect(),
        ))
    }

    /// Slice 3.7(c) (2026-09-27) — reach the underlying
    /// `SharedDriver` for direct wiring of host-import
    /// providers. Runs `f` on the driver if the runtime was
    /// booted via [`Self::try_new`]; returns `None` on the
    /// skeleton-only `new()` path.
    ///
    /// Consumers use this to call
    /// [`SharedDriver::install_import_provider_with_router`]
    /// BEFORE calling [`Runtime::instantiate`], so the guest's
    /// import bindings are wired at instantiate time.
    ///
    /// Only available on `wasm32-unknown-unknown` under the
    /// `browser-sdk` feature — the native rlib carries no
    /// driver.
    ///
    /// ```ignore
    /// let rt = BrowserRuntime::try_new(runtime_guest_bytes).await?;
    /// rt.with_driver(|d| {
    ///     let h = d.install_import_provider_with_router(
    ///         "my:iface/name",
    ///         3,
    ///         |func_idx, args| dispatch(func_idx, args),
    ///     )?;
    ///     // remember h for the next call; consumer wires
    ///     // instantiate_with_provider_handles through their
    ///     // own path — the trait's `instantiate` uses
    ///     // instantiate_no_imports.
    ///     Ok::<_, String>(h)
    /// });
    /// ```
    #[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
    #[must_use]
    pub fn with_driver<R>(&self, f: impl FnOnce(&sdk::SharedDriver) -> R) -> Option<R> {
        self.driver.as_ref().map(f)
    }
}

impl Default for BrowserRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Runtime for BrowserRuntime {
    fn create(_config: RuntimeConfig) -> RuntimeResult<Self> {
        // Browser's native construction is nullary — the skeleton
        // path has nothing to configure, and the SDK path (via
        // `wasm-bindgen` driver boot) requires a JS-side driver
        // handle not expressible on the portable `RuntimeConfig`.
        // Honor the trait shape so `SelectedRuntime::create(config)`
        // works uniformly across adapters; drop the config until a
        // workload demands a specific portable knob.
        Ok(Self::new())
    }

    fn metadata(&self) -> &RuntimeMetadata {
        &self.metadata
    }

    async fn compile_component(
        &self,
        source: ComponentSource,
        _options: CompileOptions,
    ) -> RuntimeResult<CompiledComponent> {
        // Slice 3.5 (2026-09-27) — real body when the driver has
        // been booted via `try_new(...)`; skeleton path returns
        // CapabilityUnavailable.
        #[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
        {
            let driver = self
                .driver
                .as_ref()
                .ok_or_else(|| self.unavailable(WASM_COMPONENT_MODEL))?;
            let (bytes, name) = match source {
                ComponentSource::Bytes { bytes, name } => {
                    (bytes, name.unwrap_or_else(|| "<unnamed>".to_string()))
                }
                ComponentSource::Path { .. } | ComponentSource::Precompiled { .. } => {
                    return Err(RuntimeError::msg(
                        "wasmos-runtime-browser: only ComponentSource::Bytes is \
                         supported in Slice 3.5; browser adapter cannot resolve \
                         host filesystem paths and precompiled bytes lack a \
                         wasmos-produced identity check",
                    ));
                }
            };
            let component_handle =
                sdk_mode::parse_component(driver.as_driver(), bytes).map_err(RuntimeError::msg)?;
            // Slice 3.9 Option 1: imported_instance_names starts
            // as None; instantiate() populates it lazily via
            // driver.introspect (which requires an instance
            // handle, not a component handle).
            let compiled = bridge::BrowserCompiledComponent {
                name,
                component_handle,
                driver: driver.clone(),
                imported_instance_names: std::sync::Mutex::new(None),
            };
            return Ok(CompiledComponent::from_impl(::std::sync::Arc::new(
                compiled,
            )));
        }
        #[cfg(not(all(target_arch = "wasm32", feature = "browser-sdk")))]
        {
            let _ = source;
            Err(self.unavailable(WASM_COMPONENT_MODEL))
        }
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
        component: &CompiledComponent,
        context: ExecutionContext,
    ) -> RuntimeResult<Instance> {
        // Landmine-sweep 2026-09-27: the Slice 3.7(c) auto-wire
        // path was reverted after audit — it had two silent-
        // wrong failure modes:
        //   1. `num_funcs=0` in registerHostProvider: any guest
        //      call trips an out-of-range funcIdx error. HostCall
        //      doesn't expose func_count, so we can't set
        //      num_funcs correctly.
        //   2. Provider handle ordering: instantiateWithImports
        //      expects handles in WIT-declared import order, but
        //      HostImports's iteration order isn't guaranteed to
        //      match. Silent-wrong provider binding.
        //
        // When host_imports is non-empty, return an explicit
        // error pointing at the manual wiring path
        // (`with_driver` + `install_import_provider_with_router`,
        // consumer builds the handles Vec in correct WIT order).
        // When the runtime-api grows `func_count` on HostCall +
        // a way to expose WIT import order, this path can
        // auto-wire safely.
        #[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
        {
            let driver = self
                .driver
                .as_ref()
                .ok_or_else(|| self.unavailable(WASM_COMPONENT_MODEL))?;
            let compiled = component
                .as_any()
                .downcast_ref::<bridge::BrowserCompiledComponent>()
                .ok_or_else(|| {
                    RuntimeError::msg(
                        "wasmos-runtime-browser: CompiledComponent was not \
                         produced by this adapter (as_any downcast failed)",
                    )
                })?;
            if !context.host_imports.is_empty() {
                return Err(RuntimeError::msg(
                    "wasmos-runtime-browser: ExecutionContext.host_imports \
                     auto-wiring is not yet supported. The trap-router \
                     path was reverted after audit — num_funcs cannot be \
                     inferred from HostCall today, and provider handle \
                     ordering isn't guaranteed to match the WIT-declared \
                     import order. Use `BrowserRuntime::with_driver` + \
                     `SharedDriver::install_import_provider_with_router` \
                     before calling instantiate, building the \
                     provider_handles Vec yourself in WIT import order. \
                     See docs/design/runtime-abstraction/state-of-path-b.md \
                     for the pattern.",
                ));
            }
            let instance_handle =
                sdk_mode::instantiate_no_imports(driver.as_driver(), compiled.component_handle)
                    .map_err(RuntimeError::msg)?;
            // Slice 3.9 Option 1: after instantiate, call
            // driver.introspect(instance_handle) to get the
            // component's WIT manifest. Best-effort — if the
            // FFI fails (older runtime-guest without the
            // introspect export), we log via the Err path but
            // still return the Instance. `imported_instance_
            // names` on CompiledComponent stays None in that
            // case.
            let manifest = driver
                .as_driver()
                .introspect(instance_handle)
                .ok()
                .and_then(|jv| manifest::parse_introspection(&jv).ok());
            if let Some(m) = &manifest {
                if let Ok(mut guard) = compiled.imported_instance_names.lock() {
                    *guard = Some(m.imported_instance_names());
                }
            }
            let instance = bridge::BrowserInstance {
                name: compiled.name.clone(),
                instance_handle,
                driver: driver.clone(),
                manifest,
            };
            return Ok(Instance::from_impl(::std::boxed::Box::new(instance)));
        }
        #[cfg(not(all(target_arch = "wasm32", feature = "browser-sdk")))]
        {
            let _ = component;
            Err(self.unavailable(WASM_COMPONENT_MODEL))
        }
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
