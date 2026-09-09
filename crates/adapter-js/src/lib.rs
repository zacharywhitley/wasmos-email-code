//! WASM adapter — implements `wasmos:runtime` on top of `host:js`.
//!
//! Rust source compiled to `wasm32-unknown-unknown` via cargo-component.
//! Runs as a guest that IMPORTS host:js and EXPORTS
//! wasmos:runtime. A JS host (browser / Deno / Node / Workers)
//! composes this adapter with a portable control plane so the control
//! plane only sees the portable API.
//!
//! Peer to `adapter-wasmtime` and `adapter-wamr` — same portable
//! contract, different backend.
//!
//! ## Scope (MVP)
//!
//! Enough surface to prove the composition contract, no more:
//!
//! - `runtime.new(limits)` → wraps a host:js engine + store,
//!   applies `max-memory-bytes`. `cycle-budget` is IGNORED — the
//!   browser has no native fuel primitive.
//! - `component.from-bytes(rt, bytes)` → wraps
//!   host:js component.from-binary.
//! - `instance.from-component(rt, comp, caps)` → wraps
//!   component-linker.instantiate. Cap names translate via
//!   `host:js`'s `grant-cap` (see its docstring for the
//!   accepted vocabulary).
//! - `instance.invoke(name, args)` → wraps component-func.call.
//!   Supports primitives (i32/i64/f32/f64), strings, bytes. Non-
//!   primitive results return `invalid-argument`. A new `v-canonical`
//!   Value case (added in `wasmos:runtime@0.3.0`) is recognized at
//!   the WIT layer but returns `unsupported` on translate — the
//!   phase-2 rollout wires the byte-frame codec + flat-arena expansion
//!   here, unblocking record / variant / enum / list<T> args + results
//!   for the browser lane.
//! - `http.fetch(req)` → ADR-0004 Layer-2 impl on top of the uniform
//!   `wasmos:host/http` primitive (same shape as adapter-wasm-cm's
//!   HttpGuest). Enforces the 16 MiB buffered-body cap and substitutes
//!   the 30 s default timeout; JS host owns the sync-to-async edge via
//!   SAB worker-proxy or JSPI (@tegmentum/wasmos-host-js).
//!
//! Anything unsupported returns `error-kind::invalid-argument` with
//! a specific message.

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
// `host:js/*`. Mirrors the gate in adapter-wasm-cm.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks up
        // src/bindings.rs even though we're nested inside `mod component`.
        // Using a `#[path]` attribute here trips on the fact that
        // `src/component/` isn't a real directory on disk.
        include!("bindings.rs");
    }

    // Canonical value-frame codec — decodes / encodes structured values
    // wrapped in `Value::VCanonical(list<u8>)`. See
    // `src/component/canonical.rs` for the wire format and flat-arena
    // expansion rules.
    mod canonical;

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
    use bindings::exports::wasmos::runtime::info::{Guest as InfoGuest, RuntimeInfo};
    use bindings::exports::wasmos::runtime::run::Guest as RunGuest;
    use bindings::exports::wasmos::runtime::timers::Guest as TimersGuest;
    use bindings::exports::wasmos::runtime::types::{Capability, Error, ResourceLimits, Value};
    use bindings::exports::wasmos::runtime::websocket::{
        Connection as ExportedWsConnection, Frame as ExportedWsFrame, Guest as WebsocketGuest,
        GuestConnection as WsGuestConnection,
    };
    use bindings::host::js as hb;
    use bindings::tegmentum::common::errors::ErrorCategory;
    use bindings::wasmos::host::http as host_http;
    use bindings::wasmos::host::websocket as host_ws;

    pub struct ModuleStub;
    impl GuestModule for ModuleStub {
        fn from_bytes(
            _runtime: export_core::RuntimeBorrow<'_>,
            _bytes: Vec<u8>,
        ) -> Result<export_core::Module, Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "core.module not implemented in Phase 1 — adds in Phase 2".into(),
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
                message: "core.core-instance not implemented in Phase 1 — adds in Phase 2".into(),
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

    // -----------------------------------------------------------------------------
    // Runtime resource
    // -----------------------------------------------------------------------------

    pub struct Runtime {
        engine: hb::engine::Engine,
        // `store` is unused today — kept so a future Runtime-scoped
        // operation (e.g. setting store-wide limits at runtime creation
        // rather than instance creation) has the handle already.
        #[allow(dead_code)]
        store: hb::store::Store,
        #[allow(dead_code)]
        limits: ResourceLimits,
    }

    impl GuestRuntime for Runtime {
        fn new(limits: ResourceLimits) -> Self {
            let engine = hb::engine::Engine::new();
            let store = hb::store::Store::new(&engine);
            if let Some(max) = limits.max_memory_bytes {
                store.set_limits(hb::store::StoreLimits {
                    max_memory_bytes: Some(max),
                });
            }
            // cycle-budget silently dropped — feature not supported.
            Runtime {
                engine,
                store,
                limits,
            }
        }
    }

    // -----------------------------------------------------------------------------
    // Component resource
    // -----------------------------------------------------------------------------

    pub struct ComponentRes {
        /// Raw component bytes. Kept as bytes rather than a compiled
        /// `host:js::Component` because Component is bound to the
        /// engine it was compiled against — and `InstanceRes` (below)
        /// owns its own engine, so it recompiles from bytes at
        /// instantiation time. Same reasoning as adapter-wasmtime.
        bytes: Vec<u8>,
    }

    impl GuestComponent for ComponentRes {
        fn from_bytes(
            runtime: export_component_model::RuntimeBorrow<'_>,
            bytes: Vec<u8>,
        ) -> Result<export_component_model::Component, Error> {
            let rt: &Runtime = runtime.get();
            // Validate by compiling against the source runtime's engine.
            // Discard the compiled artifact — we only need to know the
            // bytes are well-formed.
            let _validated =
                hb::component::Component::from_binary(&rt.engine, &bytes).map_err(map_host_err)?;
            Ok(export_component_model::Component::new(ComponentRes {
                bytes,
            }))
        }

        fn export_names(&self) -> Vec<String> {
            // Component-level exports without instantiation aren't
            // reachable through host:js today. MVP returns empty;
            // callers who need the list can instantiate and query the
            // instance, or use the well-known convention names.
            Vec::new()
        }
    }

    // -----------------------------------------------------------------------------
    // Instance resource
    // -----------------------------------------------------------------------------

    /// Fully self-contained instance: owns its own engine, store, and
    /// ComponentInstance. Mirrors adapter-wasmtime's `InstanceRes`, same
    /// store-consistency reasoning.
    pub struct InstanceRes {
        // Order matters — inst must drop before store, store before engine.
        inst: hb::component::ComponentInstance,
        store: hb::store::Store,
        #[allow(dead_code)]
        engine: hb::engine::Engine,
    }

    impl GuestInstance for InstanceRes {
        fn from_component(
            runtime: export_component_model::RuntimeBorrow<'_>,
            component: export_component_model::ComponentBorrow<'_>,
            caps: Vec<Capability>,
        ) -> Result<export_component_model::Instance, Error> {
            let rt: &Runtime = runtime.get();
            let comp: &ComponentRes = component.get();

            // Fresh engine + store for this instance. Inherit the caller's
            // limits so cap enforcement is preserved.
            let engine = hb::engine::Engine::new();
            let store = hb::store::Store::new(&engine);
            if let Some(max) = rt.limits.max_memory_bytes {
                store.set_limits(hb::store::StoreLimits {
                    max_memory_bytes: Some(max),
                });
            }

            // Recompile the component against this instance's engine.
            let component = hb::component::Component::from_binary(&engine, &comp.bytes)
                .map_err(map_host_err)?;
            let linker = hb::component::ComponentLinker::new(&engine);

            // Translate each portable capability into a concrete linker
            // registration via the host:js primitive `grant-cap`.
            // The adapter never needs to know what wasi:cli/environment
            // is — the JS host implements the mapping.
            for cap in &caps {
                linker
                    .grant_cap(&cap.name, cap.scope.as_deref())
                    .map_err(map_host_err)?;
            }

            let inst = linker
                .instantiate(&store, &component)
                .map_err(map_host_err)?;

            Ok(export_component_model::Instance::new(InstanceRes {
                inst,
                store,
                engine,
            }))
        }

        fn invoke(&self, export_name: String, args: Vec<Value>) -> Result<Vec<Value>, Error> {
            let func = self
                .inst
                .get_func(&self.store, &export_name)
                .ok_or_else(|| Error {
                    message: format!("no export named {export_name:?}"),
                    category: ErrorCategory::NotFound,
                })?;

            // Expand args into the host:js flat-arena convention:
            //   first N entries are roots (one per caller-supplied Value),
            //   remaining entries are sub-nodes referenced by u32 index.
            //
            // Primitive Values map 1:1 to a root ComponentVal in place;
            // Value::VCanonical(bytes) decodes into (root, sub-nodes) whose
            // internal indices point into the arena tail we're accumulating.
            let n = args.len();
            let mut hb_args: Vec<hb::component::ComponentVal> = (0..n)
                .map(|_| hb::component::ComponentVal::CvBool(false)) // root placeholders
                .collect();
            for (i, arg) in args.into_iter().enumerate() {
                match arg {
                    Value::VCanonical(bytes) => {
                        // decode_to_arena's `offset` is the ROOT's arena
                        // index — its child indices come out as offset+1,
                        // offset+2, …, and since we place the root at
                        // slot `i` while the children land at the current
                        // tail (hb_args.len()), we need offset such that
                        // offset+1 == hb_args.len() at expansion start.
                        let offset = hb_args.len().saturating_sub(1) as u32;
                        let expanded =
                            canonical::decode_to_arena(&bytes, offset).map_err(|e| Error {
                                category: ErrorCategory::InvalidArgument,
                                message: format!("v-canonical decode failed for arg {i}: {e}"),
                            })?;
                        hb_args[i] = expanded[0].clone();
                        hb_args.extend_from_slice(&expanded[1..]);
                    }
                    v => {
                        hb_args[i] = portable_val_to_component_val_scalar(v)?;
                    }
                }
            }

            let hb_results = func.call(&self.store, &hb_args).map_err(map_host_err)?;

            // Collapse results into wasmos:runtime's Vec<Value>.
            //
            // MVP invariant: exactly one root — every wasmos:runtime-driven
            // workload today returns 0 or 1 typed value. If host:js returned
            // additional entries, treat them as the root's arena. When the
            // root is a container (record / variant / enum / list<T> / …)
            // we serialize root+arena back to a canonical byte-frame and
            // wrap in Value::VCanonical. Primitive-only single-result and
            // the (still-allowed) all-primitives multi-result case fall
            // through to the legacy 1-to-1 map.
            if hb_results.is_empty() {
                return Ok(Vec::new());
            }
            if hb_results.len() > 1 && !hb_results.iter().any(canonical::is_container) {
                return hb_results
                    .into_iter()
                    .map(component_val_to_portable_val)
                    .collect();
            }
            let root = &hb_results[0];
            if canonical::is_container(root) {
                let bytes = canonical::encode_from_arena(root, &hb_results);
                Ok(vec![Value::VCanonical(bytes)])
            } else {
                // Single primitive result — round-trip through the scalar
                // translator for the existing narrow-integer widening.
                let v = component_val_to_portable_val(hb_results.into_iter().next().unwrap())?;
                Ok(vec![v])
            }
        }

        // Phase 4 (wasip3-plan §5.1 Option A): async sibling of `invoke`.
        // Browser hosts route through JSPI where available and a polyfill
        // otherwise (see wasmjs plan §5.3); Phase 7 will surface that on
        // host:js. Today we fall through to sync `invoke` to keep the WIT
        // contract satisfied on every adapter.
        fn invoke_async(
            self_: InstanceBorrow<'_>,
            export_name: String,
            args: Vec<Value>,
        ) -> Result<Vec<Value>, Error> {
            self_.get::<InstanceRes>().invoke(export_name, args)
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

    // -----------------------------------------------------------------------------
    // Info guest — advertised backend identity + feature set.
    // -----------------------------------------------------------------------------

    /// Features THIS adapter (adapter-js.wasm on a JS host) supports.
    ///
    /// Static snapshot of what the code below actually implements — NOT
    /// what any hypothetical JS host can theoretically do. If a caller
    /// relies on a name here, adapter-js commits to making that
    /// path work. Removing a name is a breaking change.
    ///
    /// The JS host wires WASI via @tegmentum/wasi-polyfill; whether
    /// wasi:http / wasi:sockets / wasi:filesystem are usable depends on
    /// which polyfill plugins that specific host registers. The adapter
    /// cannot know from the wasm side, so it only advertises the
    /// wasi:preview2 baseline. A future extension could add an
    /// info::probe call that asks the JS host directly.
    const FEATURES: &[&str] = &[
        // Component surface — adapter-js uses host:js's
        // component-linker path, which is full component-model.
        "component-model",
        "component-model:resources",
        // WASI 0.2 baseline — the JS host provides this via
        // @tegmentum/wasi-polyfill/wasip2.
        "wasi:preview2",
        // Buffered HTTP (ADR-0003 Layer-2) via `wasmos:host/http`. The JS
        // host is responsible for providing a usable transport (SAB or
        // JSPI); if none is enabled the underlying `fetch` throws and the
        // caller receives `error-category::unsupported`. Advertising the
        // capability is honest here — the adapter's Layer-2 impl is real
        // and complete; only the host-side transport is opt-in.
        "http",
        // Frame-buffered WebSocket (ADR-0007 Layer-2) via
        // `wasmos:host/websocket`. Same honesty caveat as `http`: the
        // JS host is responsible for wiring the transport. `@tegmentum/
        // wasmos-host-js` bridges to the browser `new WebSocket()` on the
        // browser lane and to Cloudflare Workers' `WebSocketPair` +
        // `accept()` flow on the Workers lane. Hosts that don't wire a
        // transport surface `error-category::unsupported` from `open`.
        "websocket",
        // NOT advertised (with reasons):
        //   - resource-limits:memory
        //       max-memory-bytes flows through Store.setLimits but never
        //       reaches WebAssembly.Memory's maximum descriptor — nested
        //       guests define their own memory, and enforcing an outer
        //       cap requires rewriting the wasm memory section pre-
        //       compile (not implemented). Deferred until we need real
        //       enforcement; advertising it would be a lie.
        //   - resource-limits:cycle-budget  (no native fuel in browser)
        //   - wasi:preview1                 (adapter-js targets p2 only)
        //   - wasm:threads                  (would need SharedArrayBuffer
        //                                    + cross-origin isolation)
        //   - wasm:gc                       (host support varies)
    ];

    /// Cached view of `host:js/features/list-features()`. Docstring on that
    /// import guarantees stability across calls within a process lifetime,
    /// so a single wasm→JS crossing at first use is enough.
    fn cached_host_features() -> &'static Vec<String> {
        static CACHE: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        CACHE.get_or_init(hb::features::list_features)
    }

    impl InfoGuest for Component {
        fn get_info() -> RuntimeInfo {
            // Merge hardcoded baseline with whatever the JS host
            // additionally advertises via host:js/features. The union
            // is what wasmos:runtime callers see.
            let mut features: Vec<String> = FEATURES.iter().map(|s| (*s).into()).collect();
            features.extend(cached_host_features().iter().cloned());
            RuntimeInfo {
                name: "browser".into(),
                // adapter-js's own version. Distinct from the JS
                // host package version — that's tracked separately by
                // @tegmentum/wasmbrowsers.
                version: "0.1.0".into(),
                features,
            }
        }

        fn supports(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
                || cached_host_features().iter().any(|f| f == &feature)
        }

        fn native(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
                || cached_host_features().iter().any(|f| f == &feature)
        }

        fn available(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
                || cached_host_features().iter().any(|f| f == &feature)
        }

        fn provider(feature: String) -> Option<String> {
            let has = FEATURES.contains(&feature.as_str())
                || cached_host_features().iter().any(|f| f == &feature);
            has.then(|| "adapter-js".into())
        }
    }

    // -----------------------------------------------------------------------------
    // Run guest — one-shot exec.
    // -----------------------------------------------------------------------------

    impl RunGuest for Component {
        fn exec(component_bytes: Vec<u8>, caps: Vec<Capability>) -> Result<Value, Error> {
            // Fresh runtime with default limits — one-shot semantics means
            // no state persists after return.
            let engine = hb::engine::Engine::new();
            let store = hb::store::Store::new(&engine);
            let component = hb::component::Component::from_binary(&engine, &component_bytes)
                .map_err(map_host_err)?;
            let linker = hb::component::ComponentLinker::new(&engine);

            for cap in &caps {
                linker
                    .grant_cap(&cap.name, cap.scope.as_deref())
                    .map_err(map_host_err)?;
            }

            let inst = linker
                .instantiate(&store, &component)
                .map_err(map_host_err)?;

            // Standard entry point lookup: try bare "run" first, then
            // wasi:cli/run.run. Matches adapter-wasmtime's convention.
            let func = inst
                .get_func(&store, "run")
                .or_else(|| inst.get_func(&store, "wasi:cli/run@0.2.0#run"))
                .or_else(|| inst.get_func(&store, "wasi:cli/run@0.2.6#run"))
                .ok_or_else(|| Error {
                    message: "component has no `run` or `wasi:cli/run.run` export".into(),
                    category: ErrorCategory::NotFound,
                })?;

            let results = func.call(&store, &[]).map_err(map_host_err)?;
            match results.into_iter().next() {
                Some(v) => component_val_to_portable_val(v),
                None => Ok(Value::VNull),
            }
        }
    }

    // -----------------------------------------------------------------------------
    // Value translation
    // -----------------------------------------------------------------------------

    fn map_host_err(e: hb::types::Error) -> Error {
        Error {
            message: e.message,
            category: ErrorCategory::Internal,
        }
    }

    /// Scalar-only translation from portable `Value` to host:js
    /// `ComponentVal`. `Value::VCanonical` is NOT handled here — the
    /// caller (`invoke`) unpacks it via `canonical::decode_to_arena`
    /// because a single VCanonical can expand into a root ComponentVal
    /// PLUS a variable number of arena sub-nodes, which does not fit
    /// the 1:1 shape this helper models.
    fn portable_val_to_component_val_scalar(
        v: Value,
    ) -> Result<hb::component::ComponentVal, Error> {
        Ok(match v {
            Value::VI32(x) => hb::component::ComponentVal::CvS32(x),
            Value::VI64(x) => hb::component::ComponentVal::CvS64(x),
            Value::VF32(x) => hb::component::ComponentVal::CvF32(x),
            Value::VF64(x) => hb::component::ComponentVal::CvF64(x),
            Value::VString(s) => hb::component::ComponentVal::CvString(s),
            Value::VBytes(bs) => hb::component::ComponentVal::CvListU8(bs),
            Value::VNull => hb::component::ComponentVal::CvOption(None),
            Value::VCanonical(_) => {
                return Err(Error {
                    category: ErrorCategory::Internal,
                    message: "portable_val_to_component_val_scalar received VCanonical — \
                     invoke should have unpacked it via canonical::decode_to_arena \
                     before reaching this helper (bug in caller)"
                        .into(),
                });
            }
        })
    }

    fn component_val_to_portable_val(v: hb::component::ComponentVal) -> Result<Value, Error> {
        Ok(match v {
            hb::component::ComponentVal::CvS8(x) => Value::VI32(x as i32),
            hb::component::ComponentVal::CvS16(x) => Value::VI32(x as i32),
            hb::component::ComponentVal::CvS32(x) => Value::VI32(x),
            hb::component::ComponentVal::CvS64(x) => Value::VI64(x),
            hb::component::ComponentVal::CvU8(x) => Value::VI32(x as i32),
            hb::component::ComponentVal::CvU16(x) => Value::VI32(x as i32),
            hb::component::ComponentVal::CvU32(x) => Value::VI32(x as i32),
            hb::component::ComponentVal::CvU64(x) => Value::VI64(x as i64),
            hb::component::ComponentVal::CvF32(x) => Value::VF32(x),
            hb::component::ComponentVal::CvF64(x) => Value::VF64(x),
            hb::component::ComponentVal::CvString(s) => Value::VString(s),
            hb::component::ComponentVal::CvListU8(bs) => Value::VBytes(bs),
            hb::component::ComponentVal::CvOption(None) => Value::VNull,
            other => {
                return Err(Error {
                    message: format!(
                        "adapter MVP cannot translate result type: {:?}",
                        core::mem::discriminant(&other)
                    ),
                    category: ErrorCategory::InvalidArgument,
                });
            }
        })
    }

    // wasmos:runtime/timers stub. Real impl routes to setTimeout/Promise-based sleep.
    impl TimersGuest for Component {
        fn wait_for_nanos(_nanos: u64) -> Result<(), Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "wasmos:runtime/timers: adapter-js stub — needs host:js sleep binding"
                    .into(),
            })
        }
        fn wait_until_nanos(_deadline_monotonic_ns: u64) -> Result<(), Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message: "wasmos:runtime/timers: adapter-js stub — needs host:js sleep binding"
                    .into(),
            })
        }
    }

    // wasmos:runtime/http — ADR-0004 Layer-2 impl on top of the uniform
    // `wasmos:host/http` primitive. Same shape as adapter-wasm-cm's
    // HttpGuest: enforce the 16 MiB buffered-body cap on both directions,
    // substitute the 30s default timeout when the caller passes 0, then
    // hand the request to the JS host via `host_http::fetch`. The sync
    // wasm→JS boundary is honored by the JS host through either
    // SharedArrayBuffer worker-proxy (Node + cross-origin-isolated
    // browsers) or JSPI (Workers) — see @tegmentum/wasmos-host-js's
    // `enableHttpForNodeWorker` / `enableHttpForBrowserWorker` /
    // `enableHttpForJspi`. In environments without any of those (e.g. the
    // browser main thread, or Workers without JSPI), the JS host throws a
    // message the adapter surfaces as `error-category::unsupported` via
    // the passthrough of the underlying `Error`.
    //
    // Error translation: the WIT chain
    // `wasmos:host/http` -> `wasmos:runtime/types::error` -> `tegmentum:common/errors::error`
    // resolves to the same underlying Rust `Error` record on both sides,
    // so no arm-mapping is needed — the `?` operator hands the host error
    // straight through.
    impl HttpGuest for Component {
        fn fetch(req: HttpRequest) -> Result<HttpResponse, Error> {
            if req.body.len() > MAX_BODY_BYTES {
                return Err(Error {
                    category: ErrorCategory::InvalidArgument,
                    message: format!(
                        "request body exceeds {} MiB cap (was {} bytes)",
                        MAX_BODY_BYTES / (1024 * 1024),
                        req.body.len()
                    ),
                });
            }

            let timeout_ns = if req.timeout_ns == 0 {
                DEFAULT_HTTP_TIMEOUT_NANOS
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

            if host_resp.body.len() > MAX_BODY_BYTES {
                return Err(Error {
                    category: ErrorCategory::ResourceExhausted,
                    message: format!(
                        "response body exceeds {} MiB cap (was {} bytes)",
                        MAX_BODY_BYTES / (1024 * 1024),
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

    // wasmos:runtime/websocket — ADR-0007 Layer-2 impl on top of the
    // uniform `wasmos:host/websocket` primitive. Structurally identical to
    // adapter-wasm-cm's `WebsocketGuest`: the guest-facing `connection`
    // resource wraps a Layer-1 `host_ws::Connection`, frame variants
    // (text/binary) round-trip verbatim, and the error carrier is the same
    // shared `tegmentum:common/errors::error` on both sides so no per-arm
    // mapping is needed — wit-bindgen aliases `Error` at both ends.
    //
    // Concrete backend on the JS side is selected by the host:
    //   * Browser        — `new WebSocket(url, subprotocols)` in the JS
    //                      host, driven synchronously across the wasm
    //                      boundary via a SharedArrayBuffer worker proxy
    //                      (Node + cross-origin-isolated browsers) or JSPI
    //                      (Chrome/Deno with the flag).
    //   * Cloudflare
    //     Workers        — the Workers-runtime `WebSocket` global reached
    //                      via `fetch(url, { headers: { Upgrade: 'websocket' } })`
    //                      + `webSocket.accept()`, exposed to wasm through
    //                      JSPI (Workers' first-class async-wasm surface).
    //
    // Both paths land at the same `wasmos:host/websocket` shape, so this
    // adapter has no runtime-detection code — it forwards to the primitive
    // and lets @tegmentum/wasmos-host-js pick the concrete backend. Hosts
    // that don't wire either lane surface `error-category::unsupported`
    // from `open`, per the sentinel-phrase policy applied to `http`.

    /// Guest-facing `connection` resource. Owns a Layer-1
    /// `host_ws::Connection` — the sync-shaped native primitive host
    /// implementation lives behind that handle. Drop order flows
    /// naturally: dropping the adapter's resource drops the host's,
    /// which closes the socket.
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

    /// Default end-to-end HTTP timeout applied when the caller passes 0.
    /// Matches adapter-wasm-cm and ADR-0003 §MVP.
    const DEFAULT_HTTP_TIMEOUT_NANOS: u64 = 30_000_000_000;

    /// Body-size ceiling on both request and response in the buffered MVP.
    /// Matches adapter-wasm-cm. Streaming lifts this in the follow-up
    /// capability sibling (ADR-0003 §Streaming).
    const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

    bindings::export!(Component with_types_in bindings);
} // mod component
