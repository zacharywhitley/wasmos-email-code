//! `wasmcm-host-wasmtime-native` — the ADR-014 **native** Wasmtime
//! provider.
//!
//! # Position in the ADR-014 taxonomy
//!
//! ```text
//!                             Application
//!                                 |
//!                            WasmCM API
//!                                 |
//!                          ComponentRuntime  (wasmcm-runtime-api)
//!                                 |
//!                 +---------------+----------------+
//!                 |                                |
//!                 v                                v
//!         Native providers                  Portable providers
//!         (THIS CRATE — wasmtime-native)    (hosts/wasmtime-core, ...)
//!                 |
//!                 v
//!         wasmtime::component::*
//!                 ^
//!                 |
//!           THIS CRATE owns:
//!             wasmtime::Engine  (component-model feature ON)
//!             wasmtime::Store<HostState>
//!             wasmtime::component::Linker<HostState>
//!             Mutex<Vec<wasmtime::component::Component>>   (compile output)
//!             Vec<wasmtime::component::Instance>           (instantiate output)
//! ```
//!
//! Wasmtime owns Component Model semantics; WasmCM does not. The
//! `component-model` cargo feature is deliberately **ON** here — the
//! opposite of `hosts/wasmtime-core`, which keeps it OFF to avoid
//! nesting WasmCM's runtime-guest inside another native CM boundary
//! (ADR-014 §Never-nest invariant).
//!
//! # Composition over `hosts/rust-cm`
//!
//! [`hosts/rust-cm`](../../hosts/rust-cm/) is a low-level utility
//! crate: it installs the `wasmcm:host/core-engine` WIT interface on
//! a `wasmtime::component::Linker` via wit-bindgen. This crate is the
//! ADR-014 object-owning wrapper — it holds the Engine/Store/Linker
//! and hands back the `ComponentRuntime` trait. Consumers that also
//! need the wit-bindgen linker installer call
//! [`wasmcm_cm_host::add_to_linker`] against
//! [`WasmtimeNativeComponentRuntime::linker_mut`].
//!
//! # Trait-body status
//!
//! - `describe()` returns the real `wasmtime-native` [`ProviderInfo`].
//! - `compile` — **real body**: `Component::from_binary(&engine, bytes)`.
//! - `instantiate` — **real body**: `Linker::instantiate` against the
//!   owned store. An empty [`ImportBag`] links cleanly; a non-empty bag
//!   surfaces `WasmtimeNativeError::Unsupported` with a specific
//!   diagnostic pointing at [`WasmtimeNativeComponentRuntime::linker_mut`] (translation from
//!   `ImportBag` to `Linker::instance(..)` calls is not yet wired).
//! - `get_export` — **real body**: `Instance::get_func`.
//! - `call` — **real body** for the scalar-arg / string-arg case,
//!   using `wasmtime::component::Val` and `Func::call`. Aggregate arms
//!   that hit code paths this provider does not yet translate to
//!   `Val` land as `WasmtimeNativeError::Unsupported` with a specific
//!   diagnostic naming the arm.
//!
//! [`wasmcm_cm_host::add_to_linker`]: wasmcm_cm_host::add_to_linker

#![deny(unsafe_code)]

use std::sync::{Arc, Mutex};

use wasmcm_runtime_api::{
    ComponentRuntime, ComponentValue, ImportBag, ProviderInfo, ProviderKind,
    COMPONENT_RUNTIME_WIT_VERSION,
};
use wasmtime::component::{Component, Func, Instance, Linker, Val};
use wasmtime::{Config, Engine, Store};

/// Store state carried by the native provider.
///
/// Kept as an empty marker for the Phase-4 skeleton. When
/// [`ComponentRuntime::get_export`] and [`ComponentRuntime::call`]
/// grow real bodies, this is where a
/// [`wasmtime::component::ResourceTable`] or wit-bindgen-style view
/// state would live. Composition with `hosts/rust-cm`'s
/// [`CoreEngineView`] trait is deliberately left to the caller —
/// the native provider does not force a particular store-state shape
/// on consumers.
///
/// [`CoreEngineView`]: wasmcm_cm_host::CoreEngineView
#[derive(Default)]
pub struct HostState {
    _phase4: (),
}

/// The ADR-014 `wasmtime-native` provider — thin delegating wrapper
/// over `wasmtime::component::*` for a runtime that implements the
/// Component Model natively.
///
/// Owns four wasmtime surfaces:
///
/// 1. **[`Engine`]** — the wasmtime engine configured with the
///    `component-model` feature ON.
/// 2. **[`Store<HostState>`]** — the single store all instantiations
///    run in. Held behind an `Arc<Mutex<_>>` so `&self` methods can
///    borrow it (`compile` does not need the store; `instantiate`
///    does).
/// 3. **[`Linker<HostState>`]** — the linker that satisfies component
///    imports at [`ComponentRuntime::instantiate`] time. Exposed via
///    [`Self::linker_mut`] for callers that want to install additional
///    host functions (e.g. `hosts/rust-cm`'s
///    [`add_to_linker`]).
/// 4. **Component / Instance storage** — components live behind a
///    [`Mutex`] to satisfy the trait's `&self` compile signature;
///    instances live on a plain [`Vec`] since [`ComponentRuntime::instantiate`]
///    takes `&mut self`. Both are indexed by opaque handle types so
///    the trait's associated types stay engine-agnostic per the
///    [`ComponentRuntime`] boundary rules.
///
/// [`add_to_linker`]: wasmcm_cm_host::add_to_linker
pub struct WasmtimeNativeComponentRuntime {
    engine: Engine,
    store: Arc<Mutex<Store<HostState>>>,
    linker: Linker<HostState>,
    /// Compiled components, addressed by [`WasmtimeNativeComponentHandle`]
    /// index. Behind a [`Mutex`] because [`ComponentRuntime::compile`]
    /// takes `&self`.
    components: Mutex<Vec<Component>>,
    /// Instantiated components, addressed by
    /// [`WasmtimeNativeInstanceHandle`] index.
    instances: Vec<Instance>,
}

/// Opaque handle for a compiled component.
///
/// Constructed by [`ComponentRuntime::compile`]; opaque to consumers
/// per the ADR-014 boundary rules. Internally an index into the
/// provider's `components` [`Vec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmtimeNativeComponentHandle(usize);

/// Opaque handle for an instantiated component.
///
/// Constructed by [`ComponentRuntime::instantiate`]; opaque to
/// consumers. Internally an index into the provider's `instances`
/// [`Vec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmtimeNativeInstanceHandle(usize);

/// Opaque handle for an exported component function. Carries the
/// resolved [`Func`] plus the owning instance index for diagnostics.
#[derive(Clone)]
pub struct WasmtimeNativeFuncHandle {
    #[allow(dead_code)]
    instance_idx: usize,
    func: Func,
}

/// Failure enum for [`WasmtimeNativeComponentRuntime`].
///
/// Setup surfaces at `new()`; wasmtime compile / instantiate errors
/// surface at the corresponding trait methods; the two stubbed
/// methods return [`WasmtimeNativeError::Unsupported`] with a
/// diagnostic in the same wording pattern as
/// [`wasmcm_host_wasmtime_core`]'s Phase-3 stubs.
///
/// [`wasmcm_host_wasmtime_core`]: https://docs.rs/wasmcm-host-wasmtime-core
#[derive(thiserror::Error, Debug)]
pub enum WasmtimeNativeError {
    /// Wasmtime engine setup failed at [`WasmtimeNativeComponentRuntime::new`].
    #[error("wasmtime-native provider setup failed: {0}")]
    Setup(String),

    /// `Component::from_binary` rejected the input bytes.
    #[error("wasmtime-native compile: {0}")]
    Compile(String),

    /// `Linker::instantiate` rejected the compiled component (unresolved
    /// imports, type mismatch, or trap during start).
    #[error("wasmtime-native instantiate: {0}")]
    Instantiate(String),

    /// The supplied handle does not correspond to a component/instance
    /// this provider ever produced. Symptom of handle mixing between
    /// providers.
    #[error("wasmtime-native invalid handle: {0}")]
    InvalidHandle(String),

    /// The provider's internal store / components lock was poisoned by
    /// a previous panic. Non-recoverable for this instance.
    #[error("wasmtime-native lock poisoned: {0}")]
    LockPoisoned(&'static str),

    /// A trait method that is still a Phase-4 stub was called. The
    /// payload names the method and points at the interim path.
    #[error("wasmtime-native: {0}")]
    Unsupported(String),
}

impl WasmtimeNativeComponentRuntime {
    /// Construct a fresh provider.
    ///
    /// Configures the wasmtime `Engine` with the `component-model`
    /// feature enabled and initialises an empty `Linker` +
    /// `Store<HostState>`. Component / instance storage starts empty;
    /// [`ComponentRuntime::compile`] and [`ComponentRuntime::instantiate`]
    /// populate it.
    ///
    /// # Errors
    ///
    /// Returns [`WasmtimeNativeError::Setup`] if the wasmtime `Engine`
    /// fails to construct with the required feature set.
    pub fn new() -> Result<Self, WasmtimeNativeError> {
        let mut cfg = Config::new();
        cfg.wasm_component_model(true);
        let engine = Engine::new(&cfg).map_err(|e| WasmtimeNativeError::Setup(e.to_string()))?;
        let linker: Linker<HostState> = Linker::new(&engine);
        let store = Store::new(&engine, HostState::default());
        Ok(Self {
            engine,
            store: Arc::new(Mutex::new(store)),
            linker,
            components: Mutex::new(Vec::new()),
            instances: Vec::new(),
        })
    }

    /// Borrow the wasmtime [`Engine`] this provider was constructed
    /// with.
    ///
    /// Provided for callers that want to compile ancillary modules
    /// (e.g. component-adjacent Core Wasm helpers) against the same
    /// engine, or to feed the engine into `hosts/rust-cm`'s
    /// wit-bindgen linker installer.
    #[must_use]
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Borrow the wasmtime [`Linker`] mutably.
    ///
    /// Escape hatch for callers that want to install additional host
    /// functions on the linker before instantiation — including
    /// composing with `hosts/rust-cm`'s
    /// [`wasmcm_cm_host::add_to_linker`], which installs the
    /// `wasmcm:host/core-engine` WIT interface. Backend details stay
    /// below the HAL per ADR-014 §Design principles; this mutator is
    /// the deliberate opt-in.
    pub fn linker_mut(&mut self) -> &mut Linker<HostState> {
        &mut self.linker
    }

    /// Borrow the shared [`Store`] handle.
    ///
    /// Returned as an `Arc<Mutex<...>>` because the store is shared
    /// between all instances the provider produces (a single store
    /// per provider instance is the wasmtime idiom for one linked-
    /// together component graph). Callers that want to inspect store
    /// contents or drive typed-func accessors on an instance lock
    /// this themselves. Prefer going through the trait surface once
    /// [`ComponentRuntime::call`] leaves its Phase-4 stub.
    #[must_use]
    pub fn store(&self) -> Arc<Mutex<Store<HostState>>> {
        Arc::clone(&self.store)
    }

    /// Look up the raw wasmtime [`Instance`] behind a handle.
    ///
    /// Provided for callers that need to reach through to the
    /// wasmtime `Instance` API while [`ComponentRuntime::get_export`]
    /// and [`ComponentRuntime::call`] are still Phase-4 stubs. Pair
    /// with [`Self::store`] to invoke exports the wasmtime-typed way.
    ///
    /// # Errors
    ///
    /// [`WasmtimeNativeError::InvalidHandle`] if the handle does not
    /// index into this provider's instance storage.
    pub fn instance(
        &self,
        handle: &WasmtimeNativeInstanceHandle,
    ) -> Result<Instance, WasmtimeNativeError> {
        self.instances.get(handle.0).copied().ok_or_else(|| {
            WasmtimeNativeError::InvalidHandle(format!(
                "instance handle {} is not present in this provider — did it \
                 come from a different WasmtimeNativeComponentRuntime?",
                handle.0
            ))
        })
    }
}

impl ComponentRuntime for WasmtimeNativeComponentRuntime {
    type ComponentHandle = WasmtimeNativeComponentHandle;
    type InstanceHandle = WasmtimeNativeInstanceHandle;
    type FuncHandle = WasmtimeNativeFuncHandle;
    type Error = WasmtimeNativeError;

    fn describe(&self) -> ProviderInfo {
        ProviderInfo {
            name: "wasmtime-native",
            kind: ProviderKind::Native,
            // Native providers do not sit above a Core HAL — the whole
            // point of the native path is that wasmtime owns CM
            // semantics natively. Always None per the ADR-014
            // ProviderInfo contract.
            core_runtime: None,
            wit_version: COMPONENT_RUNTIME_WIT_VERSION,
        }
    }

    fn compile(&self, bytes: &[u8]) -> Result<Self::ComponentHandle, Self::Error> {
        // Flagship native-path capability — real body, not a stub.
        // `Component::from_binary` is the canonical wasmtime CM entry
        // point; any acceptance/rejection here matches what a
        // consumer using `wasmtime::component::*` directly would see.
        let component = Component::from_binary(&self.engine, bytes)
            .map_err(|e| WasmtimeNativeError::Compile(e.to_string()))?;
        let mut components = self
            .components
            .lock()
            .map_err(|_| WasmtimeNativeError::LockPoisoned("components"))?;
        components.push(component);
        Ok(WasmtimeNativeComponentHandle(components.len() - 1))
    }

    fn instantiate(
        &mut self,
        component: &Self::ComponentHandle,
        imports: &ImportBag,
    ) -> Result<Self::InstanceHandle, Self::Error> {
        // Flagship native-path capability — real body, not a stub.
        // Empty ImportBag: linker-satisfied instantiation. Non-empty
        // ImportBag: not yet wired (the translation from ImportBag
        // entries to `Linker::instance(..).func_new(..)` / instance
        // exports needs a stable per-provider ref table); callers
        // pre-populate imports via `linker_mut()` in the meantime.
        if !imports.is_empty() {
            return Err(WasmtimeNativeError::Unsupported(format!(
                "ComponentRuntime::instantiate on wasmtime-native does not yet \
                 translate a non-empty ImportBag into wasmtime linker entries \
                 (bag carries {} entry(ies)); satisfy the component's imports \
                 through `linker_mut()` before calling instantiate",
                imports.len(),
            )));
        }
        let comp = {
            let components = self
                .components
                .lock()
                .map_err(|_| WasmtimeNativeError::LockPoisoned("components"))?;
            components.get(component.0).cloned().ok_or_else(|| {
                WasmtimeNativeError::InvalidHandle(format!(
                    "component handle {} is not present in this provider — did it \
                         come from a different WasmtimeNativeComponentRuntime?",
                    component.0
                ))
            })?
        };
        let instance = {
            let mut store = self
                .store
                .lock()
                .map_err(|_| WasmtimeNativeError::LockPoisoned("store"))?;
            self.linker
                .instantiate(&mut *store, &comp)
                .map_err(|e| WasmtimeNativeError::Instantiate(e.to_string()))?
        };
        self.instances.push(instance);
        Ok(WasmtimeNativeInstanceHandle(self.instances.len() - 1))
    }

    fn get_export(
        &self,
        instance: &Self::InstanceHandle,
        name: &str,
    ) -> Result<Self::FuncHandle, Self::Error> {
        // Real body — resolve the export against wasmtime's component
        // instance. `Instance::get_func` needs `&mut Store`; we lock
        // the shared store for the lookup only.
        let inst = self.instance(instance)?;
        let mut store = self
            .store
            .lock()
            .map_err(|_| WasmtimeNativeError::LockPoisoned("store"))?;
        let func = inst.get_func(&mut *store, name).ok_or_else(|| {
            WasmtimeNativeError::InvalidHandle(format!(
                "component export '{name}' not found on wasmtime-native instance #{}",
                instance.0
            ))
        })?;
        Ok(WasmtimeNativeFuncHandle {
            instance_idx: instance.0,
            func,
        })
    }

    fn call(
        &mut self,
        f: &Self::FuncHandle,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, Self::Error> {
        // Real body — translate args to wasmtime::component::Val, call
        // the func, translate results back. Complex aggregate arms
        // fall through to Unsupported with a specific diagnostic.
        let mut wasmtime_args: Vec<Val> = Vec::with_capacity(args.len());
        for (idx, arg) in args.iter().enumerate() {
            wasmtime_args.push(api_to_val(arg).map_err(|why| {
                WasmtimeNativeError::Unsupported(format!(
                    "arg #{idx} ({kind}) cannot be lowered through the \
                     wasmtime-native ComponentRuntime::call path: {why}",
                    kind = arg.kind_str(),
                ))
            })?);
        }

        let mut store = self
            .store
            .lock()
            .map_err(|_| WasmtimeNativeError::LockPoisoned("store"))?;
        // wasmtime requires the caller to size the results buffer to
        // the func's declared result arity — query the func type,
        // then invoke.
        let result_arity = f.func.ty(&mut *store).results().len();
        let mut wasmtime_results: Vec<Val> = core::iter::repeat_with(|| Val::Bool(false))
            .take(result_arity)
            .collect();
        f.func
            .call(&mut *store, &wasmtime_args, &mut wasmtime_results)
            .map_err(|e| WasmtimeNativeError::Instantiate(format!("Func::call: {e}")))?;
        // Post-return is auto-handled in wasmtime 47 (see the
        // deprecation note on Func::post_return); nothing to fire
        // manually here.
        drop(store);

        let mut out = Vec::with_capacity(wasmtime_results.len());
        for (idx, r) in wasmtime_results.iter().enumerate() {
            out.push(val_to_api(r).map_err(|why| {
                WasmtimeNativeError::Unsupported(format!(
                    "result #{idx} cannot be lifted through the \
                     wasmtime-native ComponentRuntime::call path: {why}",
                ))
            })?);
        }
        Ok(out)
    }
}

/// Translate an API-side [`ComponentValue`] into a
/// [`wasmtime::component::Val`].
///
/// Scalar arms are direct; string / list / record / tuple / variant /
/// enum / option / result / flags are supported. Resource handles
/// (own/borrow) refuse — a caller cannot mint one across the trait
/// boundary today.
fn api_to_val(v: &ComponentValue) -> Result<Val, &'static str> {
    Ok(match v {
        ComponentValue::Bool(x) => Val::Bool(*x),
        ComponentValue::S8(x) => Val::S8(*x),
        ComponentValue::U8(x) => Val::U8(*x),
        ComponentValue::S16(x) => Val::S16(*x),
        ComponentValue::U16(x) => Val::U16(*x),
        ComponentValue::S32(x) => Val::S32(*x),
        ComponentValue::U32(x) => Val::U32(*x),
        ComponentValue::S64(x) => Val::S64(*x),
        ComponentValue::U64(x) => Val::U64(*x),
        ComponentValue::F32(x) => Val::Float32(*x),
        ComponentValue::F64(x) => Val::Float64(*x),
        ComponentValue::Char(x) => Val::Char(*x),
        ComponentValue::String(x) => Val::String(x.clone()),
        ComponentValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(api_to_val(item)?);
            }
            Val::List(out)
        }
        ComponentValue::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), api_to_val(val)?));
            }
            Val::Record(out)
        }
        ComponentValue::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(api_to_val(item)?);
            }
            Val::Tuple(out)
        }
        ComponentValue::Variant { case, payload, .. } => {
            let payload = match payload {
                Some(p) => Some(Box::new(api_to_val(p)?)),
                None => None,
            };
            Val::Variant(case.clone(), payload)
        }
        ComponentValue::Enum { case, .. } => Val::Enum(case.clone()),
        ComponentValue::Option(inner) => match inner {
            Some(p) => Val::Option(Some(Box::new(api_to_val(p)?))),
            None => Val::Option(None),
        },
        ComponentValue::Result(r) => {
            let mapped = match r {
                Ok(Some(p)) => Ok(Some(Box::new(api_to_val(p)?))),
                Ok(None) => Ok(None),
                Err(Some(p)) => Err(Some(Box::new(api_to_val(p)?))),
                Err(None) => Err(None),
            };
            Val::Result(mapped)
        }
        ComponentValue::Flags(labels) => Val::Flags(labels.clone()),
        ComponentValue::Own(_) | ComponentValue::Borrow(_) => {
            return Err(
                "resource handles (own/borrow) cannot be minted by a caller — the \
                        wasmtime-native provider produces them only through actual export \
                        return values",
            );
        }
        _ => {
            return Err(
                "unrecognized ComponentValue arm — new non_exhaustive variants \
                        require an explicit lowering rule",
            );
        }
    })
}

/// Translate a [`wasmtime::component::Val`] back to an API-side
/// [`ComponentValue`]. Enum discriminant recovery is best-effort —
/// wasmtime's `Val::Enum` carries only the case label, not its index;
/// the API-side arm requires both. This function reports the label and
/// stamps `case_index: u32::MAX` as a sentinel — callers that need the
/// exact wire discriminant should keep a WIT-side lookup table.
fn val_to_api(v: &Val) -> Result<ComponentValue, &'static str> {
    Ok(match v {
        Val::Bool(x) => ComponentValue::Bool(*x),
        Val::S8(x) => ComponentValue::S8(*x),
        Val::U8(x) => ComponentValue::U8(*x),
        Val::S16(x) => ComponentValue::S16(*x),
        Val::U16(x) => ComponentValue::U16(*x),
        Val::S32(x) => ComponentValue::S32(*x),
        Val::U32(x) => ComponentValue::U32(*x),
        Val::S64(x) => ComponentValue::S64(*x),
        Val::U64(x) => ComponentValue::U64(*x),
        Val::Float32(x) => ComponentValue::F32(*x),
        Val::Float64(x) => ComponentValue::F64(*x),
        Val::Char(x) => ComponentValue::Char(*x),
        Val::String(x) => ComponentValue::String(x.clone()),
        Val::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(val_to_api(item)?);
            }
            ComponentValue::List(out)
        }
        Val::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), val_to_api(val)?));
            }
            ComponentValue::Record(out)
        }
        Val::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(val_to_api(item)?);
            }
            ComponentValue::Tuple(out)
        }
        Val::Variant(case, payload) => {
            let payload = match payload {
                Some(p) => Some(Box::new(val_to_api(p)?)),
                None => None,
            };
            ComponentValue::Variant {
                case: case.clone(),
                case_index: u32::MAX,
                payload,
            }
        }
        Val::Enum(case) => ComponentValue::Enum {
            case: case.clone(),
            case_index: u32::MAX,
        },
        Val::Option(inner) => match inner {
            Some(p) => ComponentValue::Option(Some(Box::new(val_to_api(p)?))),
            None => ComponentValue::Option(None),
        },
        Val::Result(r) => {
            let mapped = match r {
                Ok(Some(p)) => Ok(Some(Box::new(val_to_api(p)?))),
                Ok(None) => Ok(None),
                Err(Some(p)) => Err(Some(Box::new(val_to_api(p)?))),
                Err(None) => Err(None),
            };
            ComponentValue::Result(mapped)
        }
        Val::Flags(labels) => ComponentValue::Flags(labels.clone()),
        Val::Resource(_) => {
            return Err(
                "resource handles in results are not yet mapped through the \
                        wasmtime-native ComponentRuntime::call boundary",
            );
        }
        _ => {
            return Err(
                "unrecognized wasmtime::component::Val arm — future wasmtime \
                        releases may add variants requiring an explicit lifting rule",
            );
        }
    })
}

/// Version string — matches `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time guard: WasmtimeNativeComponentRuntime satisfies
    // ComponentRuntime. Integration tests in `tests/` exercise the
    // real describe() / compile / instantiate path.
    #[allow(dead_code)]
    fn _assert_impls_component_runtime() {
        fn requires_component_runtime<T: ComponentRuntime>() {}
        requires_component_runtime::<WasmtimeNativeComponentRuntime>();
    }

    #[test]
    fn describe_returns_wasmtime_native_provider_info() {
        let rt = WasmtimeNativeComponentRuntime::new().expect("provider setup");
        let info = rt.describe();
        assert_eq!(info.name, "wasmtime-native");
        assert_eq!(info.kind, ProviderKind::Native);
        assert_eq!(info.core_runtime, None);
        assert_eq!(info.wit_version, COMPONENT_RUNTIME_WIT_VERSION);
    }
}
