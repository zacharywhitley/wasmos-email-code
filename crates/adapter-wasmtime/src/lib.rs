//! WASM adapter — implements `wasmos:runtime` on top of `host:wasmtime`.
//!
//! Rust source compiled to `wasm32-unknown-unknown` via cargo-component.
//! Runs as a guest that IMPORTS host:wasmtime and EXPORTS
//! wasmos:runtime. Native embedder composes this adapter with a
//! portable control plane so the control plane only sees the portable
//! API.
//!
//! ## Scope (MVP)
//!
//! Enough surface to prove the composition contract, no more:
//!
//! - `runtime.new(limits)` → wraps a host:wasmtime engine + store,
//!   applies memory limit. `cycle-budget` is currently ignored;
//!   would map to fuel in a future revision.
//! - `component.from-bytes(rt, bytes)` → wraps
//!   host:wasmtime component.from-binary.
//! - `instance.from-component(rt, comp, caps)` → wraps
//!   component-linker.instantiate. Capability labels are ignored
//!   for MVP — the native embedder decides the ambient linker set.
//! - `instance.invoke(name, args)` → wraps component-func.call.
//!   Supports primitives (i32/i64/f32/f64), strings, bytes. Non-
//!   primitive results return `invalid-argument`.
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
// `host:wasmtime/*`. Mirrors the gate in adapter-wasm-cm.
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
        GuestInstance,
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
    use bindings::host::wasmtime as hw;
    use bindings::tegmentum::common::errors::ErrorCategory;
    use bindings::wasmos::host::http as host_http;

    // -----------------------------------------------------------------------------
    // core.module — compiled core-Wasm module
    // -----------------------------------------------------------------------------

    pub struct ModuleRes {
        /// Raw bytes kept for re-compilation. `CoreInstanceRes` recompiles
        /// against its own engine (same rationale as `ComponentRes` — cross-
        /// engine handles are not portable). Not the memory-cheapest design;
        /// swap for a shared compile cache if instantiation cost matters.
        bytes: Vec<u8>,
        /// Compiled against the source runtime's engine. Only used for
        /// `export_names` introspection — never handed to a different engine.
        module: hw::module::Module,
    }

    impl GuestModule for ModuleRes {
        fn from_bytes(
            runtime: export_core::RuntimeBorrow<'_>,
            bytes: Vec<u8>,
        ) -> Result<export_core::Module, Error> {
            let rt: &Runtime = runtime.get();
            let module =
                hw::module_compile::from_binary(&rt.engine, &bytes).map_err(map_host_err)?;
            Ok(export_core::Module::new(ModuleRes { bytes, module }))
        }

        fn export_names(&self) -> Vec<String> {
            self.module.exports().into_iter().map(|e| e.name).collect()
        }
    }

    // -----------------------------------------------------------------------------
    // core.core-instance — live core-Wasm instance
    // -----------------------------------------------------------------------------

    /// Fully self-contained instance — owns its own engine, store, and
    /// wasmtime::Instance. Mirrors the design of `InstanceRes` (component
    /// version) for the same reason: `instance.instantiate` takes a store,
    /// and the store must live on the same engine as the module. Sharing
    /// an engine across resources of unknown lifetime is fragile through
    /// the WIT boundary, so each core-instance carries its own.
    pub struct CoreInstanceRes {
        // Drop order matters — inst before store, store before engine.
        inst: hw::instance::Instance,
        store: hw::store::Store,
        #[allow(dead_code)]
        engine: hw::engine::Engine,
    }

    impl GuestCoreInstance for CoreInstanceRes {
        fn from_module(
            runtime: export_core::RuntimeBorrow<'_>,
            module: export_core::ModuleBorrow<'_>,
            caps: Vec<Capability>,
        ) -> Result<export_core::CoreInstance, Error> {
            // Phase 2: capability-to-import mapping is not yet wired.
            // host:wasmtime/instance.instantiate takes no imports list — a
            // module with imports would need the linker path (host:wasmtime/
            // linker), and capability translation is a Phase 3+ concern.
            if !caps.is_empty() {
                return Err(Error {
                    category: ErrorCategory::Unsupported,
                    message: "core-instance capability mapping is Phase 3 work — \
                          Phase 2 supports only import-free modules"
                        .into(),
                });
            }

            let rt: &Runtime = runtime.get();
            let m: &ModuleRes = module.get();

            let engine = hw::engine::Engine::new();
            let store = hw::store::Store::new(&engine);
            if let Some(max) = rt.limits.max_memory_bytes {
                store.set_limits(hw::store::StoreLimits {
                    max_memory_size: Some(max),
                    max_table_elements: None,
                    max_instances: None,
                    max_tables: None,
                    max_memories: None,
                });
            }

            // Recompile from source bytes against THIS engine — cross-engine
            // module handles are not valid.
            let recompiled =
                hw::module_compile::from_binary(&engine, &m.bytes).map_err(map_host_err)?;
            let inst =
                hw::instance::Instance::instantiate(&store, &recompiled).map_err(map_host_err)?;

            Ok(export_core::CoreInstance::new(CoreInstanceRes {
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
                    message: format!("no core export named {export_name:?}"),
                    category: ErrorCategory::NotFound,
                })?;

            let wt_args: Vec<hw::refs::Val> = args
                .into_iter()
                .map(portable_val_to_core_val)
                .collect::<Result<Vec<_>, _>>()?;
            let wt_results = func.call(&self.store, wt_args).map_err(map_host_err)?;
            wt_results
                .into_iter()
                .map(core_val_to_portable_val)
                .collect()
        }

        fn read_memory(&self, offset: u32, len: u32) -> Result<Vec<u8>, Error> {
            let mem = self
                .inst
                .get_memory(&self.store, "memory")
                .ok_or_else(|| Error {
                    message: "core-instance has no exported \"memory\"".into(),
                    category: ErrorCategory::InvalidArgument,
                })?;
            mem.read(&self.store, offset as u64, len as u64)
                .map_err(map_host_err)
        }

        fn write_memory(&self, offset: u32, bytes: Vec<u8>) -> Result<u32, Error> {
            let mem = self
                .inst
                .get_memory(&self.store, "memory")
                .ok_or_else(|| Error {
                    message: "core-instance has no exported \"memory\"".into(),
                    category: ErrorCategory::InvalidArgument,
                })?;
            let len = bytes.len() as u32;
            mem.write(&self.store, offset as u64, &bytes)
                .map_err(map_host_err)?;
            Ok(len)
        }
    }

    // -----------------------------------------------------------------------------
    // Runtime resource
    // -----------------------------------------------------------------------------

    pub struct Runtime {
        engine: hw::engine::Engine,
        store: hw::store::Store,
        #[allow(dead_code)]
        limits: ResourceLimits,
    }

    impl GuestRuntime for Runtime {
        fn new(limits: ResourceLimits) -> Self {
            let engine = hw::engine::Engine::new();
            let store = hw::store::Store::new(&engine);
            if let Some(max) = limits.max_memory_bytes {
                store.set_limits(hw::store::StoreLimits {
                    max_memory_size: Some(max),
                    max_table_elements: None,
                    max_instances: None,
                    max_tables: None,
                    max_memories: None,
                });
            }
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
        /// `host:wasmtime::Component` because `Component` is tied to the
        /// engine it was compiled against — and `InstanceRes` (below)
        /// owns its own engine, so it recompiles from bytes at
        /// instantiation time. This is not the memory-cheapest design
        /// (multiple instantiations pay compile cost each), but it's the
        /// only shape that avoids cross-store handles.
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
            // bytes are well-formed; each instance will recompile against
            // its own engine.
            let _validated =
                hw::component::Component::from_binary(&rt.engine, &bytes).map_err(map_host_err)?;
            Ok(export_component_model::Component::new(ComponentRes {
                bytes,
            }))
        }

        fn export_names(&self) -> Vec<String> {
            // Component-level exports without instantiation aren't
            // reachable through host:wasmtime today — the ComponentInstance's
            // export_names is what shows the reified list. MVP returns empty;
            // callers who need the list can instantiate and query the
            // instance, or use the well-known convention names.
            Vec::new()
        }
    }

    // -----------------------------------------------------------------------------
    // Instance resource
    // -----------------------------------------------------------------------------

    /// Fully self-contained instance: owns its own engine, store, and
    /// ComponentInstance. Solves the store-mismatch bug that the previous
    /// design hit — where the instance handle lived in the caller's
    /// runtime's store but the stashed `runtime` field pointed at a
    /// freshly-created one. Every store-taking wasmtime call in `invoke`
    /// now uses this instance's own store consistently.
    ///
    /// The source `runtime: RuntimeBorrow` passed to `from_component` is
    /// used ONLY for its limits — the instance creates a fresh
    /// engine+store applying those limits. Multiple instances of the
    /// same component pay their own compile cost.
    pub struct InstanceRes {
        // Order matters — inst must drop before store, store before engine.
        inst: hw::component::ComponentInstance,
        store: hw::store::Store,
        #[allow(dead_code)]
        engine: hw::engine::Engine,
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
            let engine = hw::engine::Engine::new();
            let store = hw::store::Store::new(&engine);
            if let Some(max) = rt.limits.max_memory_bytes {
                store.set_limits(hw::store::StoreLimits {
                    max_memory_size: Some(max),
                    max_table_elements: None,
                    max_instances: None,
                    max_tables: None,
                    max_memories: None,
                });
            }

            // Recompile the component against this instance's engine.
            let component = hw::component::Component::from_binary(&engine, &comp.bytes)
                .map_err(map_host_err)?;
            let linker = hw::component::ComponentLinker::new(&engine);

            // Translate each portable capability into a concrete linker
            // registration via the host:wasmtime primitive `grant-cap`.
            // The adapter never needs to know what wasi:cli/environment
            // is — the outer embedder implements the mapping.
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
            self.invoke_via(export_name, args, /* async_call = */ false)
        }

        // Sibling of `invoke` — routes through
        // `host:wasmtime/component-func.call-async` (Phase 7 primitive)
        // rather than `.call`. On the host side, `call-async` is an
        // `async fn` that dispatches to
        // `wasmtime::component::Func::call_async().await` — so this
        // path executes the guest as a real wasmtime async subtask
        // without blocking the wasmos native host thread.
        //
        // The distinct WIT export names (both point at the same host
        // primitive today) also give us a stable hook point for when
        // guest-observable CM async unblocks: wit-bindgen +
        // wasm-tools converging on `[async method]…` encoding AND a
        // wasmtime API for holding store across a nested subtask.
        fn invoke_async(&self, export_name: String, args: Vec<Value>) -> Result<Vec<Value>, Error> {
            self.invoke_via(export_name, args, /* async_call = */ true)
        }
    }

    impl InstanceRes {
        fn invoke_via(
            &self,
            export_name: String,
            args: Vec<Value>,
            async_call: bool,
        ) -> Result<Vec<Value>, Error> {
            // Try top-level lookup first. On miss, if the name has the
            // interface-qualified form `<iface>#<func>` (e.g.
            // `compose:dynlink/endpoint@0.1.0#handle`), split on the `#`
            // and do a two-hop `get_func_in_interface` against the
            // parent instance + child func.
            let func = match self.inst.get_func(&self.store, &export_name) {
                Some(f) => f,
                None => match export_name.rsplit_once('#') {
                    Some((iface, func_name)) => self
                        .inst
                        .get_func_in_interface(&self.store, iface, func_name)
                        .ok_or_else(|| Error {
                            message: format!(
                                "no export named {export_name:?}; two-hop lookup \
                             (iface={iface:?}, func={func_name:?}) also missed"
                            ),
                            category: ErrorCategory::NotFound,
                        })?,
                    None => {
                        return Err(Error {
                            message: format!("no export named {export_name:?}"),
                            category: ErrorCategory::NotFound,
                        });
                    }
                },
            };

            let param_kinds = func.param_kinds(&self.store);
            if args.len() != param_kinds.len() {
                return Err(Error {
                    message: format!(
                        "arg count mismatch: passed {} but export {export_name:?} expects {}",
                        args.len(),
                        param_kinds.len(),
                    ),
                    category: ErrorCategory::InvalidArgument,
                });
            }
            let wt_args: Vec<hw::component::ComponentVal> = args
                .into_iter()
                .zip(param_kinds.iter())
                .map(|(v, k)| portable_val_to_component_val_typed(v, *k))
                .collect::<Result<Vec<_>, _>>()?;

            let wt_results = if async_call {
                func.call_async(&self.store, &wt_args)
            } else {
                func.call(&self.store, &wt_args)
            }
            .map_err(map_host_err)?;
            let result_kinds = func.result_kinds(&self.store);
            arena_results_to_portable(&wt_results, result_kinds.len())
        }
    }

    // -----------------------------------------------------------------------------
    // Top-level Guest
    // -----------------------------------------------------------------------------

    struct Component;

    impl CoreGuest for Component {
        type Runtime = Runtime;
        type Module = ModuleRes;
        type CoreInstance = CoreInstanceRes;
    }

    impl ComponentModelGuest for Component {
        type Component = ComponentRes;
        type Instance = InstanceRes;
    }

    // -----------------------------------------------------------------------------
    // Info guest — advertised backend identity + feature set.
    // -----------------------------------------------------------------------------

    /// Features THIS adapter (adapter-wasmtime.wasm on wasmtime) supports.
    ///
    /// The list is a static snapshot of what the code below actually
    /// implements — NOT what wasmtime-the-engine can theoretically do.
    /// If a caller relies on a name here, adapter-wasmtime commits to
    /// making that path work. Removing a name is a breaking change.
    ///
    /// The `wasmtime:*` vendor namespace is deliberately included so
    /// portable frontends can opt into backend-specific niceties (fuel
    /// semantics) when they know they're on wasmtime, without breaking
    /// on backends that don't have them (WAMR, WasmEdge).
    const FEATURES: &[&str] = &[
        // Core-Wasm surface — Phase 2 wires module compile + instantiate +
        // invoke against host:wasmtime/{module-compile,instance,refs}.
        // Import-free modules only; capability-to-import mapping deferred.
        "core",
        // Component surface — adapter-wasmtime uses host:wasmtime's
        // component-linker path, which is full component-model.
        "component-model",
        "component-model:resources",
        // WASI — host:wasmtime's component-linker pre-registers wasi:p2
        // via HostComponentLinker::new; grant-cap "wasi-p2" adds the
        // async variant on top.
        "wasi:preview2",
        // Resource limits — Runtime::new stores the limits, and
        // InstanceRes::from_component applies max-memory-bytes to the
        // inner store via StoreLimits.
        "resource-limits:memory",
        // Vendor namespace — fuel is available on wasmtime via
        // host:wasmtime/store.set-limits; this adapter doesn't wire it
        // through cycle-budget yet, so `resource-limits:cycle-budget`
        // is NOT advertised, but the underlying mechanism is present.
        "wasmtime:fuel",
    ];

    impl InfoGuest for Component {
        fn get_info() -> RuntimeInfo {
            RuntimeInfo {
                name: "wasmtime".into(),
                // Track the crate version wasmos-runtime depends on.
                // Bumping wasmtime in the workspace Cargo.toml is the
                // ONE place this string flows from.
                version: "46.0.1".into(),
                features: FEATURES.iter().map(|s| (*s).into()).collect(),
            }
        }

        fn supports(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
        }

        // Phase-D+E stubs — the semantic "native/available/provider" resolver
        // work is in-flight elsewhere (see ADR-0001). For now: native mirrors
        // supports; available mirrors supports (no polyfill provider bound);
        // provider returns "adapter-wasmtime" when the feature is present.
        fn native(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
        }

        fn available(feature: String) -> bool {
            FEATURES.contains(&feature.as_str())
        }

        fn provider(feature: String) -> Option<String> {
            FEATURES
                .contains(&feature.as_str())
                .then(|| "adapter-wasmtime".into())
        }
    }

    // -----------------------------------------------------------------------------
    // Run guest — one-shot exec.
    // -----------------------------------------------------------------------------

    impl RunGuest for Component {
        fn exec(component_bytes: Vec<u8>, caps: Vec<Capability>) -> Result<Value, Error> {
            // Fresh runtime with default limits — one-shot semantics means
            // no state persists after return.
            let engine = hw::engine::Engine::new();
            let store = hw::store::Store::new(&engine);
            let component = hw::component::Component::from_binary(&engine, &component_bytes)
                .map_err(map_host_err)?;
            let linker = hw::component::ComponentLinker::new(&engine);
            let _ = caps; // MVP: cap-label translation is a control-plane concern.
            let inst = linker
                .instantiate(&store, &component)
                .map_err(map_host_err)?;

            // Standard entry point lookup: try bare "run" first, then
            // wasi:cli/run.run. This matches wasmtime-cli's own convention
            // (see wasmtime-cli/src/main.rs).
            let func = inst
                .get_func(&store, "run")
                .or_else(|| inst.get_func(&store, "wasi:cli/run@0.2.0#run"))
                .or_else(|| inst.get_func(&store, "wasi:cli/run@0.2.6#run"))
                .ok_or_else(|| Error {
                    message: "component has no `run` or `wasi:cli/run.run` export".into(),
                    category: ErrorCategory::NotFound,
                })?;

            let results = func.call(&store, &[]).map_err(map_host_err)?;
            // One-shot invocation returns the first result or v-null.
            match results.into_iter().next() {
                Some(v) => component_val_to_portable_val(v),
                None => Ok(Value::VNull),
            }
        }
    }

    // -----------------------------------------------------------------------------
    // Value translation
    // -----------------------------------------------------------------------------

    fn map_host_err(e: hw::types::Error) -> Error {
        Error {
            message: e.message,
            category: ErrorCategory::Internal,
        }
    }

    // -----------------------------------------------------------------------------
    // Core-Wasm value marshalling — numeric only. Non-numeric variants trap
    // at the boundary per the trap-at-boundary rule in the alignment design.
    // -----------------------------------------------------------------------------

    fn portable_val_to_core_val(v: Value) -> Result<hw::refs::Val, Error> {
        match v {
        Value::VI32(x) => Ok(hw::refs::Val::VI32(x)),
        Value::VI64(x) => Ok(hw::refs::Val::VI64(x)),
        Value::VF32(x) => Ok(hw::refs::Val::VF32(x)),
        Value::VF64(x) => Ok(hw::refs::Val::VF64(x)),
        Value::VString(_) | Value::VBytes(_) | Value::VNull | Value::VCanonical(_) => Err(Error {
            category: ErrorCategory::InvalidArgument,
            message: "core-Wasm signatures accept only numeric values (v-i32/v-i64/v-f32/v-f64); \
                      strings/bytes/null/canonical require the component-model interface"
                .into(),
        }),
    }
    }

    fn core_val_to_portable_val(v: hw::refs::Val) -> Result<Value, Error> {
        match v {
            hw::refs::Val::VI32(x) => Ok(Value::VI32(x)),
            hw::refs::Val::VI64(x) => Ok(Value::VI64(x)),
            hw::refs::Val::VF32(x) => Ok(Value::VF32(x)),
            hw::refs::Val::VF64(x) => Ok(Value::VF64(x)),
            hw::refs::Val::VV128(_)
            | hw::refs::Val::VFuncref(_)
            | hw::refs::Val::VFuncrefNull
            | hw::refs::Val::VExternref(_)
            | hw::refs::Val::VExternrefNull
            | hw::refs::Val::VAnyref(_)
            | hw::refs::Val::VAnyrefNull => Err(Error {
                category: ErrorCategory::InvalidArgument,
                message: "core-Wasm result is not a scalar numeric type — \
                      v128/reference types are not mapped through the portable value shape"
                    .into(),
            }),
        }
    }

    /// Type-aware coercion. The wasmos:runtime `value` variant doesn't
    /// carry sign or width, so `VI32(x)` alone can mean any of s8/u8/s16/
    /// u16/s32/u32 depending on the target signature. wasmtime rejects
    /// arg calls whose ComponentVal arm doesn't exactly match the expected
    /// parameter type — so we consult `param-kinds` and produce the right
    /// arm.
    ///
    /// Numeric narrowing (VI32 -> u8) does NOT check for overflow — the
    /// portable API is documented as opaque `value`, and range enforcement
    /// is the caller's responsibility. Bit-cast semantics throughout.
    fn portable_val_to_component_val_typed(
        v: Value,
        expected: hw::component::ValueKind,
    ) -> Result<hw::component::ComponentVal, Error> {
        use hw::component::{ComponentVal as C, ValueKind as K};
        Ok(match (v, expected) {
            (Value::VI32(x), K::KindS8) => C::CvS8(x as i8),
            (Value::VI32(x), K::KindU8) => C::CvU8(x as u8),
            (Value::VI32(x), K::KindS16) => C::CvS16(x as i16),
            (Value::VI32(x), K::KindU16) => C::CvU16(x as u16),
            (Value::VI32(x), K::KindS32) => C::CvS32(x),
            (Value::VI32(x), K::KindU32) => C::CvU32(x as u32),
            (Value::VI32(x), K::KindS64) => C::CvS64(x as i64),
            (Value::VI32(x), K::KindU64) => C::CvU64(x as u32 as u64),
            (Value::VI32(x), K::KindBool) => C::CvBool(x != 0),
            (Value::VI32(x), K::KindF32) => C::CvF32(x as f32),
            (Value::VI32(x), K::KindF64) => C::CvF64(x as f64),
            (Value::VI64(x), K::KindS64) => C::CvS64(x),
            (Value::VI64(x), K::KindU64) => C::CvU64(x as u64),
            (Value::VI64(x), K::KindS32) => C::CvS32(x as i32),
            (Value::VI64(x), K::KindU32) => C::CvU32(x as u32),
            (Value::VI64(x), K::KindF64) => C::CvF64(x as f64),
            (Value::VF32(x), K::KindF32) => C::CvF32(x),
            (Value::VF32(x), K::KindF64) => C::CvF64(x as f64),
            (Value::VF64(x), K::KindF64) => C::CvF64(x),
            (Value::VF64(x), K::KindF32) => C::CvF32(x as f32),
            (Value::VString(s), K::KindString) => C::CvString(s),
            (Value::VBytes(bs), _) => C::CvListU8(bs),
            (Value::VNull, _) => C::CvOption(None),
            (v, k) => {
                return Err(Error {
                    message: format!("cannot marshal {v:?} into a slot of kind {k:?}"),
                    category: ErrorCategory::InvalidArgument,
                });
            }
        })
    }

    fn component_val_to_portable_val(v: hw::component::ComponentVal) -> Result<Value, Error> {
        Ok(match v {
            // Widen the 8/16-bit signed cases into V-I32 — the portable
            // `Value` variant doesn't split by width, and cast-to-i32 is
            // lossless for these.
            hw::component::ComponentVal::CvS8(x) => Value::VI32(x as i32),
            hw::component::ComponentVal::CvS16(x) => Value::VI32(x as i32),
            hw::component::ComponentVal::CvS32(x) => Value::VI32(x),
            hw::component::ComponentVal::CvS64(x) => Value::VI64(x),
            // Unsigned widths bit-cast into their signed peers — exit
            // codes and small counters round-trip; large u32/u64 values
            // will wrap negative on the portable side. The API is
            // documented as opaque `value` — richer numeric types belong
            // to convention-encoded v-bytes / v-string.
            hw::component::ComponentVal::CvU8(x) => Value::VI32(x as i32),
            hw::component::ComponentVal::CvU16(x) => Value::VI32(x as i32),
            hw::component::ComponentVal::CvU32(x) => Value::VI32(x as i32),
            hw::component::ComponentVal::CvU64(x) => Value::VI64(x as i64),
            hw::component::ComponentVal::CvF32(x) => Value::VF32(x),
            hw::component::ComponentVal::CvF64(x) => Value::VF64(x),
            hw::component::ComponentVal::CvString(s) => Value::VString(s),
            hw::component::ComponentVal::CvListU8(bs) => Value::VBytes(bs),
            hw::component::ComponentVal::CvOption(None) => Value::VNull,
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

    /// Walk a returned wasmtime arena into portable `Value`s.
    ///
    /// The arena convention: first `m` entries are roots (top-level
    /// return values in declaration order), any additional entries are
    /// scratch nodes referenced from container roots via `u32` arena
    /// indices. See `host:wasmtime/component.func.call`'s docstring in
    /// bindings.rs for the wire contract.
    ///
    /// Per root:
    ///   - Leaf-shaped ComponentVal (primitives, CvString, CvListU8,
    ///     CvOption(None)) → existing `component_val_to_portable_val`.
    ///   - Container-shaped ComponentVal (CvRecord, CvVariant,
    ///     CvOption(Some), CvResult{Ok,Err}(Some), CvList, CvTuple,
    ///     CvEnum, CvFlags, CvListS32/U32/S64/U64/String, CvKvStrings)
    ///     → walk the subtree into a `wasmcm_canonical::ComponentValue`,
    ///     encode as a `wasmcm-value-codec` frame, return as
    ///     `Value::VCanonical(bytes)`.
    ///
    /// A caller decoding on the other side uses
    /// `wasmcm_value_codec::decode_frame` to reconstitute the tree.
    /// Currently a decoder for this flavour lives in
    /// `crates/compose-dynlink-adapter/src/lib.rs`
    /// (`decode_canonical_return`).
    fn arena_results_to_portable(
        arena: &[hw::component::ComponentVal],
        m: usize,
    ) -> Result<Vec<Value>, Error> {
        let mut out = Vec::with_capacity(m);
        for root_idx in 0..m {
            let root = arena.get(root_idx).ok_or_else(|| Error {
                message: format!(
                    "func.call returned {} arena entries but declares {} root results",
                    arena.len(),
                    m,
                ),
                category: ErrorCategory::Internal,
            })?;
            if root_is_container(root) {
                let cv = walk_arena_node(arena, root_idx as u32).map_err(|msg| Error {
                    message: msg,
                    category: ErrorCategory::Internal,
                })?;
                let bytes = wasmcm_value_codec::encode_frame(&[cv]);
                out.push(Value::VCanonical(bytes));
            } else {
                out.push(component_val_to_portable_val(root.clone())?);
            }
        }
        Ok(out)
    }

    fn root_is_container(v: &hw::component::ComponentVal) -> bool {
        use hw::component::ComponentVal as C;
        matches!(
            v,
            C::CvChar(_)
                | C::CvRecord(_)
                | C::CvVariant(_)
                | C::CvOption(Some(_))
                | C::CvResultOk(_)
                | C::CvResultErr(_)
                | C::CvList(_)
                | C::CvTuple(_)
                | C::CvEnum(_)
                | C::CvFlags(_)
                | C::CvListS32(_)
                | C::CvListU32(_)
                | C::CvListS64(_)
                | C::CvListU64(_)
                | C::CvListString(_)
                | C::CvKvStrings(_)
        )
    }

    /// Recursively dereference an arena index into a `ComponentValue`.
    ///
    /// Bounded recursion — a well-formed wasmtime arena is a DAG whose
    /// depth matches the WIT return type. Malformed inputs (out-of-range
    /// indices, cycles) surface as `Err(String)` which the caller wraps
    /// into an `Error`.
    fn walk_arena_node(
        arena: &[hw::component::ComponentVal],
        idx: u32,
    ) -> Result<wasmcm_value_codec::ComponentValue, String> {
        use hw::component::ComponentVal as C;
        use std::boxed::Box;
        use std::sync::Arc;
        use wasmcm_value_codec::ComponentValue as V;

        let node = arena.get(idx as usize).ok_or_else(|| {
            format!(
                "arena index {idx} out of range (arena has {} entries)",
                arena.len()
            )
        })?;
        Ok(match node.clone() {
            C::CvBool(b) => V::Bool(b),
            C::CvS8(x) => V::S8(x),
            C::CvS16(x) => V::S16(x),
            C::CvS32(x) => V::S32(x),
            C::CvS64(x) => V::S64(x),
            C::CvU8(x) => V::U8(x),
            C::CvU16(x) => V::U16(x),
            C::CvU32(x) => V::U32(x),
            C::CvU64(x) => V::U64(x),
            C::CvF32(x) => V::F32(x),
            C::CvF64(x) => V::F64(x),
            C::CvChar(c) => V::Char(c),
            C::CvString(s) => V::Str(s),
            C::CvListU8(bs) => V::Bytes(Arc::from(bs.into_boxed_slice())),
            C::CvListS32(vs) => V::List(vs.into_iter().map(V::S32).collect()),
            C::CvListU32(vs) => V::List(vs.into_iter().map(V::U32).collect()),
            C::CvListS64(vs) => V::List(vs.into_iter().map(V::S64).collect()),
            C::CvListU64(vs) => V::List(vs.into_iter().map(V::U64).collect()),
            C::CvListString(vs) => V::List(vs.into_iter().map(V::Str).collect()),
            C::CvKvStrings(vs) => {
                // list<tuple<string,string>> encoded as a flat 2n array.
                if vs.len() % 2 != 0 {
                    return Err(format!(
                        "kv-strings has odd length {}; must be pairs",
                        vs.len()
                    ));
                }
                let mut out = Vec::with_capacity(vs.len() / 2);
                let mut it = vs.into_iter();
                while let (Some(k), Some(val)) = (it.next(), it.next()) {
                    out.push(V::Tuple(vec![V::Str(k), V::Str(val)]));
                }
                V::List(out)
            }
            C::CvList(indices) => {
                let mut elems = Vec::with_capacity(indices.len());
                for i in indices {
                    elems.push(walk_arena_node(arena, i)?);
                }
                V::List(elems)
            }
            C::CvTuple(indices) => {
                let mut elems = Vec::with_capacity(indices.len());
                for i in indices {
                    elems.push(walk_arena_node(arena, i)?);
                }
                V::Tuple(elems)
            }
            C::CvRecord(fields) => {
                let mut out = Vec::with_capacity(fields.len());
                for f in fields {
                    out.push((f.name, walk_arena_node(arena, f.value)?));
                }
                V::Record(out)
            }
            C::CvVariant(vn) => {
                let payload = match vn.payload {
                    None => None,
                    Some(i) => Some(Box::new(walk_arena_node(arena, i)?)),
                };
                V::Variant {
                    case: vn.case,
                    case_index: 0,
                    payload,
                }
            }
            C::CvOption(None) => V::Option(None),
            C::CvOption(Some(i)) => V::Option(Some(Box::new(walk_arena_node(arena, i)?))),
            C::CvResultOk(None) => V::Result(Ok(None)),
            C::CvResultOk(Some(i)) => V::Result(Ok(Some(Box::new(walk_arena_node(arena, i)?)))),
            C::CvResultErr(None) => V::Result(Err(None)),
            C::CvResultErr(Some(i)) => V::Result(Err(Some(Box::new(walk_arena_node(arena, i)?)))),
            C::CvEnum(case) => V::Enum {
                case,
                case_index: 0,
            },
            C::CvFlags(names) => V::Flags(names),
        })
    }

    // wasmos:runtime/timers — sleep primitives.
    //
    // Stubbed as Unsupported: host:wasmtime doesn't currently expose a sleep
    // primitive. Real impl needs either a new host:wasmtime/timers WIT with
    // sleep-for-nanos (then wasmos-runtime library provides via
    // tokio::time::sleep), OR routing through host:wasmtime/interrupt's
    // epoch machinery. Follow-up per docs/wasip3-plan.md §5.4 discussion.
    impl TimersGuest for Component {
        fn wait_for_nanos(_nanos: u64) -> Result<(), Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message:
                    "wasmos:runtime/timers: adapter-wasmtime lacks a host-side sleep primitive; \
                      needs host:wasmtime/timers WIT extension (follow-up)"
                        .into(),
            })
        }
        fn wait_until_nanos(_deadline_monotonic_ns: u64) -> Result<(), Error> {
            Err(Error {
                category: ErrorCategory::Unsupported,
                message:
                    "wasmos:runtime/timers: adapter-wasmtime lacks a host-side sleep primitive; \
                      needs host:wasmtime/timers WIT extension (follow-up)"
                        .into(),
            })
        }
    }

    // wasmos:runtime/http — buffered HTTP capability per ADR-0003.
    //
    // Delegates to the ADR-0004 Layer-1 `wasmos:host/http` primitive that
    // every wasm-cm host (including wasmtime, via wasmos-runtime's
    // reqwest-blocking Host impl) provides natively. Same delegation shape
    // adapter-wasm-cm uses — the Layer-2 impl is a thin bindings-only
    // translation:
    //
    //  * enforce the ADR-0003 §MVP 16 MiB body cap on both directions,
    //  * substitute the 30s default timeout when the caller passes 0,
    //  * pass the request through to `host_http::fetch`.
    //
    // The error types on both sides alias back to
    // `tegmentum:common/errors::error` in wit-bindgen, so `?` propagates
    // with no arm-mapping. Bytes-for-bytes headers/body — no reshaping.
    //
    // Chose `wasmos:host/http` (option a in the follow-on note) over a new
    // `host:wasmtime/http` primitive so this adapter's HTTP surface stays
    // interchangeable with adapter-wasm-cm's: any host that satisfies
    // `wasmos:host/http` (per ADR-0004) satisfies adapter-wasmtime's
    // HTTP import, and there is no wasmtime-specific HTTP behaviour worth
    // growing a bespoke `host:wasmtime/http` primitive for.

    /// Default end-to-end HTTP timeout when the caller passes 0. Matches
    /// the ADR-0003 §MVP ceiling and adapter-wasm-cm's default.
    const DEFAULT_HTTP_TIMEOUT_NANOS: u64 = 30_000_000_000;

    /// Body-size ceiling for both request and response in the buffered
    /// MVP. Streaming lifts this in the follow-up capability sibling
    /// (ADR-0003 §Streaming, not wired on adapter-wasmtime yet).
    const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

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

    bindings::export!(Component with_types_in bindings);
} // mod component
