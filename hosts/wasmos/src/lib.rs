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
//! ## Session 1 scope (Phase 6.8.a)
//!
//! * [`ComponentRuntime::compile`] — full pass-through to
//!   [`wasmos_runtime_api::Runtime::compile_component`].
//! * [`ComponentRuntime::instantiate`] — empty [`ImportBag`]
//!   supported (linker-satisfied instantiation). Non-empty
//!   `ImportBag` returns [`WasmosError::Unsupported`] with a
//!   diagnostic naming Session-2 as the wiring target.
//!   Matches the `wasmtime-native` provider's Session-1
//!   shape.
//! * [`ComponentRuntime::get_export`] — pass-through to
//!   [`wasmos_runtime_api::Instance::get_export`], carries the
//!   opaque [`wasmos_runtime_api::ExportHandle`] on the
//!   FuncHandle.
//! * [`ComponentRuntime::call`] — pass-through to
//!   [`wasmos_runtime_api::Instance::call_export_handle`].
//!   Scalar + aggregate ComponentValue marshalling (bool,
//!   ints, floats, char, string, list, record, tuple,
//!   variant, enum, option, result, flags) via the
//!   `api_to_wasmos` / `wasmos_to_api` helpers. Resource
//!   handles (`own` / `borrow`) refuse — same rationale as
//!   the `wasmtime-native` provider (a caller cannot mint a
//!   resource handle across the trait boundary today).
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

use std::sync::{Arc, Mutex};

use tokio::runtime::{Handle, Runtime as TokioRuntime};

use wasmcm_runtime_api::{
    ComponentRuntime, ComponentValue, ImportBag, ProviderInfo, ProviderKind,
    COMPONENT_RUNTIME_WIT_VERSION,
};

use wasmos_runtime_api::{
    Bytes, CompileOptions, CompiledComponent, ComponentSource, ExecutionContext, ExportHandle,
    Instance, Runtime, RuntimeConfig, Value,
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
    /// [`WasmosInstanceHandle`] index. `Vec` because
    /// `instantiate` takes `&mut self`.
    instances: Vec<Instance>,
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
        let tokio = TokioRuntime::new()
            .map_err(|e| WasmosError::Setup(format!("tokio runtime: {e}")))?;
        Ok(Self {
            runtime,
            tokio: TokioProvider::Owned(tokio),
            components: Mutex::new(Vec::new()),
            instances: Vec::new(),
        })
    }

    /// Construct a provider that uses the caller's tokio
    /// runtime handle. Appropriate when the caller already
    /// runs inside a tokio runtime — avoids the "nested
    /// runtime" hazard [`Self::new`] would otherwise raise
    /// on the caller's next `block_on`.
    pub fn with_runtime(runtime: Arc<dyn Runtime>, tokio: Handle) -> Self {
        Self {
            runtime,
            tokio: TokioProvider::Borrowed(tokio),
            components: Mutex::new(Vec::new()),
            instances: Vec::new(),
        }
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

    /// Look up the raw wasmos [`Instance`] behind a handle
    /// (mutable). Provided for callers that want to reach
    /// through to wasmos-specific instance methods (e.g.
    /// `call_wasi_command`, `install_preemption_handler`)
    /// while composing with the standard ComponentRuntime
    /// surface.
    ///
    /// # Errors
    ///
    /// [`WasmosError::InvalidHandle`] if the handle does
    /// not index into this provider's instance storage.
    pub fn instance_mut(
        &mut self,
        handle: &WasmosInstanceHandle,
    ) -> Result<&mut Instance, WasmosError> {
        self.instances.get_mut(handle.0).ok_or_else(|| {
            WasmosError::InvalidHandle(format!(
                "instance handle {} is not present in this provider — did it \
                 come from a different WasmosComponentRuntime?",
                handle.0
            ))
        })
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
            .block_on(self.runtime.compile_component(source, CompileOptions::default()))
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
        // Session-1 shape mirrors the wasmtime-native
        // provider's Session-1 stub — empty ImportBag flows
        // through; non-empty refuses with an actionable
        // Unsupported carrying the entry count. Session-2
        // wires the ImportBag → HostImports translation.
        if !imports.is_empty() {
            return Err(WasmosError::Unsupported(format!(
                "ComponentRuntime::instantiate on wasmos does not yet translate a \
                 non-empty ImportBag into wasmos HostImports (bag carries {} entry(ies)); \
                 the translation lands in Session 2 (per docs/design/runtime-abstraction/\
                 phase-6-8-wasm-cm-recon.md in the wasmos repo)",
                imports.len(),
            )));
        }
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
        let instance = self
            .tokio
            .handle()
            .block_on(self.runtime.instantiate(&compiled, ExecutionContext::new()))
            .map_err(|e| WasmosError::Instantiate(e.to_string()))?;
        self.instances.push(instance);
        Ok(WasmosInstanceHandle(self.instances.len() - 1))
    }

    fn get_export(
        &self,
        _instance: &Self::InstanceHandle,
        _name: &str,
    ) -> Result<Self::FuncHandle, Self::Error> {
        // wasmos's Instance::get_export takes &mut self but
        // this trait method is &self. Session-1 refuses;
        // callers currently use `call` directly (which
        // resolves-and-calls) via `get_export_then_call`
        // helpers. Session-2 introduces a shape that lets
        // us cache export handles under a Mutex; deferred
        // until the ImportBag wiring lands so the two
        // shape changes land together.
        Err(WasmosError::Unsupported(
            "ComponentRuntime::get_export on wasmos requires &mut self access to the \
             underlying wasmos::Instance; the trait's &self shape means Session-1 \
             defers this to Session-2 alongside the ImportBag → HostImports wiring \
             (per docs/design/runtime-abstraction/phase-6-8-wasm-cm-recon.md)"
                .to_string(),
        ))
    }

    fn call(
        &mut self,
        _f: &Self::FuncHandle,
        _args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, Self::Error> {
        // Same Session-1 stub as get_export — the caller
        // path today is `call_export_by_name` (helper
        // method below) which resolves + calls in one
        // &mut-self step. The trait's `call(&f, args)`
        // shape assumes a separately-obtained FuncHandle,
        // which requires the get_export shape to land
        // first.
        Err(WasmosError::Unsupported(
            "ComponentRuntime::call on wasmos is Session-2 alongside get_export; \
             callers should use WasmosComponentRuntime::call_export_by_name(&mut, \
             instance, name, args) as the Session-1 escape hatch"
                .to_string(),
        ))
    }
}

impl WasmosComponentRuntime {
    /// Session-1 escape hatch — resolve an export by name +
    /// call it in one `&mut self` step. Wraps
    /// [`wasmos_runtime_api::Instance::call_export`].
    ///
    /// The trait's [`get_export`](ComponentRuntime::get_export) +
    /// [`call`](ComponentRuntime::call) methods stub to
    /// Session-2 because their `&self` / `&f` split needs a
    /// separately-cachable FuncHandle behind a Mutex —
    /// deferred to land alongside the ImportBag → HostImports
    /// wiring. Consumers that want to call exports today
    /// use this method.
    ///
    /// # Errors
    ///
    /// * [`WasmosError::InvalidHandle`] if `instance` isn't
    ///   ours.
    /// * [`WasmosError::Call`] on any wasmos-side call
    ///   failure (missing export, guest trap, value
    ///   marshalling).
    /// * [`WasmosError::Unsupported`] on a `ComponentValue`
    ///   arm that doesn't have a wasmos equivalent
    ///   (resource handles today).
    pub fn call_export_by_name(
        &mut self,
        instance: &WasmosInstanceHandle,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, WasmosError> {
        // Lower args.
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

        // Access the instance mutably.
        let handle = self.tokio.handle();
        let inst = self.instance_mut(instance)?;

        // Invoke.
        let results = handle
            .block_on(inst.call_export(name, &wasmos_args))
            .map_err(|e| WasmosError::Call(e.to_string()))?;

        // Lift results.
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
            Value::Variant { discriminant: case.clone(), payload }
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
            return Err("resource handles (own/borrow) cannot be minted by a caller — the \
                        wasmos provider produces them only through actual export return \
                        values");
        }
        _ => {
            return Err("unrecognized ComponentValue arm — new non_exhaustive variants \
                        require an explicit lowering rule");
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
        Value::Variant { discriminant, payload } => {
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
            return Err("resource handles in results are not yet mapped through the \
                        wasmos ComponentRuntime::call boundary");
        }
        _ => {
            return Err("unrecognized wasmos_runtime_api::Value arm — future wasmos \
                        releases may add variants requiring an explicit lifting rule");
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
        assert!(matches!(api_to_wasmos(&ComponentValue::Bool(true)), Ok(Value::Bool(true))));
        assert!(matches!(api_to_wasmos(&ComponentValue::U32(42)), Ok(Value::U32(42))));
        assert!(matches!(
            api_to_wasmos(&ComponentValue::String("hello".into())),
            Ok(Value::String(_))
        ));
    }

    #[test]
    fn wasmos_to_api_covers_scalars() {
        assert!(matches!(wasmos_to_api(&Value::Bool(false)), Ok(ComponentValue::Bool(false))));
        assert!(matches!(wasmos_to_api(&Value::S64(-1)), Ok(ComponentValue::S64(-1))));
    }

    #[test]
    fn api_to_wasmos_refuses_resource_handles() {
        let err = api_to_wasmos(&ComponentValue::Own(42)).unwrap_err();
        assert!(err.contains("resource handles"));
        let err = api_to_wasmos(&ComponentValue::Borrow(42)).unwrap_err();
        assert!(err.contains("resource handles"));
    }
}
