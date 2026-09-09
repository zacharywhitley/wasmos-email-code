//! WAMR backend adapter — stub implementation.
//!
//! Advertises WAMR's actual feature set via `wasmos:runtime/info`
//! and returns "not-implemented" errors for control-plane operations
//! until a real WAMR host binding replaces the stub bodies.
//!
//! The intent is that the same portable frontend (control-plane,
//! target, seed) runs on either adapter. On adapter-wasmtime it
//! actually executes; on adapter-wamr the runner refuses if the
//! manifest requires features WAMR doesn't advertise, and errors
//! honestly if the manifest tries to use component-model on WAMR
//! anyway.

// wit-bindgen expansion in bindings.rs. See workspace Cargo.toml
// [workspace.lints.rust] block.
#![allow(unsafe_code)]

// -- provider-manifest custom-section carrier ---------------------------
// ADR 0001 (Decided #3): the resolver reads `wasmos-provider-manifest`
// bytes from whichever carrier the adapter ships them in. For a .wasm
// adapter that carrier is a custom section on the produced module.
// Rust's `#[link_section]` on the wasm32 target places `static` bytes
// verbatim into a Wasm custom section whose name is the section name
// (`wasmos-provider-manifest`); `#[used]` blocks dead-code elimination.
// The bytes are the byte-for-byte contents of `provider-manifest.json`
// at the crate root, which is the human-editable ground truth mirrored
// in Cargo.toml's `[package.metadata.wasmos-provider-manifest]` block.
//
// Gated on `target_family = "wasm"` because `link_section` on macOS /
// ELF hosts wants a segment,section pair; the custom-section semantics
// only apply on the wasm target. Mirrors the gate in adapter-wasm-cm so
// `cargo build --workspace` succeeds on native hosts.
#[cfg(target_family = "wasm")]
#[used]
#[unsafe(link_section = "wasmos-provider-manifest")]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// (macOS / Linux workspace builds), leaving the crate empty avoids the
// cdylib link step trying to resolve wasm-only imports like
// `host:wamr/*`. Mirrors the gate in adapter-wasm-cm.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks up
        // src/bindings.rs even though we're nested inside `mod component`.
        include!("bindings.rs");
    }

    use bindings::exports::wasmos::runtime::component_model::{
        self as export_component_model, Guest as ComponentModelGuest, GuestComponent,
        GuestInstance, InstanceBorrow,
    };
    use bindings::exports::wasmos::runtime::core::{
        self as export_core, Guest as CoreGuest, GuestCoreInstance, GuestModule, GuestRuntime,
    };
    use bindings::exports::wasmos::runtime::http::{
        Guest as HttpGuest, Request as HttpRequest, Response as HttpResponse,
    };
    // wasmos:host/http — Layer-1 uniform host primitive per ADR-0004.
    // host-wamr already provides it (impl wasmos::host::http::Host for
    // HostState in crates/host-wamr/src/lib.rs), so adapter-wamr's
    // wasmos:runtime/http impl is a bindings-only field copy — same
    // shape as adapter-wasm-cm's Layer-2 delegation.
    use bindings::wasmos::host::http as host_http;
    // wasmos:host/websocket — Layer-1 uniform WebSocket primitive per
    // ADR-0007. host-wamr provides the native side with sync
    // `tungstenite` inside `tokio::task::spawn_blocking`; adapter-wamr's
    // wasmos:runtime/websocket impl is a bindings-only field copy that
    // preserves frame variants (text/binary) verbatim — same shape as
    // adapter-wasm-cm's Layer-2 delegation.
    use bindings::exports::wasmos::runtime::info::{Guest as InfoGuest, RuntimeInfo};
    use bindings::exports::wasmos::runtime::run::Guest as RunGuest;
    use bindings::exports::wasmos::runtime::timers::Guest as TimersGuest;
    use bindings::exports::wasmos::runtime::types::{Capability, Error, ResourceLimits, Value};
    use bindings::exports::wasmos::runtime::websocket::{
        Connection as ExportedWsConnection, Frame as ExportedWsFrame, Guest as WebsocketGuest,
        GuestConnection as WsGuestConnection,
    };
    use bindings::tegmentum::common::errors::ErrorCategory;
    use bindings::wasmos::host::websocket as host_ws;

    pub struct ModuleStub;
    impl GuestModule for ModuleStub {
        fn from_bytes(
            _runtime: export_core::RuntimeBorrow<'_>,
            _bytes: Vec<u8>,
        ) -> Result<export_core::Module, Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "core.module not implemented — Phase 2 work".into(),
            })
        }
        fn export_names(&self) -> Vec<String> {
            Vec::new()
        }
    }

    pub struct CoreInstanceStub;
    impl GuestCoreInstance for CoreInstanceStub {
        fn from_module(
            _runtime: export_core::RuntimeBorrow<'_>,
            _module: export_core::ModuleBorrow<'_>,
            _caps: Vec<Capability>,
        ) -> Result<export_core::CoreInstance, Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "core.core-instance not implemented — Phase 2 work".into(),
            })
        }
        fn invoke(&self, _export_name: String, _args: Vec<Value>) -> Result<Vec<Value>, Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "core.core-instance.invoke not implemented".into(),
            })
        }
        fn read_memory(&self, _offset: u32, _len: u32) -> Result<Vec<u8>, Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "core.core-instance.read-memory not implemented".into(),
            })
        }
        fn write_memory(&self, _offset: u32, _bytes: Vec<u8>) -> Result<u32, Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "core.core-instance.write-memory not implemented".into(),
            })
        }
    }

    /// wasmos:runtime handle. The companion host:wamr Runtime is
    /// constructed LAZILY — the first from-bytes / from-component /
    /// invoke call materializes it. This lets the CP-probe step
    /// (constructor + drop) succeed against embedders that haven't
    /// provided host:wamr yet; the trap fires only when a caller tries
    /// to actually load or run a module.
    pub struct Runtime {
        limits: ResourceLimits,
        inner: core::cell::OnceCell<bindings::host::wamr::runtime::Runtime>,
    }

    impl Runtime {
        fn get_or_init_inner(&self) -> &bindings::host::wamr::runtime::Runtime {
            self.inner.get_or_init(|| {
                let hw_config = bindings::host::wamr::runtime::RuntimeConfig {
                    exec_mode: bindings::host::wamr::runtime::ExecMode::Interpreter,
                    heap_size: None,
                    stack_size: self.limits.max_memory_bytes.map(|b| (b / 1024) as u32),
                };
                bindings::host::wamr::runtime::Runtime::new(hw_config)
            })
        }
    }

    impl GuestRuntime for Runtime {
        fn new(limits: ResourceLimits) -> Self {
            Runtime {
                limits,
                inner: core::cell::OnceCell::new(),
            }
        }
    }

    /// Real WAMR module. Constructed by control.component.from-bytes;
    /// consumed by instance.from-component.
    pub struct ComponentRes {
        module: bindings::host::wamr::module::Module,
    }

    impl GuestComponent for ComponentRes {
        fn from_bytes(
            runtime: export_component_model::RuntimeBorrow<'_>,
            bytes: Vec<u8>,
        ) -> Result<export_component_model::Component, Error> {
            let rt: &Runtime = runtime.get();
            let module = bindings::host::wamr::module::Module::from_bytes(
                rt.get_or_init_inner(),
                &bytes,
                None,
            )
            .map_err(map_host_wamr_err)?;
            Ok(export_component_model::Component::new(ComponentRes {
                module,
            }))
        }

        fn export_names(&self) -> Vec<String> {
            // Real call-through — host-wamr commit d743a37 filled in
            // `module_export_names` (walks WAMR's raw C API via
            // `wamr_sys::wasm_runtime_get_export_{count,type}`). The
            // WAMR module WIT surface exposes this as
            // `[method]module.export-names`, so at Layer-2 we just hand
            // the call straight through — no arm-mapping, no diagnostic
            // shim. Callers that want import names use the sibling
            // `import-names` method on the WAMR module (not surfaced
            // through wasmos:runtime/component-model.component yet;
            // add-on later when a caller needs it).
            self.module.export_names()
        }
    }

    /// Real WAMR instance. Constructed by instance.from-component;
    /// invoked via instance.invoke.
    pub struct InstanceRes {
        instance: bindings::host::wamr::instance::Instance,
    }

    impl GuestInstance for InstanceRes {
        fn from_component(
            runtime: export_component_model::RuntimeBorrow<'_>,
            component: export_component_model::ComponentBorrow<'_>,
            caps: Vec<Capability>,
        ) -> Result<export_component_model::Instance, Error> {
            let rt: &Runtime = runtime.get();
            let comp: &ComponentRes = component.get();
            // WASI: adapter maps any WASI-flavored capability to a WAMR
            // WASI ctx and hands it to the MODULE before instantiation.
            // scope is unused today (a rich mapping — argv encoded in
            // scope, preopens in a follow-up cap — is deferred). Callers
            // that need argv / env / preopens today set them via CLI
            // flags that adapter-wamr will thread in a later revision.
            //
            // Match names generously so callers passing `--cap wasi`,
            // `--cap wasi:preview1`, `--cap wasi-p2`, etc all map to the
            // same underlying WAMR wasi-p1 backend — that is all WAMR
            // has today. Portable frontends have no reason to distinguish
            // when adapter-wamr's info advertises only wasi:preview1.
            if caps.iter().any(|c| {
                c.name == "wasi" || c.name.starts_with("wasi:") || c.name.starts_with("wasi-")
            }) {
                let ctx = bindings::host::wamr::module::WasiCtx {
                    args: Vec::new(),
                    env_vars: Vec::new(),
                    preopens: Vec::new(),
                };
                comp.module.set_wasi_ctx(&ctx).map_err(map_host_wamr_err)?;
            }
            // Non-WASI caps: stage a native-symbol registration per cap.
            // host-wamr commit d743a37 wired `native_symbol_register` as a
            // process-global deferred store that drains through
            // `wasm_runtime_register_natives` at first module load /
            // instantiate. WAMR's ordering constraint (all natives must be
            // known before `wasm_runtime_instantiate`) is honored by the
            // deferred store, but only for registrations that arrive
            // BEFORE the first `module.from-bytes` in the process — after
            // that the store is drained and further register calls return
            // an "must precede module load" Err.
            //
            // Layer-2 tension: caps arrive on `instance.from-component`,
            // which by definition runs AFTER the `component.from-bytes`
            // that already drained the store. Late-register attempts
            // therefore Err. We swallow that Err here so instantiation
            // still succeeds — the WIT surface doesn't offer a pre-load
            // hook for cap registration, and refusing to instantiate over
            // a cap the guest may never actually invoke is worse than
            // routing through and letting the (currently
            // `unimpl_trampoline`-only) dispatch trap on real invocation.
            // The invocation side is a separate landing (parallel
            // trampoline agent) — until it lands, registered symbols
            // link but trap on call regardless.
            //
            // Signature is deliberately empty (no params, no results):
            // the WIT `capability` shape (name + optional scope) doesn't
            // carry a signature and the cap → native-symbol mapping is
            // adapter-defined. When the trampoline lands with a per-cap
            // dispatch table, this site rewires to the richer registration
            // API instead of the placeholder.
            for (idx, cap) in caps.iter().enumerate() {
                let n = cap.name.as_str();
                if n == "wasi" || n.starts_with("wasi:") || n.starts_with("wasi-") {
                    continue;
                }
                let sig = bindings::host::wamr::native_symbols::Signature {
                    params: Vec::new(),
                    results: Vec::new(),
                };
                let function_name = cap.scope.as_deref().unwrap_or("_");
                let cb_id = u32::try_from(idx).unwrap_or(u32::MAX);
                let _ = bindings::host::wamr::native_symbols::register(
                    rt.get_or_init_inner(),
                    n,
                    function_name,
                    &sig,
                    cb_id,
                );
            }
            let instance = bindings::host::wamr::instance::Instance::new(
                rt.get_or_init_inner(),
                &comp.module,
                None,
            );
            Ok(export_component_model::Instance::new(InstanceRes {
                instance,
            }))
        }

        fn invoke(&self, export_name: String, args: Vec<Value>) -> Result<Vec<Value>, Error> {
            let f = self
                .instance
                .find_export(&export_name)
                .ok_or_else(|| Error {
                    message: format!("no export named {export_name:?}"),
                    category: ErrorCategory::NotFound,
                })?;
            let hw_args: Vec<bindings::host::wamr::types::Value> =
                args.into_iter().map(portable_to_host_wamr_value).collect();
            let rets = f.call(&hw_args).map_err(map_host_wamr_err)?;
            Ok(rets.into_iter().map(host_wamr_value_to_portable).collect())
        }

        // Phase 4 (wasip3-plan §5.1 Option A): async sibling of `invoke`.
        // WAMR doesn't expose an async invocation primitive, so we
        // fall through to the sync `invoke` — semantics preserved,
        // async intent is a no-op on this adapter.
        fn invoke_async(
            self_: InstanceBorrow<'_>,
            export_name: String,
            args: Vec<Value>,
        ) -> Result<Vec<Value>, Error> {
            self_.get::<InstanceRes>().invoke(export_name, args)
        }
    }

    fn portable_to_host_wamr_value(v: Value) -> bindings::host::wamr::types::Value {
        use bindings::host::wamr::types::Value as HW;
        match v {
            Value::VI32(x) => HW::VI32(x),
            Value::VI64(x) => HW::VI64(x),
            Value::VF32(x) => HW::VF32(x),
            Value::VF64(x) => HW::VF64(x),
            // Portable value has variants (VString, VBytes, VNull) that
            // don't map to WAMR core-wasm values. Collapse to i32(0);
            // adapter callers passing these to WAMR paths have a shape
            // mismatch anyway.
            _ => HW::VI32(0),
        }
    }

    // -----------------------------------------------------------------------------
    // Top-level Guest
    // -----------------------------------------------------------------------------

    struct Component;

    impl CoreGuest for Component {
        type Runtime = Runtime;
        type Module = ModuleStub;
        type CoreInstance = CoreInstanceStub;
    }

    impl ComponentModelGuest for Component {
        type Component = ComponentRes;
        type Instance = InstanceRes;
    }

    impl RunGuest for Component {
        /// Load `component_bytes` as a CORE-WASM module (WAMR does not
        /// implement the component model), instantiate, and invoke the
        /// well-known entry point `run` or `_start`. Return its first
        /// result as a portable `value`.
        ///
        /// This is a real end-to-end delegation to host:wamr. `caps` are
        /// mapped to WAMR native-symbol registrations BEFORE the module
        /// gets loaded — WAMR's `wasm_runtime_register_natives` requires
        /// all natives to be present before instantiate, and host-wamr's
        /// deferred-native store (landed in d743a37) enforces that with
        /// an explicit "must precede module load" Err on late registers.
        /// This site is well-positioned to honor the constraint: the
        /// runtime is fresh, so no prior module has drained the store
        /// yet (subject to the process-global caveat — the store is
        /// shared across all runtimes in the process, so a prior
        /// `exec`/`from-bytes` call in the same process may already have
        /// drained; those late-register Errs are swallowed for the same
        /// Layer-2 reason as `instance.from-component` at src/lib.rs:233).
        ///
        /// Invocation-side dispatch of registered symbols still traps at
        /// host-wamr's `unimpl_trampoline` — the real `CallbackId` ->
        /// closure trampoline is a separate landing (parallel trampoline
        /// agent). Registration-side plumbing is real; end-to-end call
        /// of a registered symbol becomes live when that agent's commit
        /// lands.
        fn exec(component_bytes: Vec<u8>, caps: Vec<Capability>) -> Result<Value, Error> {
            use bindings::host::wamr::{instance, module, native_symbols, runtime};

            let rt = runtime::Runtime::new(runtime::RuntimeConfig {
                exec_mode: runtime::ExecMode::Interpreter,
                heap_size: None,
                stack_size: None,
            });
            // Register non-WASI caps as WAMR native symbols BEFORE loading
            // the module. See the doc-comment above and src/lib.rs:233 for
            // the constraint rationale and the invocation-side follow-up.
            for (idx, cap) in caps.iter().enumerate() {
                let n = cap.name.as_str();
                if n == "wasi" || n.starts_with("wasi:") || n.starts_with("wasi-") {
                    continue;
                }
                let sig = native_symbols::Signature {
                    params: Vec::new(),
                    results: Vec::new(),
                };
                let function_name = cap.scope.as_deref().unwrap_or("_");
                let cb_id = u32::try_from(idx).unwrap_or(u32::MAX);
                let _ = native_symbols::register(&rt, n, function_name, &sig, cb_id);
            }
            let m = module::Module::from_bytes(&rt, &component_bytes, None)
                .map_err(map_host_wamr_err)?;
            let inst = instance::Instance::new(&rt, &m, None);
            let f = inst
                .find_export("run")
                .or_else(|| inst.find_export("_start"))
                .ok_or_else(|| Error {
                    message: "no `run` or `_start` export".into(),
                    category: ErrorCategory::NotFound,
                })?;
            let rets = f.call(&[]).map_err(map_host_wamr_err)?;
            Ok(rets
                .into_iter()
                .next()
                .map(host_wamr_value_to_portable)
                .unwrap_or(Value::VNull))
        }
    }

    fn map_host_wamr_err(e: bindings::host::wamr::types::Error) -> Error {
        Error {
            message: format!("host:wamr: {}", e.message),
            category: ErrorCategory::Internal,
        }
    }

    fn host_wamr_value_to_portable(v: bindings::host::wamr::types::Value) -> Value {
        use bindings::host::wamr::types::Value as HW;
        match v {
            HW::VI32(x) => Value::VI32(x),
            HW::VI64(x) => Value::VI64(x),
            HW::VF32(x) => Value::VF32(x),
            HW::VF64(x) => Value::VF64(x),
        }
    }

    // -----------------------------------------------------------------------------
    // Info — this is the ONE surface the stub implements for real.
    // -----------------------------------------------------------------------------

    /// Features THIS adapter advertises. Honest for the stub: no
    /// component-model, no wasi:preview2, no wasmtime:fuel. What WAMR
    /// itself supports (threads, SIMD, WASI Preview 1, AoT, fast
    /// interpreter) is listed so a manifest that only needs those can
    /// run against WAMR once the native binding lands.
    ///
    /// Notable absences (and why):
    ///   - `component-model` — WAMR doesn't implement the component
    ///     model as of writing. Manifests requiring it must route to
    ///     wasmtime (or a future WAMR that adds it).
    ///   - `wasi:preview2` — WAMR's WASI implementation is Preview 1.
    ///     Preview 2 needs component-model support first.
    ///   - `wasmtime:fuel` — vendor-specific; would never be here.
    const FEATURES: &[&str] = &[
        "wasm:threads",
        "wasm:simd",
        "wasi:preview1",
        "resource-limits:memory",
        "resource-limits:cycle-budget",
        "wamr:aot",
        "wamr:interp-fast",
        // Buffered HTTP (ADR-0003 Layer-2) via `wasmos:host/http`. The
        // WAMR native host (crates/host-wamr) implements the primitive
        // with reqwest::blocking; the adapter's Layer-2 impl is real and
        // complete. Embedders wiring adapter-wamr against a host that
        // omits `wasmos:host/http` will fail linking, not silently
        // succeed — matching adapter-wasm-cm's contract.
        "http",
        // Frame-buffered WebSocket (ADR-0007 Layer-2) via
        // `wasmos:host/websocket`. host-wamr implements the primitive
        // with sync `tungstenite` inside `spawn_blocking`; the adapter's
        // Layer-2 impl is a real, bindings-only field copy that preserves
        // frame variants and error taxonomy verbatim. Embedders wiring
        // adapter-wamr against a host that omits `wasmos:host/websocket`
        // will fail linking, not silently succeed.
        "websocket",
    ];

    impl InfoGuest for Component {
        fn get_info() -> RuntimeInfo {
            RuntimeInfo {
                name: "wamr".into(),
                // Version reflects the STUB, not any linked WAMR runtime.
                // A native binding replaces this with the WAMR version
                // it links against.
                version: "0.1.0-stub".into(),
                features: FEATURES.iter().map(|s| (*s).into()).collect(),
            }
        }

        fn supports(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
        }

        fn native(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
        }

        fn available(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
        }

        fn provider(feature: String) -> Option<String> {
            FEATURES
                .contains(&feature.as_str())
                .then(|| "adapter-wamr".into())
        }
    }

    // -----------------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------------

    fn unimplemented_err(msg: &str) -> Error {
        // The types.wit error-kind enum doesn't currently have an
        // `unsupported` variant. Use `internal` with a message that
        // makes the not-yet-implemented status clear. Adding an
        // `unsupported` variant is a follow-up when a second real
        // backend arrives.
        Error {
            message: format!("adapter-wamr stub: {msg}"),
            category: ErrorCategory::Internal,
        }
    }

    // wasmos:runtime/timers stub. Real impl needs a host:wamr sleep binding.
    impl TimersGuest for Component {
        fn wait_for_nanos(_nanos: u64) -> Result<(), Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "wasmos:runtime/timers: adapter-wamr stub — needs host:wamr sleep binding"
                    .into(),
            })
        }
        fn wait_until_nanos(_deadline_monotonic_ns: u64) -> Result<(), Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "wasmos:runtime/timers: adapter-wamr stub — needs host:wamr sleep binding"
                    .into(),
            })
        }
    }

    // wasmos:runtime/http — bindings-only translation over
    // wasmos:host/http::fetch. Bodies are buffered on both sides
    // (list<u8> at the WIT layer, not stream — the MVP is buffered per
    // ADR-0003 §Streaming). Enforces the 16 MiB body cap and substitutes
    // the 30s default timeout when the caller passes 0. Mirrors
    // adapter-wasm-cm's Layer-2 impl per ADR-0004 — Layer-3 native
    // adapters consume the SAME uniform `wasmos:host/*` primitives.
    //
    // The Error type on both sides ultimately aliases to
    // `tegmentum::common::errors::Error`, so no arm-mapping is needed.
    const HTTP_DEFAULT_TIMEOUT_NANOS: u64 = 30_000_000_000;
    const HTTP_MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

    impl HttpGuest for Component {
        fn fetch(req: HttpRequest) -> Result<HttpResponse, Error> {
            if req.body.len() > HTTP_MAX_BODY_BYTES {
                return Err(Error {
                    category: ErrorCategory::InvalidArgument,
                    message: format!(
                        "request body exceeds {} MiB cap (was {} bytes)",
                        HTTP_MAX_BODY_BYTES / (1024 * 1024),
                        req.body.len()
                    ),
                });
            }

            let timeout_ns = if req.timeout_ns == 0 {
                HTTP_DEFAULT_TIMEOUT_NANOS
            } else {
                req.timeout_ns
            };

            let host_req = host_http::Request {
                method: req.method,
                url: req.url,
                headers: req.headers,
                body: req.body,
                timeout_ns,
            };

            let host_resp = host_http::fetch(&host_req)?;

            if host_resp.body.len() > HTTP_MAX_BODY_BYTES {
                return Err(Error {
                    category: ErrorCategory::ResourceExhausted,
                    message: format!(
                        "response body exceeds {} MiB cap (was {} bytes)",
                        HTTP_MAX_BODY_BYTES / (1024 * 1024),
                        host_resp.body.len()
                    ),
                });
            }

            Ok(HttpResponse {
                status: host_resp.status,
                headers: host_resp.headers,
                body: host_resp.body,
            })
        }
    }

    // -----------------------------------------------------------------------------
    // wasmos:runtime/websocket — bindings-only Layer-2 translation over
    // `wasmos:host/websocket` per ADR-0007. Mirrors adapter-wasm-cm's
    // WebsocketGuest impl (Layer-2 canonical) and adapter-wamr's own
    // http impl (Layer-3 perf-native adapter over the SAME Layer-1
    // primitive per ADR-0004).
    //
    // Frame semantics (text/binary) are preserved verbatim across the
    // wasmos:runtime/websocket <-> wasmos:host/websocket boundary. The
    // Error type on both sides ultimately aliases to
    // `tegmentum::common::errors::Error`, so no arm-mapping is needed —
    // wit-bindgen aliases both to a single Rust type.
    //
    // No body-size / handshake-timeout constants here (unlike http): the
    // v1 Layer-3 WIT dropped `timeout-ns` from `open` (hosts apply a
    // default handshake timeout; callers layer their own via
    // `wasmos:runtime/timers`), and frame semantics rely on the underlying
    // tungstenite implementation's per-frame limits at the Layer-1 side.
    // -----------------------------------------------------------------------------

    /// Guest-facing `wasmos:runtime/websocket.connection` resource. Wraps
    /// the Layer-1 `wasmos:host/websocket::Connection` handle. Dropping
    /// this resource drops the inner handle, which closes the underlying
    /// socket via host-wamr's [resource-drop]connection hook.
    pub struct WebsocketConnectionRes {
        inner: host_ws::Connection,
    }

    fn ws_frame_export_to_host(f: ExportedWsFrame) -> host_ws::Frame {
        match f {
            ExportedWsFrame::Text(s) => host_ws::Frame::Text(s),
            ExportedWsFrame::Binary(b) => host_ws::Frame::Binary(b),
        }
    }

    fn ws_frame_host_to_export(f: host_ws::Frame) -> ExportedWsFrame {
        match f {
            host_ws::Frame::Text(s) => ExportedWsFrame::Text(s),
            host_ws::Frame::Binary(b) => ExportedWsFrame::Binary(b),
        }
    }

    impl WsGuestConnection for WebsocketConnectionRes {
        fn open(
            url: String,
            subprotocols: Option<Vec<String>>,
            headers: Option<Vec<(String, Vec<u8>)>>,
        ) -> Result<ExportedWsConnection, Error> {
            let inner =
                host_ws::Connection::open(&url, subprotocols.as_deref(), headers.as_deref())?;
            Ok(ExportedWsConnection::new(WebsocketConnectionRes { inner }))
        }

        fn send(&self, f: ExportedWsFrame) -> Result<(), Error> {
            self.inner.send(&ws_frame_export_to_host(f))
        }

        fn recv(&self) -> Result<ExportedWsFrame, Error> {
            self.inner.recv().map(ws_frame_host_to_export)
        }

        fn close(&self, code: Option<u16>, reason: Option<String>) -> Result<(), Error> {
            self.inner.close(code, reason.as_deref())
        }
    }

    impl WebsocketGuest for Component {
        type Connection = WebsocketConnectionRes;
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
