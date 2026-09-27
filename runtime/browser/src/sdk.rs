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

use js_sys::{Promise, Uint8Array, WebAssembly};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "@tegmentum/wasmos-browser")]
extern "C" {
    /// Slice 3 (2026-09-27) — top-level boot function. Returns a
    /// Promise<{ driver, transport, backend, ... }> object. The
    /// caller `await`s it (in Rust via `wasm-bindgen-futures`)
    /// then reads `.driver` off the result.
    ///
    /// Landmine-sweep 2026-09-27: two-argument variant so the
    /// Rust caller can pass an options bag. The wrapper in
    /// `sdk_mode::boot_driver` passes `{jspi: false}` to keep
    /// the driver in sync mode; JSPI-mode returns
    /// `Promise<u32>` / `Promise<Uint8Array>` from methods our
    /// extern binds as sync `u32` / `Uint8Array`, silently
    /// producing garbage handles. Node 26+ default and Chrome
    /// 137+ ship JSPI, so `{jspi: "auto"}` (the JS-side
    /// default) trips this on those hosts. Forcing sync is
    /// correct; adding JSPI-aware variants is a follow-on.
    #[wasm_bindgen(js_name = "bootRuntimeGuest", catch)]
    pub fn boot_runtime_guest(
        bytes: &Uint8Array,
        options: &JsValue,
    ) -> Result<Promise, JsValue>;

    /// The boot result — a JS object with `.driver`,
    /// `.transport`, `.backend`, `.jspi`. Structurally-typed via
    /// property getters below.
    #[wasm_bindgen(js_name = "Object")]
    pub type BootResult;

    /// Extract the `driver` field from a `bootRuntimeGuest`
    /// result.
    #[wasm_bindgen(method, getter, structural)]
    pub fn driver(this: &BootResult) -> JsDriver;

    /// Slice 3.9(a) (2026-09-27) — extract the raw
    /// `WebAssembly.Memory` from a `bootRuntimeGuest` result.
    /// Canonical-ABI lowering (String, Bytes, List, ...) needs
    /// direct access to the guest linear memory to write
    /// argument bytes at pointers returned by `driver.alloc`.
    #[wasm_bindgen(method, getter, structural)]
    pub fn memory(this: &BootResult) -> WebAssembly::Memory;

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

    /// Slice 3.9(a) (2026-09-27) — allocate `size` bytes of
    /// dispatch scratch. Returns 0 if the request exceeds the
    /// 64 KiB cap; the higher-level codec routes larger
    /// allocations through the exposed lifecycle later.
    /// `align` defaults to 1 in the JS binding when omitted.
    #[wasm_bindgen(method, catch, js_name = "alloc")]
    pub fn alloc(
        this: &JsDriver,
        size: u32,
        align: u32,
    ) -> Result<u32, JsValue>;

    /// Slice 3.9(a) — free a scratch buffer previously
    /// returned by `alloc`. Safe with ptr=0.
    #[wasm_bindgen(method, catch, js_name = "free")]
    pub fn free(this: &JsDriver, ptr: u32, size: u32) -> Result<(), JsValue>;

    /// Slice 3.7(c) (2026-09-27) — register a host provider
    /// for a WIT interface. `interface_name` is the canonical
    /// WIT name (e.g. `"wasi:clocks/wall-clock"`); `num_funcs`
    /// is the count of functions the interface declares.
    /// Returns an opaque provider handle used by
    /// `instantiateWithImports` + `registerRouter`.
    #[wasm_bindgen(method, catch, js_name = "registerHostProvider")]
    pub fn register_host_provider(
        this: &JsDriver,
        interface_name: &str,
        num_funcs: u32,
    ) -> Result<u32, JsValue>;

    /// Slice 3.7(c) — bind a dispatch callback to a provider
    /// handle. `callback` is a JS function
    /// `(funcIdx: u32, args: Uint8Array) -> Uint8Array`
    /// invoked on every host-call reaching this provider. The
    /// Rust caller passes a `Closure<dyn FnMut(u32, Uint8Array)
    /// -> Uint8Array>` cast to a JsValue.
    #[wasm_bindgen(method, catch, js_name = "registerRouter")]
    pub fn register_router(
        this: &JsDriver,
        provider_handle: u32,
        callback: &JsValue,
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

/// Reference-counted, Send+Sync-asserting share of a JsDriver
/// + its guest memory. Cloned into each
/// `BrowserCompiledComponent` + `BrowserInstance` so a compile
/// → instantiate → call chain keeps both alive without
/// borrowing back from the Runtime.
///
/// Slice 3.9(a) (2026-09-27) — grew to hold the
/// `WebAssembly.Memory` alongside the driver. Canonical-ABI
/// lowering writes argument bytes into that memory at pointers
/// returned by `driver.alloc`.
#[derive(Clone)]
pub struct SharedDriver {
    inner: std::sync::Arc<SharedDriverInner>,
}

struct SharedDriverInner {
    driver: JsDriver,
    memory: WebAssembly::Memory,
}

impl SharedDriver {
    /// Wrap a `JsDriver` + memory obtained from
    /// `boot_runtime_guest`.
    pub fn new(driver: JsDriver, memory: WebAssembly::Memory) -> Self {
        Self {
            inner: std::sync::Arc::new(SharedDriverInner { driver, memory }),
        }
    }

    /// Borrow the underlying driver for a single method call.
    pub fn as_driver(&self) -> &JsDriver {
        &self.inner.driver
    }

    /// Borrow the guest's linear memory. Callers use this with
    /// `js_sys::Uint8Array::new(memory.buffer(), ptr, len)` to
    /// write / read guest memory at a specific offset.
    pub fn memory(&self) -> &WebAssembly::Memory {
        &self.inner.memory
    }

    /// Slice 3.9(a) — write `bytes` into guest memory at
    /// `ptr`. Caller must ensure `ptr + bytes.len()` is within
    /// a region previously reserved via `driver.alloc` or an
    /// equivalent guest-side allocation.
    pub fn write_guest_bytes(&self, ptr: u32, bytes: &[u8]) {
        let buffer = self.inner.memory.buffer();
        let view = js_sys::Uint8Array::new(&buffer);
        // Uint8Array.set(source, targetStart) is the JS bulk
        // copy. On wasm-bindgen the equivalent is copy_from
        // with a target offset (via subarray).
        let target = view.subarray(ptr, ptr + bytes.len() as u32);
        target.copy_from(bytes);
    }

    /// Path B 3.9 Option 1 piece 4 (2026-09-27) — read `len`
    /// bytes from guest memory at `ptr`. Used by the typed
    /// decoder to recover String / Bytes values from
    /// (ptr, len) slot pairs in a call_export result frame.
    pub fn read_guest_bytes(&self, ptr: u32, len: u32) -> Vec<u8> {
        let buffer = self.inner.memory.buffer();
        let view = js_sys::Uint8Array::new(&buffer);
        let subview = view.subarray(ptr, ptr + len);
        let mut out = vec![0u8; len as usize];
        subview.copy_to(&mut out);
        out
    }

    /// Slice 3.7(c) (2026-09-27) — install a host-provider
    /// binding for a WIT import with a TRAP router. Registers
    /// the provider + installs a router that returns an empty
    /// byte-frame + logs a `console.warn` diagnostic on
    /// invocation. Guests that don't call any imported
    /// function run cleanly; guests that DO invoke them get
    /// a well-shaped empty result frame (probably tripping
    /// a shape mismatch, but no crash on the router side).
    ///
    /// For components that ACTUALLY exercise imports, use
    /// [`Self::install_import_provider_with_router`] with a
    /// Rust closure that produces the real byte-frame result.
    ///
    /// Returns the provider handle for use in
    /// `instantiate_with_imports`.
    pub fn install_import_provider(
        &self,
        interface_name: &str,
        num_funcs: u32,
    ) -> Result<u32, String> {
        let iface = interface_name.to_string();
        self.install_import_provider_with_router(
            interface_name,
            num_funcs,
            move |func_idx, _args| {
                web_sys_console_warn(&format!(
                    "wasmos-runtime-browser: guest invoked import \
                     '{iface}' funcIdx={func_idx}, but no real router \
                     is wired for it yet (Slice 3.7(c) trap-scaffold). \
                     Returning empty frame — guest may trap on the \
                     shape mismatch.",
                ));
                Vec::new()
            },
        )
    }

    /// Slice 3.7(c) full-router form (2026-09-27) — install a
    /// host-provider with a REAL router body. `router` is a
    /// Rust `FnMut(func_idx, &[u8]) -> Vec<u8>` that produces
    /// the raw byte-frame result the guest sees when it
    /// invokes function `func_idx` on this provider.
    ///
    /// The router owns any state it needs (e.g. a
    /// `HashMap<u32, HostCall>` to dispatch by func_idx).
    /// Because it runs synchronously inside the JS callback
    /// path, an async operation must be resolved before the
    /// return — spawn a task via wasm_bindgen_futures and
    /// join it via a Promise on the JS side if needed
    /// (JSPI-aware routers can return Uint8Array | Promise
    /// but the sync form here always returns Uint8Array).
    ///
    /// The wasm-bindgen `Closure` is leaked (`.forget()`) to
    /// keep it alive for the driver's lifetime — matches the
    /// standard wasm-bindgen "closure outlives all JS
    /// references" pattern. If the router needs deterministic
    /// teardown, keep a `Closure` handle at the consumer and
    /// drop it explicitly instead of leaking.
    pub fn install_import_provider_with_router<F>(
        &self,
        interface_name: &str,
        num_funcs: u32,
        mut router: F,
    ) -> Result<u32, String>
    where
        F: FnMut(u32, &[u8]) -> Vec<u8> + 'static,
    {
        let handle = self
            .as_driver()
            .register_host_provider(interface_name, num_funcs)
            .map_err(|e| {
                format!("registerHostProvider({interface_name},{num_funcs}): {e:?}")
            })?;
        // Wrap the Rust closure in a wasm-bindgen Closure
        // that converts the JS Uint8Array args to a Rust
        // slice + converts the Vec<u8> return back to a
        // fresh Uint8Array.
        let closure = wasm_bindgen::closure::Closure::wrap(
            Box::new(move |func_idx: u32, args: js_sys::Uint8Array| -> js_sys::Uint8Array {
                let mut args_bytes = vec![0u8; args.length() as usize];
                args.copy_to(&mut args_bytes);
                let result = router(func_idx, &args_bytes);
                let out = js_sys::Uint8Array::new_with_length(result.len() as u32);
                out.copy_from(&result);
                out
            })
                as Box<dyn FnMut(u32, js_sys::Uint8Array) -> js_sys::Uint8Array>,
        );
        self.as_driver()
            .register_router(handle, closure.as_ref().unchecked_ref())
            .map_err(|e| format!("registerRouter({handle}): {e:?}"))?;
        closure.forget();
        Ok(handle)
    }
}

/// Slice 3.7(c) — wrapper around `console.warn` for diagnostic
/// output from the trap-router. Uses `js_sys::eval` to reach
/// `console.warn` without pulling in `web-sys` (which the crate
/// intentionally avoids).
fn web_sys_console_warn(msg: &str) {
    // js_sys doesn't expose console.warn directly; emit via
    // `Function::new_with_args + JsValue::from_str` for a
    // minimal wrapper. Best-effort — a failure here shouldn't
    // trap the caller.
    let _ = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("console"))
        .and_then(|console| {
            js_sys::Reflect::get(&console, &JsValue::from_str("warn"))
                .and_then(|warn_fn| {
                    let f: js_sys::Function = warn_fn.unchecked_into();
                    f.call1(&console, &JsValue::from_str(msg))
                })
        });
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
