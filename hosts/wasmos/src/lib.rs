//! ADR-014 **wasmos-backed** ComponentRuntime provider.
//!
//! Third provider alongside `wasmtime-native` +
//! `wasmcm-portable`. Delegates the CM operations
//! ([`ComponentRuntime::compile`] / [`instantiate`] /
//! [`get_export`] / [`call`]) to a boxed
//! [`wasmos_runtime_api::Runtime`] — a runtime-independent
//! contract that today has wasmtime v48, wasmtime edge, and
//! WAMR adapter implementations, with more (browser, native
//! embedded) planned.
//!
//! ## Why this crate exists
//!
//! ADR-0029 §7.1 exists to eliminate direct wasmtime coupling
//! from wasmos-adjacent consumer crates. `wasm-cm`'s
//! `wasmtime-native` provider is the primary such coupling in
//! wasm-cm today — it's direct `wasmtime::component::*` calls
//! all the way down. Adding this crate as a peer provider lets
//! consumers pick per-workload:
//!
//! - `wasmcm-host-wasmtime-native` — tightest wasmtime
//!   integration; direct `wasmtime::Store<T>` + `Linker`
//!   access.
//! - `wasmcm-host-wasmos` — indirect via
//!   `wasmos-runtime-api::Runtime`; runtime-swappable. A
//!   future WAMR / browser wasmos adapter that grows the
//!   CM primitive backs the same wasm-cm consumers
//!   unchanged.
//!
//! ## Sessions landed
//!
//! **Session 1 (Phase 6.8.a):**
//!
//! * [`ComponentRuntime::compile`] — full pass-through to
//!   [`wasmos_runtime_api::Runtime::compile_component`].
//! * [`ComponentRuntime::instantiate`] — empty [`ImportBag`]
//!   supported (linker-satisfied instantiation). Non-empty
//!   `ImportBag` returns [`WasmosError::Unsupported`] —
//!   Session-2b's wiring target (see below).
//! * ComponentValue marshalling — scalar + aggregate (bool,
//!   ints, floats, char, string, list, record, tuple,
//!   variant, enum, option, result, flags) via
//!   `api_to_wasmos` / `wasmos_to_api`. Resource handles
//!   (`own`/`borrow`) refuse — same rationale as the
//!   `wasmtime-native` provider.
//!
//! **Session 2a (Phase 6.8.a follow-up, LANDED 2026-08-30):**
//!
//! * [`ComponentRuntime::get_export`] + [`ComponentRuntime::call`]
//!   fully wired. Per-instance [`Mutex<InstanceCell>`] holds
//!   the [`Instance`] + a `HashMap<String, ExportHandle>`
//!   cache; `get_export(&self)` locks + calls
//!   [`wasmos_runtime_api::Instance::get_export`] on cache
//!   miss + returns the cached handle on hit;
//!   `call(&mut, &f, args)` looks up the cell + calls
//!   [`wasmos_runtime_api::Instance::call_export_handle`].
//!   The Session-1 escape hatch `call_export_by_name`
//!   remains as a convenience but the trait's own methods
//!   are now the primary path.
//!
//! **Session 2b (Phase 6.8.a follow-up, LANDED 2026-08-30):**
//!
//! * `ImportBag` → wasmos [`HostImports`] / [`ExecutionContext`]
//!   translation. Each of the four import shapes handled
//!   explicitly:
//!     - `HostCallback` — bridged via a
//!       [`HostCallbackAdapter`] newtype that implements
//!       wasmos's [`HostCall`] trait. The func_idx → method
//!       name mapping the bridge needs comes from a
//!       caller-supplied per-interface method table
//!       registered via [`WasmosComponentRuntime::register_interface_methods`].
//!     - `RuntimeInstance` — [`WasmosError::Unsupported`]
//!       naming the "cross-provider instance linking" gap.
//!       wasmos's HostImports registers callbacks, not
//!       instance-to-instance wire; a wasm-cm-side protocol
//!       for that is out of scope for the wasmos provider.
//!     - `WasmtimeInstance` — [`WasmosError::Unsupported`]
//!       naming the feature-gate; wasmos-native provider
//!       deliberately doesn't handle the wasmtime escape
//!       hatch.
//!     - Value-typed imports (component-level
//!       `import "foo": u32`) — [`WasmosError::Unsupported`]
//!       naming the model gap; wasmos doesn't yet expose
//!       component-level value imports through
//!       `ExecutionContext`.
//! * Callers who want to wire wasmos-native HostImports
//!   directly (bypassing ImportBag entirely) use
//!   [`WasmosComponentRuntime::register_host_imports`]. The
//!   provider merges the registered HostImports with any
//!   HostCallback-translated ones from the ImportBag at
//!   instantiate time.
//!
//! ## Sync-over-async bridging
//!
//! The `ComponentRuntime` trait is sync; the wasmos `Runtime`
//! trait is async. [`WasmosComponentRuntime`] owns a
//! `tokio::runtime::Runtime` at construction time and drives
//! every wasmos call via `runtime.block_on(future)`.
//! Consumers who already run inside a tokio runtime can use
//! [`WasmosComponentRuntime::with_runtime`] to inject a
//! handle instead of owning a fresh runtime.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use tokio::runtime::{Handle, Runtime as TokioRuntime};

use wasmcm_runtime_api::{
    ComponentRuntime, ComponentValue, HostCallbackDispatch, ImportBag, ProviderInfo, ProviderKind,
    SatisfyingSource, COMPONENT_RUNTIME_WIT_VERSION,
};

use wasmos_runtime_api::{
    Bytes, CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, ExportHandle,
    HostCall, HostCallContext, HostImports, Instance, Runtime, RuntimeError, RuntimeResult, Value,
};

// ---------------------------------------------------------------------------
// Provider struct + associated types
// ---------------------------------------------------------------------------

/// ADR-014 wasmos-backed provider. Holds a boxed
/// [`wasmos_runtime_api::Runtime`] + a per-instance handle
/// map (compiled components + instantiated instances). A
/// tokio runtime is owned so the sync `ComponentRuntime`
/// trait methods can `block_on` the async wasmos surface —
/// use [`Self::with_runtime`] to inject an existing tokio
/// runtime handle instead.
pub struct WasmosComponentRuntime {
    runtime: Arc<dyn Runtime>,
    /// tokio handle used to `block_on` the async wasmos
    /// surface. `Owned` when [`Self::new`] constructed a
    /// fresh runtime; `Borrowed` when
    /// [`Self::with_runtime`] injected an existing handle.
    tokio: TokioProvider,
    /// Compiled components addressed by
    /// [`WasmosComponentHandle`] index. `Mutex` because
    /// [`ComponentRuntime::compile`] takes `&self`.
    components: Mutex<Vec<CompiledComponent>>,
    /// Instantiated instances addressed by
    /// [`WasmosInstanceHandle`] index. Each behind its own
    /// [`Mutex`] because [`ComponentRuntime::get_export`]
    /// takes `&self` — the &self / &mut split needs the
    /// mutex to reach through to the underlying
    /// [`Instance`]'s mutable methods.
    instances: Vec<Mutex<InstanceCell>>,
    /// Session 2b — caller-registered method-lists per WIT
    /// interface. Populated via
    /// [`Self::register_interface_methods`]; consulted by
    /// the [`HostCallbackAdapter`] on every guest call to
    /// resolve `method_name → func_idx` for
    /// dispatch. `Arc` so the adapter can hold a cheap
    /// clone alive across the async boundary without
    /// borrowing the provider.
    interface_methods: BTreeMap<String, Arc<Vec<String>>>,
    /// Session 2b — caller-supplied wasmos-native
    /// HostImports. Merged with ImportBag-derived entries
    /// at [`ComponentRuntime::instantiate`] time. Escape
    /// hatch for callers who want to wire wasmos-native
    /// imports without going through wasm-cm's ImportBag
    /// shape.
    host_imports: HostImports,
}

/// Per-instance state: the wasmos [`Instance`] plus a cache
/// of resolved [`ExportHandle`]s keyed by export name. The
/// cache is populated by [`ComponentRuntime::get_export`] on
/// its first call for a given name; subsequent calls return
/// the cached handle without a wasmos round-trip.
///
/// The cell lives inside a [`Mutex`] on the provider so
/// [`ComponentRuntime::get_export`]'s `&self` signature can
/// reach through to the wasmos Instance's `&mut self`
/// methods.
struct InstanceCell {
    instance: Instance,
    /// Cached export handles. First `get_export` for a name
    /// resolves through wasmos; subsequent calls return the
    /// cached handle without another round-trip. Handles are
    /// Arc-backed on the wasmos side — the clone is cheap.
    exports: HashMap<String, ExportHandle>,
}

/// tokio-handle source — an owned fresh runtime vs a
/// borrowed handle from a caller-supplied tokio runtime.
enum TokioProvider {
    /// Fresh multi-thread runtime the provider constructed
    /// at [`WasmosComponentRuntime::new`] time. Dropped
    /// when the provider drops.
    Owned(TokioRuntime),
    /// Handle to an existing runtime the caller supplied
    /// via [`WasmosComponentRuntime::with_runtime`]. The
    /// runtime outlives the provider.
    Borrowed(Handle),
}

impl TokioProvider {
    fn handle(&self) -> Handle {
        match self {
            Self::Owned(rt) => rt.handle().clone(),
            Self::Borrowed(h) => h.clone(),
        }
    }
}

/// Opaque handle for a compiled component. Index into the
/// provider's `components` [`Vec`]. Opaque to consumers per
/// the ADR-014 boundary rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmosComponentHandle(usize);

/// Opaque handle for an instantiated component. Index into
/// the provider's `instances` [`Vec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmosInstanceHandle(usize);

/// Opaque handle for an exported component function. Carries
/// the resolved [`ExportHandle`] plus the owning instance
/// index for diagnostics.
///
/// Session-1: constructed only by Session-2's future
/// [`get_export`] impl — the fields are unused today.
/// `#[allow(dead_code)]` until then rather than deferring the
/// type-shape.
#[derive(Clone)]
#[allow(dead_code)]
pub struct WasmosFuncHandle {
    instance_idx: usize,
    handle: ExportHandle,
}

impl std::fmt::Debug for WasmosFuncHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmosFuncHandle")
            .field("instance_idx", &self.instance_idx)
            .finish_non_exhaustive()
    }
}

/// Failure enum for [`WasmosComponentRuntime`].
///
/// Setup surfaces at `new()`; wasmos compile / instantiate /
/// call errors surface at the corresponding trait methods;
/// the two Session-1-stubbed arms return
/// [`WasmosError::Unsupported`] with a diagnostic in the
/// same wording pattern as [`wasmcm_host_wasmtime_native`]'s
/// Session-1 stubs.
#[derive(thiserror::Error, Debug)]
pub enum WasmosError {
    /// tokio runtime setup failed at
    /// [`WasmosComponentRuntime::new`].
    #[error("wasmos provider setup failed: {0}")]
    Setup(String),

    /// `Runtime::compile_component` rejected the input
    /// bytes.
    #[error("wasmos compile: {0}")]
    Compile(String),

    /// `Runtime::instantiate` rejected the compiled
    /// component (unresolved imports, type mismatch, or
    /// trap during start).
    #[error("wasmos instantiate: {0}")]
    Instantiate(String),

    /// `Instance::call_export_handle` errored (guest trap,
    /// value marshalling failure).
    #[error("wasmos call: {0}")]
    Call(String),

    /// The supplied handle does not correspond to a
    /// component/instance this provider ever produced.
    /// Symptom of handle mixing between providers.
    #[error("wasmos invalid handle: {0}")]
    InvalidHandle(String),

    /// The provider's internal components lock was poisoned
    /// by a previous panic. Non-recoverable for this
    /// instance.
    #[error("wasmos lock poisoned: {0}")]
    LockPoisoned(&'static str),

    /// A trait method that is still a Session-1 stub was
    /// called. The payload names the method and points at
    /// the Session-N follow-up.
    #[error("wasmos: {0}")]
    Unsupported(String),
}

// ---------------------------------------------------------------------------
// Constructors
// ---------------------------------------------------------------------------

impl WasmosComponentRuntime {
    /// Construct a fresh provider that owns a
    /// multi-thread tokio runtime.
    ///
    /// The tokio runtime is used by the provider's sync
    /// trait methods to `block_on` the async wasmos surface.
    /// Consumers that already run inside a tokio runtime
    /// should use [`Self::with_runtime`] instead — nesting
    /// tokio runtimes is a recipe for surprising blocking
    /// behaviour.
    ///
    /// # Errors
    ///
    /// Returns [`WasmosError::Setup`] if the tokio runtime
    /// fails to construct.
    pub fn new(runtime: Arc<dyn Runtime>) -> Result<Self, WasmosError> {
        let tokio =
            TokioRuntime::new().map_err(|e| WasmosError::Setup(format!("tokio runtime: {e}")))?;
        Ok(Self::with_tokio(runtime, TokioProvider::Owned(tokio)))
    }

    fn with_tokio(runtime: Arc<dyn Runtime>, tokio: TokioProvider) -> Self {
        Self {
            runtime,
            tokio,
            components: Mutex::new(Vec::new()),
            instances: Vec::new(),
            interface_methods: BTreeMap::new(),
            host_imports: HostImports::new(),
        }
    }

    /// Session 2b — register the method-list-in-declaration-
    /// order for a WIT interface, so the ImportBag
    /// translation's `HostCallback` bridge can resolve
    /// `method_name → func_idx` at guest-call time.
    ///
    /// wasm-cm's [`SatisfyingSource::HostCallback`] dispatches
    /// by func_idx (0-based position within the interface's
    /// function slots); wasmos's [`HostCall`] dispatches by
    /// method name. This registry is the bridge. The caller
    /// supplies the method-list from their WIT bindings — the
    /// same order the WIT `interface` block declares them in.
    ///
    /// Interfaces without a registered method-list can still
    /// be satisfied via [`Self::register_host_imports`] (the
    /// escape hatch that skips ImportBag translation
    /// entirely).
    ///
    /// The last registration wins for a given interface name
    /// — no error on re-registration.
    pub fn register_interface_methods(
        &mut self,
        iface_name: impl Into<String>,
        method_names: Vec<String>,
    ) -> &mut Self {
        self.interface_methods
            .insert(iface_name.into(), Arc::new(method_names));
        self
    }

    /// Session 2b — register wasmos-native
    /// [`HostImports`] directly. Escape hatch for callers
    /// who already use `wasmos-runtime-api`'s
    /// interface-registration surface and don't want to go
    /// through wasm-cm's `ImportBag` shape.
    ///
    /// The registered HostImports are merged with
    /// ImportBag-derived ones at
    /// [`ComponentRuntime::instantiate`] time — ImportBag
    /// entries WIN on interface-name collision, matching the
    /// "the ImportBag is the caller's most-recent word"
    /// convention.
    pub fn register_host_imports(&mut self, imports: HostImports) -> &mut Self {
        self.host_imports = imports;
        self
    }

    /// Construct a provider that uses the caller's tokio
    /// runtime handle. Appropriate when the caller already
    /// runs inside a tokio runtime — avoids the "nested
    /// runtime" hazard [`Self::new`] would otherwise raise
    /// on the caller's next `block_on`.
    pub fn with_runtime(runtime: Arc<dyn Runtime>, tokio: Handle) -> Self {
        Self::with_tokio(runtime, TokioProvider::Borrowed(tokio))
    }

    /// Convenience: construct a wasmos provider from ANY
    /// runtime type that constructs from
    /// [`RuntimeConfig`]. Under the hood boxes it into
    /// [`Arc<dyn Runtime>`]; forwards to [`Self::new`].
    ///
    /// This is a shortcut for the common flow:
    ///
    /// ```ignore
    /// let rt = WasmtimeV48Runtime::new(RuntimeConfig::default())?;
    /// let provider = WasmosComponentRuntime::from_runtime(rt)?;
    /// ```
    ///
    /// vs the plumbing:
    ///
    /// ```ignore
    /// let rt: Arc<dyn Runtime> = Arc::new(
    ///     WasmtimeV48Runtime::new(RuntimeConfig::default())?
    /// );
    /// let provider = WasmosComponentRuntime::new(rt)?;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`WasmosError::Setup`] if the tokio runtime
    /// fails to construct.
    pub fn from_runtime<R: Runtime>(runtime: R) -> Result<Self, WasmosError> {
        Self::new(Arc::new(runtime))
    }

    /// Access the underlying wasmos [`Runtime`] handle.
    /// Consumers that want to reach into wasmos-specific
    /// capabilities (host imports registration,
    /// preemption, shared memory) use this handle
    /// directly.
    #[must_use]
    pub fn wasmos_runtime(&self) -> &Arc<dyn Runtime> {
        &self.runtime
    }

    /// Access the wasmos [`Instance`] behind a handle
    /// through a locked [`std::sync::MutexGuard`]. Provided
    /// for callers that want to reach through to
    /// wasmos-specific instance methods (e.g.
    /// `call_wasi_command`, `install_preemption_handler`)
    /// while composing with the standard ComponentRuntime
    /// surface.
    ///
    /// The guard blocks any concurrent `get_export` / `call`
    /// on the same instance — release it promptly.
    ///
    /// # Errors
    ///
    /// [`WasmosError::InvalidHandle`] if the handle does
    /// not index into this provider's instance storage.
    /// [`WasmosError::LockPoisoned`] if a previous panic
    /// poisoned the per-instance mutex.
    pub fn with_instance<F, R>(&self, handle: &WasmosInstanceHandle, f: F) -> Result<R, WasmosError>
    where
        F: FnOnce(&mut Instance) -> R,
    {
        let cell = self.instances.get(handle.0).ok_or_else(|| {
            WasmosError::InvalidHandle(format!(
                "instance handle {} is not present in this provider — did it \
                 come from a different WasmosComponentRuntime?",
                handle.0
            ))
        })?;
        let mut guard = cell
            .lock()
            .map_err(|_| WasmosError::LockPoisoned("instance"))?;
        Ok(f(&mut guard.instance))
    }
}

// ---------------------------------------------------------------------------
// ComponentRuntime impl
// ---------------------------------------------------------------------------

impl ComponentRuntime for WasmosComponentRuntime {
    type ComponentHandle = WasmosComponentHandle;
    type InstanceHandle = WasmosInstanceHandle;
    type FuncHandle = WasmosFuncHandle;
    type Error = WasmosError;

    fn describe(&self) -> ProviderInfo {
        ProviderInfo {
            name: "wasmos",
            // ADR-014 provider kinds are Native / Portable.
            // The wasmos provider is architecturally *native*
            // per the ADR-014 taxonomy — its underlying
            // runtime (v48 / edge / WAMR / ...) implements
            // Component Model natively. Wasmos-runtime-api
            // is the adapter layer, not a portable CM
            // implementation.
            kind: ProviderKind::Native,
            core_runtime: None,
            wit_version: COMPONENT_RUNTIME_WIT_VERSION,
        }
    }

    fn compile(&self, bytes: &[u8]) -> Result<Self::ComponentHandle, Self::Error> {
        let source = ComponentSource::Bytes {
            bytes: Bytes::copy_from_slice(bytes),
            name: None,
        };
        let compiled = self
            .tokio
            .handle()
            .block_on(
                self.runtime
                    .compile_component(source, CompileOptions::default()),
            )
            .map_err(|e| WasmosError::Compile(e.to_string()))?;
        let mut components = self
            .components
            .lock()
            .map_err(|_| WasmosError::LockPoisoned("components"))?;
        components.push(compiled);
        Ok(WasmosComponentHandle(components.len() - 1))
    }

    fn instantiate(
        &mut self,
        component: &Self::ComponentHandle,
        imports: &ImportBag,
    ) -> Result<Self::InstanceHandle, Self::Error> {
        // Session 2b: translate the ImportBag into wasmos
        // HostImports where possible; surface an actionable
        // Unsupported for the shapes that don't have a
        // wasmos equivalent today.
        //
        // Start from the caller-registered wasmos-native
        // HostImports (via `register_host_imports`) so a
        // caller who wants to bypass the bag entirely can.
        // ImportBag-derived entries then win on interface-
        // name collision (bag is the more recent word).
        let mut merged = self.host_imports.clone();
        merged = translate_import_bag(imports, &self.interface_methods, merged)?;

        let compiled = {
            let components = self
                .components
                .lock()
                .map_err(|_| WasmosError::LockPoisoned("components"))?;
            components.get(component.0).cloned().ok_or_else(|| {
                WasmosError::InvalidHandle(format!(
                    "component handle {} is not present in this provider — did it \
                     come from a different WasmosComponentRuntime?",
                    component.0
                ))
            })?
        };
        let ctx = ExecutionContext::new().with_host_imports(merged);
        let instance = self
            .tokio
            .handle()
            .block_on(self.runtime.instantiate(&compiled, ctx))
            .map_err(|e| WasmosError::Instantiate(e.to_string()))?;
        self.instances.push(Mutex::new(InstanceCell {
            instance,
            exports: HashMap::new(),
        }));
        Ok(WasmosInstanceHandle(self.instances.len() - 1))
    }

    fn get_export(
        &self,
        instance: &Self::InstanceHandle,
        name: &str,
    ) -> Result<Self::FuncHandle, Self::Error> {
        // Session 2a: lock the per-instance cell, check the
        // export cache, on miss call wasmos-side + cache the
        // returned handle. Both cache hit and miss return
        // the same shape — a `WasmosFuncHandle` carrying the
        // instance-idx (for diagnostics) + the cloned
        // ExportHandle (Arc-backed on the wasmos side, cheap
        // clone).
        let cell = self.instances.get(instance.0).ok_or_else(|| {
            WasmosError::InvalidHandle(format!(
                "instance handle {} is not present in this provider — did it \
                 come from a different WasmosComponentRuntime?",
                instance.0
            ))
        })?;
        let mut guard = cell
            .lock()
            .map_err(|_| WasmosError::LockPoisoned("instance"))?;
        // Split-borrow: manual entry lookup + insert so we
        // hold only one borrow of the cell at a time. The
        // Entry API would also work but the split-borrow
        // shape is clearer about the cache-miss round-trip.
        if let Some(cached) = guard.exports.get(name) {
            return Ok(WasmosFuncHandle {
                instance_idx: instance.0,
                handle: cached.clone(),
            });
        }
        let handle = self
            .tokio
            .handle()
            .block_on(guard.instance.get_export(name))
            .map_err(|e| {
                WasmosError::Instantiate(format!(
                    "get_export({name:?}) on instance {}: {e}",
                    instance.0
                ))
            })?;
        guard.exports.insert(name.to_string(), handle.clone());
        Ok(WasmosFuncHandle {
            instance_idx: instance.0,
            handle,
        })
    }

    fn call(
        &mut self,
        f: &Self::FuncHandle,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, Self::Error> {
        // Session 2a: lift args, look up the cell by
        // f.instance_idx, call wasmos-side
        // `call_export_handle` with the cached handle,
        // lower results.
        let mut wasmos_args: Vec<Value> = Vec::with_capacity(args.len());
        for (idx, arg) in args.iter().enumerate() {
            wasmos_args.push(api_to_wasmos(arg).map_err(|why| {
                WasmosError::Unsupported(format!(
                    "arg #{idx} ({kind}) cannot be lowered through the wasmos \
                     ComponentRuntime::call path: {why}",
                    kind = arg.kind_str(),
                ))
            })?);
        }

        let cell = self.instances.get(f.instance_idx).ok_or_else(|| {
            WasmosError::InvalidHandle(format!(
                "func handle names instance {} which is not present in this \
                 provider — was the handle produced by a different provider?",
                f.instance_idx
            ))
        })?;
        let handle = self.tokio.handle();
        let mut guard = cell
            .lock()
            .map_err(|_| WasmosError::LockPoisoned("instance"))?;
        let results = handle
            .block_on(guard.instance.call_export_handle(&f.handle, &wasmos_args))
            .map_err(|e| WasmosError::Call(e.to_string()))?;
        drop(guard);

        let mut out = Vec::with_capacity(results.len());
        for (idx, r) in results.iter().enumerate() {
            out.push(wasmos_to_api(r).map_err(|why| {
                WasmosError::Unsupported(format!(
                    "result #{idx} cannot be lifted through the wasmos \
                     ComponentRuntime::call path: {why}",
                ))
            })?);
        }
        Ok(out)
    }
}

impl WasmosComponentRuntime {
    /// Convenience — resolve an export by name + call it in
    /// one step. Session 2a's [`ComponentRuntime::get_export`]
    /// + [`ComponentRuntime::call`] are the primary path (they
    /// cache the export handle for repeated calls); this
    /// method is a wrapper for callers who don't need to hold
    /// on to the handle. Behaviourally equivalent to
    /// [`ComponentRuntime::get_export`] + [`ComponentRuntime::call`]
    /// back-to-back but hides the intermediate handle.
    ///
    /// # Errors
    ///
    /// Same as the trait methods above:
    /// [`WasmosError::InvalidHandle`] on wrong-provider
    /// handle; [`WasmosError::Call`] on wasmos-side failure;
    /// [`WasmosError::Unsupported`] on unlowerable
    /// `ComponentValue` arms (resource handles).
    pub fn call_export_by_name(
        &mut self,
        instance: &WasmosInstanceHandle,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, WasmosError> {
        // Delegates to the trait methods — the cache in
        // get_export means a caller that call_export_by_name's
        // the same name repeatedly still pays only one wasmos-
        // side get_export round-trip.
        let handle = self.get_export(instance, name)?;
        self.call(&handle, args)
    }
}

// ---------------------------------------------------------------------------
// Session 2b — ImportBag → wasmos HostImports translation
// ---------------------------------------------------------------------------

/// Merge an [`ImportBag`]'s translatable entries into `base`.
///
/// - Value-typed imports → refuse with an actionable
///   Unsupported. wasmos-runtime-api doesn't model
///   component-level value imports through
///   ExecutionContext today; the WIT-level shape needs a
///   separate wasmos-side primitive.
/// - Instance-typed [`SatisfyingSource::HostCallback`] →
///   look up the interface's method-list from `methods`,
///   wrap in a [`HostCallbackAdapter`], register on the
///   HostImports bag.
/// - Instance-typed [`SatisfyingSource::RuntimeInstance`]
///   → refuse. wasmos's `HostImports` registers callbacks,
///   not instance-to-instance wires; a wasm-cm-side
///   cross-provider linking protocol is out of scope.
/// - Instance-typed [`SatisfyingSource::WasmtimeInstance`]
///   (feature-gated in wasm-cm) → refuse. Wasmos-native
///   provider deliberately doesn't handle the wasmtime
///   escape hatch.
fn translate_import_bag(
    imports: &ImportBag,
    methods: &BTreeMap<String, Arc<Vec<String>>>,
    mut base: HostImports,
) -> Result<HostImports, WasmosError> {
    // Value-typed tier.
    let value_names: Vec<&str> = imports.values().map(|(name, _)| name).collect();
    if !value_names.is_empty() {
        return Err(WasmosError::Unsupported(format!(
            "ImportBag carries {} value-typed import(s) ({:?}); wasmos-runtime-api \
             does not yet model component-level value imports through \
             ExecutionContext. Follow-up: extend wasmos with a value-imports \
             primitive if a workload asks (recon docs/design/runtime-abstraction/\
             phase-6-8-wasm-cm-recon.md Session 2b).",
            value_names.len(),
            value_names,
        )));
    }

    // Instance-typed tier.
    for (iface_name, source) in imports.instances() {
        match source {
            SatisfyingSource::HostCallback {
                dispatch,
                num_funcs,
                memory,
                ..
            } => {
                if memory.is_some() {
                    // Memory-mode HostCallback carries linear-
                    // memory access context; the wasmos primitive
                    // for memory-aware host imports lives on
                    // shared-memory pathways (Phase 6.5.b), not
                    // on the CM HostCall trait. Defer until a
                    // workload asks.
                    return Err(WasmosError::Unsupported(format!(
                        "ImportBag interface {iface_name:?} uses \
                         SatisfyingSource::HostCallback with memory-mode context; \
                         wasmos's CM HostCall is memory-free — memory-mode host \
                         callbacks would need a wasmos-side primitive that composes \
                         with the shared-memory path. Follow-up when a workload asks."
                    )));
                }
                let iface_methods = methods.get(iface_name).cloned().ok_or_else(|| {
                    WasmosError::Unsupported(format!(
                        "ImportBag interface {iface_name:?} uses \
                         SatisfyingSource::HostCallback but no method-list has been \
                         registered for that interface. Call \
                         WasmosComponentRuntime::register_interface_methods(\
                         {iface_name:?}, vec![...]) BEFORE instantiate to bridge \
                         wasm-cm's func_idx dispatch to wasmos's method-name dispatch."
                    ))
                })?;
                if (iface_methods.len() as u32) < *num_funcs {
                    return Err(WasmosError::Unsupported(format!(
                        "ImportBag interface {iface_name:?} declares {num_funcs} \
                         function slots but the registered method-list has {} \
                         entries; the bridge cannot resolve func_idx {} through \
                         {}",
                        iface_methods.len(),
                        num_funcs - 1,
                        iface_methods.len() - 1,
                    )));
                }
                let adapter = HostCallbackAdapter {
                    interface: iface_name.to_string(),
                    methods: iface_methods,
                    dispatch: Arc::clone(dispatch),
                };
                base = base.register(iface_name.to_string(), Arc::new(adapter));
            }
            SatisfyingSource::RuntimeInstance(_) => {
                return Err(WasmosError::Unsupported(format!(
                    "ImportBag interface {iface_name:?} uses \
                     SatisfyingSource::RuntimeInstance — satisfy-from-another-\
                     provider-instance requires a wasm-cm-side cross-provider \
                     instance-linking protocol. Not modelled by wasmos-runtime-api's \
                     HostImports (which registers host callbacks, not instance-to-\
                     instance wires). Follow-up: land the cross-provider protocol \
                     wasm-cm-side + build a bridge here."
                )));
            }
            // Wildcard catches:
            // * `SatisfyingSource::WasmtimeInstance(_)` — only
            //   visible when the wasmtime-native cargo feature
            //   is enabled on wasm-cm's runtime-api. The
            //   wasmos-native provider deliberately doesn't
            //   handle the wasmtime escape hatch.
            // * Any future `SatisfyingSource` variants — the
            //   enum isn't `#[non_exhaustive]` today but the
            //   wildcard future-proofs.
            //
            // `#[allow(unreachable_patterns)]` because when the
            // wasmtime-native feature is off (the default) the
            // two named arms above ARE exhaustive; the wildcard
            // is only reachable when the feature transitively
            // enables + when future variants land.
            #[allow(unreachable_patterns)]
            _ => {
                return Err(WasmosError::Unsupported(format!(
                    "ImportBag interface {iface_name:?} uses an unrecognized \
                     SatisfyingSource variant — the wasmos provider handles \
                     HostCallback + refuses RuntimeInstance / WasmtimeInstance / \
                     future arms until a matching wasmos-side surface exists."
                )));
            }
        }
    }

    Ok(base)
}

/// Adapter: wraps a wasm-cm [`HostCallbackDispatch`] as a
/// wasmos [`HostCall`]. Resolves the guest-supplied method
/// name to a func_idx via the interface's registered
/// method-list, marshals args to `ComponentValue`, calls the
/// dispatch, lifts results back to `Value`.
struct HostCallbackAdapter {
    interface: String,
    methods: Arc<Vec<String>>,
    dispatch: HostCallbackDispatch,
}

#[async_trait]
impl HostCall for HostCallbackAdapter {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // Resolve func_idx by looking up the method name in
        // the caller-registered method-list.
        let func_idx = self
            .methods
            .iter()
            .position(|m| m == method)
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "wasmcm-host-wasmos HostCallbackAdapter: interface {:?} received \
                     a call for method {:?} but that name is not in the registered \
                     method-list {:?}. Update the method-list registration to include \
                     it (or fix the caller's WIT bindings).",
                    self.interface, method, self.methods,
                ))
            })? as u32;

        // Lower wasmos Value args to wasm-cm ComponentValue.
        let cm_args: Vec<ComponentValue> = args
            .iter()
            .map(wasmos_to_api)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|why| {
                RuntimeError::msg(format!(
                    "wasmcm-host-wasmos HostCallbackAdapter arg-lower failed on \
                     interface {:?} method {:?}: {why}",
                    self.interface, method,
                ))
            })?;

        // Dispatch to the wasm-cm HostCallback closure.
        let cm_results = (self.dispatch)(func_idx, &cm_args).map_err(|e| {
            RuntimeError::msg(format!(
                "wasmcm-host-wasmos HostCallbackAdapter: dispatch on interface {:?} \
                 method {:?} (func_idx {func_idx}) returned an error: {e}",
                self.interface, method,
            ))
        })?;

        // Lift ComponentValue results back to wasmos Value.
        cm_results
            .iter()
            .map(api_to_wasmos)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|why| {
                RuntimeError::msg(format!(
                    "wasmcm-host-wasmos HostCallbackAdapter result-lift failed on \
                     interface {:?} method {:?}: {why}",
                    self.interface, method,
                ))
            })
    }
}

// ---------------------------------------------------------------------------
// ComponentValue ↔ wasmos Value translation
// ---------------------------------------------------------------------------

/// Translate a wasm-cm-API [`ComponentValue`] into a
/// [`wasmos_runtime_api::Value`]. Same scalar-and-aggregate
/// coverage as the wasmtime-native provider's `api_to_val`.
/// Resource handles refuse for the same reason (a caller
/// cannot mint one across the trait boundary today).
fn api_to_wasmos(v: &ComponentValue) -> Result<Value, &'static str> {
    Ok(match v {
        ComponentValue::Bool(x) => Value::Bool(*x),
        ComponentValue::S8(x) => Value::S8(*x),
        ComponentValue::U8(x) => Value::U8(*x),
        ComponentValue::S16(x) => Value::S16(*x),
        ComponentValue::U16(x) => Value::U16(*x),
        ComponentValue::S32(x) => Value::S32(*x),
        ComponentValue::U32(x) => Value::U32(*x),
        ComponentValue::S64(x) => Value::S64(*x),
        ComponentValue::U64(x) => Value::U64(*x),
        ComponentValue::F32(x) => Value::F32(*x),
        ComponentValue::F64(x) => Value::F64(*x),
        ComponentValue::Char(x) => Value::Char(*x),
        ComponentValue::String(x) => Value::String(x.clone()),
        ComponentValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(api_to_wasmos(item)?);
            }
            Value::List(out)
        }
        ComponentValue::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), api_to_wasmos(val)?));
            }
            Value::Record(out)
        }
        ComponentValue::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(api_to_wasmos(item)?);
            }
            Value::Tuple(out)
        }
        ComponentValue::Variant { case, payload, .. } => {
            let payload = match payload {
                Some(p) => Some(Box::new(api_to_wasmos(p)?)),
                None => None,
            };
            Value::Variant {
                discriminant: case.clone(),
                payload,
            }
        }
        ComponentValue::Enum { case, .. } => Value::Enum(case.clone()),
        ComponentValue::Option(inner) => match inner {
            Some(p) => Value::Option(Some(Box::new(api_to_wasmos(p)?))),
            None => Value::Option(None),
        },
        ComponentValue::Result(r) => {
            let mapped = match r {
                Ok(Some(p)) => Ok(Some(Box::new(api_to_wasmos(p)?))),
                Ok(None) => Ok(None),
                Err(Some(p)) => Err(Some(Box::new(api_to_wasmos(p)?))),
                Err(None) => Err(None),
            };
            Value::Result(mapped)
        }
        ComponentValue::Flags(labels) => Value::Flags(labels.clone()),
        ComponentValue::Own(_) | ComponentValue::Borrow(_) => {
            return Err(
                "resource handles (own/borrow) cannot be minted by a caller — the \
                        wasmos provider produces them only through actual export return \
                        values",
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

/// Translate a [`wasmos_runtime_api::Value`] back to a
/// [`ComponentValue`]. Enum + Variant case-index recovery is
/// best-effort — wasmos's `Value::Enum` / `Value::Variant`
/// carry only the case label, not its index; the wasm-cm API
/// arm requires both. This function reports the label and
/// stamps `case_index: u32::MAX` as a sentinel, matching the
/// wasmtime-native provider's convention.
fn wasmos_to_api(v: &Value) -> Result<ComponentValue, &'static str> {
    Ok(match v {
        Value::Bool(x) => ComponentValue::Bool(*x),
        Value::S8(x) => ComponentValue::S8(*x),
        Value::U8(x) => ComponentValue::U8(*x),
        Value::S16(x) => ComponentValue::S16(*x),
        Value::U16(x) => ComponentValue::U16(*x),
        Value::S32(x) => ComponentValue::S32(*x),
        Value::U32(x) => ComponentValue::U32(*x),
        Value::S64(x) => ComponentValue::S64(*x),
        Value::U64(x) => ComponentValue::U64(*x),
        Value::F32(x) => ComponentValue::F32(*x),
        Value::F64(x) => ComponentValue::F64(*x),
        Value::Char(x) => ComponentValue::Char(*x),
        Value::String(x) => ComponentValue::String(x.clone()),
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(wasmos_to_api(item)?);
            }
            ComponentValue::List(out)
        }
        Value::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                out.push((name.clone(), wasmos_to_api(val)?));
            }
            ComponentValue::Record(out)
        }
        Value::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(wasmos_to_api(item)?);
            }
            ComponentValue::Tuple(out)
        }
        Value::Variant {
            discriminant,
            payload,
        } => {
            let payload = match payload {
                Some(p) => Some(Box::new(wasmos_to_api(p)?)),
                None => None,
            };
            ComponentValue::Variant {
                case: discriminant.clone(),
                case_index: u32::MAX,
                payload,
            }
        }
        Value::Enum(case) => ComponentValue::Enum {
            case: case.clone(),
            case_index: u32::MAX,
        },
        Value::Option(inner) => match inner {
            Some(p) => ComponentValue::Option(Some(Box::new(wasmos_to_api(p)?))),
            None => ComponentValue::Option(None),
        },
        Value::Result(r) => {
            let mapped = match r {
                Ok(Some(p)) => Ok(Some(Box::new(wasmos_to_api(p)?))),
                Ok(None) => Ok(None),
                Err(Some(p)) => Err(Some(Box::new(wasmos_to_api(p)?))),
                Err(None) => Err(None),
            };
            ComponentValue::Result(mapped)
        }
        Value::Flags(labels) => ComponentValue::Flags(labels.clone()),
        Value::Resource { .. } => {
            return Err(
                "resource handles in results are not yet mapped through the \
                        wasmos ComponentRuntime::call boundary",
            );
        }
        _ => {
            return Err(
                "unrecognized wasmos_runtime_api::Value arm — future wasmos \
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

    // Compile-time guard: WasmosComponentRuntime satisfies
    // ComponentRuntime. Integration tests in `tests/` drive
    // the real compile / instantiate / call path against
    // a real wasmos v48 runtime.
    #[allow(dead_code)]
    fn _assert_impls_component_runtime() {
        fn requires_component_runtime<T: ComponentRuntime>() {}
        requires_component_runtime::<WasmosComponentRuntime>();
    }

    #[test]
    fn api_to_wasmos_covers_scalars() {
        assert!(matches!(
            api_to_wasmos(&ComponentValue::Bool(true)),
            Ok(Value::Bool(true))
        ));
        assert!(matches!(
            api_to_wasmos(&ComponentValue::U32(42)),
            Ok(Value::U32(42))
        ));
        assert!(matches!(
            api_to_wasmos(&ComponentValue::String("hello".into())),
            Ok(Value::String(_))
        ));
    }

    #[test]
    fn wasmos_to_api_covers_scalars() {
        assert!(matches!(
            wasmos_to_api(&Value::Bool(false)),
            Ok(ComponentValue::Bool(false))
        ));
        assert!(matches!(
            wasmos_to_api(&Value::S64(-1)),
            Ok(ComponentValue::S64(-1))
        ));
    }

    #[test]
    fn api_to_wasmos_refuses_resource_handles() {
        let err = api_to_wasmos(&ComponentValue::Own(42)).unwrap_err();
        assert!(err.contains("resource handles"));
        let err = api_to_wasmos(&ComponentValue::Borrow(42)).unwrap_err();
        assert!(err.contains("resource handles"));
    }
}
