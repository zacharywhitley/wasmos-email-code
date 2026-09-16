//! Opaque compiled-artefact handles + the source-material enum
//! (ADR §8, §21).
//!
//! `CompiledComponent` and `CompiledModule` are opaque handles — the
//! runtime API deliberately does NOT expose the underlying
//! `wasmtime::component::Component` / `wasmtime::Module`. Higher-level
//! code operates on these handles; adapters convert to/from their
//! native type internally.
//!
//! ## Why two types
//!
//! The Phase 0 inventory shows both are load-bearing:
//! - Every repo compiles `Component`s. That's the primary artefact.
//! - tvm-wasm + girder + wasmos also compile core `Module`s (TVM
//!   guests, SIR module, ducklink test harnesses). Collapsing them
//!   would force the CM abstraction on every consumer.
//!
//! So we keep them separate. Adapters that only implement one flavour
//! return `RuntimeError::CapabilityUnavailable` from the other.

use std::any::Any;
use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;

/// Where a component's Wasm bytes come from. Adapters resolve to
/// bytes internally; consumers construct whichever variant matches
/// their producer (an HTTP fetcher yields `Bytes`, an artefact
/// service yields a `Path`, a JIT loader yields inline bytes).
///
/// Every variant carries an optional `name` — a human-readable label
/// used in diagnostics + trap-frame anchoring. Adapters should
/// populate when they know one; consumers may set explicitly.
#[derive(Clone, Debug)]
pub enum ComponentSource {
    /// Component bytes already in memory. Zero-copy handoff via
    /// `bytes::Bytes` (matches wasmos-runtime's `component-model-bytes`
    /// feature policy).
    Bytes {
        /// The Wasm bytes themselves.
        bytes: Bytes,
        /// Optional label for diagnostics.
        name: Option<String>,
    },
    /// Component bytes readable from a filesystem path. Adapters
    /// resolve; the API does not read the filesystem here.
    Path {
        /// The absolute path to the `.wasm` file.
        path: PathBuf,
        /// Optional label. Defaults to the file's basename when unset.
        name: Option<String>,
    },
    /// A precompiled/serialised runtime-private artefact. See ADR
    /// §21-23 for the "portable component + runtime-private cache
    /// entry" distinction.
    ///
    /// The `runtime` field names the runtime that produced the
    /// artefact (e.g. `"wasmtime"`); adapters MUST reject artefacts
    /// produced by a different runtime with
    /// [`crate::error::CompilationError`] rather than attempting to
    /// deserialise foreign bytes.
    ///
    /// TODO(phase-1b, workload=ducklink): the ducklink HMAC-sealed
    /// `.cwasm` path uses `unsafe { Component::deserialize }`; that
    /// unsafety needs to be reflected in either an
    /// `unsafe fn compile_from_precompiled` API or a distinct
    /// `TrustedPrecompiled` variant. Decide at Phase 1b.
    Precompiled {
        /// The precompiled bytes.
        bytes: Bytes,
        /// Runtime name that produced these bytes.
        runtime: String,
        /// Runtime version that produced them.
        runtime_version: String,
        /// Optional label.
        name: Option<String>,
    },
}

impl ComponentSource {
    /// The human-readable label for diagnostics. Falls back to
    /// `"<unnamed>"` when unset.
    pub fn name(&self) -> &str {
        match self {
            Self::Bytes { name, .. } | Self::Path { name, .. } | Self::Precompiled { name, .. } => {
                name.as_deref().unwrap_or("<unnamed>")
            }
        }
    }
}

/// An opaque, ref-counted, adapter-owned compiled component. Consumers
/// pass this to [`crate::Runtime::instantiate`] but cannot inspect
/// its innards.
///
/// The inner `Arc<dyn CompiledComponentImpl>` is intentionally
/// non-public — consumers get a handle, not a raw
/// `wasmtime::component::Component`. This is the ADR §8 opaque-object
/// pattern applied.
#[derive(Clone)]
pub struct CompiledComponent {
    inner: Arc<dyn CompiledComponentImpl>,
}

impl CompiledComponent {
    /// Construct from an adapter-provided implementation. **Not for
    /// consumer use** — adapters call this from their
    /// `compile_component` implementation. Consumers get instances
    /// from [`crate::Runtime::compile_component`].
    pub fn from_impl(inner: Arc<dyn CompiledComponentImpl>) -> Self {
        Self { inner }
    }

    /// Human-readable name (from the [`ComponentSource`] that produced
    /// it). For diagnostics only.
    pub fn name(&self) -> &str {
        self.inner.name()
    }

    /// **Adapter-facing.** Access the concrete implementation via
    /// `Any` downcast. This is how an adapter recovers its
    /// runtime-native handle from the opaque wrapper.
    ///
    /// Consumers should NEVER call this — it exists solely for the
    /// runtime-adapter side of the boundary (the ADR §8 opaque-object
    /// pattern needs SOME way for the owning adapter to reach its
    /// own concrete type back).
    pub fn as_any(&self) -> &dyn Any {
        self.inner.as_any()
    }

    /// The WIT instance names this component imports.
    ///
    /// Passthrough to
    /// [`CompiledComponentImpl::imported_instance_names`]; see that
    /// method's doc for grammar + intended use.
    pub fn imported_instance_names(&self) -> Vec<String> {
        self.inner.imported_instance_names()
    }
}

impl std::fmt::Debug for CompiledComponent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledComponent")
            .field("name", &self.name())
            .finish_non_exhaustive()
    }
}

/// Adapter-facing trait — implemented by each runtime adapter to
/// carry its native `wasmtime::component::Component` (or equivalent)
/// behind the opaque [`CompiledComponent`] handle.
///
/// **Not for consumer use** — consumers only ever see
/// [`CompiledComponent`], never a bare `dyn CompiledComponentImpl`.
///
/// TODO(phase-1b, workload=simple-hello-world): the trait's minimal
/// surface (just `name` today) will grow as Phase 1b discovers what
/// [`crate::Runtime::instantiate`] actually needs to project through.
/// Do NOT add "convenience" methods here without a specific workload
/// needing them.
pub trait CompiledComponentImpl: Send + Sync + 'static {
    /// Human-readable label from the source [`ComponentSource`].
    fn name(&self) -> &str;

    /// `Any`-downcast escape hatch — the ADR §8 seam that lets an
    /// adapter recover its own concrete type from an opaque handle.
    /// **Not for consumer use.** Idiomatic body: `fn as_any(&self)
    /// -> &dyn Any { self }`.
    fn as_any(&self) -> &dyn Any;

    /// The WIT instance names this component imports — one string per
    /// imported instance, in the order the underlying runtime returns
    /// them.
    ///
    /// Names follow the WIT canonical grammar:
    /// `<namespace>:<package>/<interface>[@<version>]`, e.g.
    /// `duckdb:extension/runtime@2.1.0` or the unversioned legacy form
    /// `wasi:io/streams`. Parsing is left to callers — different
    /// consumers extract different fields (package major, full
    /// (major, minor), namespace, etc.), and baking a parse into the
    /// API would commit us to one grammar.
    ///
    /// Returns an empty `Vec` for components with no imports (rare
    /// but legal — a self-contained component).
    ///
    /// **Not for hot paths.** Consumers call this once at load time
    /// (contract-version guard, extension registration, etc.), never
    /// in a per-invocation loop. Allocation is a fresh `Vec` per
    /// call; the underlying adapter implementation may internally
    /// consult a cached type descriptor if the runtime provides one.
    ///
    /// Landed at ADR-0029 Phase 6.1 to serve `datalink-contract` — the
    /// first external peer-repo consumer migrating off a direct
    /// wasmtime dep. See
    /// `docs/design/runtime-abstraction/phase-6-1-component-metadata-introspection.md`
    /// for the design.
    fn imported_instance_names(&self) -> Vec<String>;
}

/// Opaque compiled core-Wasm module handle. Same pattern as
/// [`CompiledComponent`] but for the core-module path (tvm-wasm,
/// girder SIR, wasmos test harnesses).
#[derive(Clone)]
pub struct CompiledModule {
    inner: Arc<dyn CompiledModuleImpl>,
}

impl CompiledModule {
    /// Adapter-facing constructor. See [`CompiledComponent::from_impl`].
    pub fn from_impl(inner: Arc<dyn CompiledModuleImpl>) -> Self {
        Self { inner }
    }
    /// Human-readable name for diagnostics.
    pub fn name(&self) -> &str {
        self.inner.name()
    }
    /// See [`CompiledComponent::as_any`]. Adapter-facing.
    pub fn as_any(&self) -> &dyn Any {
        self.inner.as_any()
    }

    /// Serialise this compiled module into a
    /// [`SerializedModule`] wrapper suitable for later
    /// [`crate::Runtime::deserialize_module`]. Adapters that don't
    /// implement `wasmos:compile-cache` return
    /// [`crate::RuntimeError::CapabilityUnavailable`].
    ///
    /// The returned [`SerializedModule`] carries the runtime's
    /// identity + version fingerprint so `deserialize_module` can
    /// reject bytes not produced by a compatible runtime. Consumers
    /// persisting the bytes must round-trip them via
    /// [`SerializedModule::into_bytes`] / restore them via
    /// [`SerializedModule::from_bytes_unchecked`] — the latter is
    /// `unsafe` because passing arbitrary bytes to `deserialize_module`
    /// would violate the underlying adapter's trust contract (e.g.
    /// wasmtime's `Module::deserialize` is documented as unsafe).
    pub fn serialize(&self) -> crate::RuntimeResult<SerializedModule> {
        self.inner.serialize().map(SerializedModule::__from_impl)
    }
}

/// Opaque wrapper around bytes produced by
/// [`CompiledModule::serialize`]. The primary use is round-tripping
/// through [`crate::Runtime::deserialize_module`] for compile-cache
/// workloads.
///
/// # Security posture
///
/// Wasmtime's underlying `Module::deserialize` is documented as
/// **unsafe** — bytes must come from a compatible build; otherwise
/// deserialisation can produce memory-unsafe or arbitrary-code-
/// execution behaviour. Wasmos preserves this trust boundary at the
/// type-system level: the only safe path to a `SerializedModule` is
/// [`CompiledModule::serialize`] (produced by THIS runtime in
/// THIS process). Restoring persisted bytes goes through the `unsafe`
/// [`Self::from_bytes_unchecked`] constructor, where the caller
/// asserts the bytes are trusted.
///
/// See `docs/design/runtime-abstraction/security-posture.md`.
#[derive(Clone)]
pub struct SerializedModule {
    bytes: Vec<u8>,
}

impl SerializedModule {
    /// **Adapter-facing.** Wrap adapter-produced bytes in the opaque
    /// handle. Only called from inside `serialize` bodies — consumers
    /// must not call this directly.
    ///
    /// Named `__from_impl` (double-underscore) to discourage the
    /// pattern — the actual safe constructor is
    /// [`CompiledModule::serialize`].
    #[doc(hidden)]
    pub fn __from_impl(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// Byte length of the serialised artifact. Cheap; useful for
    /// diagnostics or cache-storage budgeting.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// True when the byte slice is empty. Adapters never produce
    /// empty bytes; this is a safety net for diagnostics.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Consume this wrapper and return the underlying bytes for
    /// persistence (writing to disk, sending across a boundary).
    /// Round-trip via [`Self::from_bytes_unchecked`].
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Access the underlying bytes without consuming — useful for
    /// writing directly to a `Write` sink.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// **UNSAFE.** Reconstruct a `SerializedModule` from bytes that
    /// were previously produced by [`CompiledModule::serialize`] under
    /// a compatible runtime.
    ///
    /// # Safety
    ///
    /// The caller MUST guarantee that:
    ///
    /// 1. `bytes` was produced by [`CompiledModule::serialize`] on the
    ///    same [`crate::Runtime`] implementation + version (checked
    ///    via [`crate::RuntimeMetadata::adapter`] +
    ///    `implementation_version`).
    /// 2. The bytes have not been tampered with since serialisation.
    ///    Consumers relying on on-disk cache SHOULD authenticate the
    ///    bytes (e.g. via HMAC or filesystem trust boundary).
    ///
    /// Violating either invariant surfaces as arbitrary-code-execution
    /// or memory-unsafety inside the adapter's `Module::deserialize`
    /// path. This method is `unsafe` because the wasmos-api cannot
    /// verify these invariants at call time.
    ///
    /// The `unsafe` marker mirrors wasmtime's own
    /// `Module::deserialize` documentation; the wasmos wrapper is a
    /// type-system anchor for the same trust boundary.
    pub unsafe fn from_bytes_unchecked(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }
}

impl std::fmt::Debug for SerializedModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SerializedModule")
            .field("len", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for CompiledModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledModule")
            .field("name", &self.name())
            .finish_non_exhaustive()
    }
}

/// Adapter-facing trait for [`CompiledModule`]. See
/// [`CompiledComponentImpl`].
pub trait CompiledModuleImpl: Send + Sync + 'static {
    /// Human-readable label for diagnostics.
    fn name(&self) -> &str;
    /// See [`CompiledComponentImpl::as_any`]. Adapter-facing.
    fn as_any(&self) -> &dyn Any;

    /// Serialise this compiled module to raw bytes. Adapter-facing;
    /// consumers call [`CompiledModule::serialize`] which wraps the
    /// result in a [`SerializedModule`].
    ///
    /// Adapters that don't implement `wasmos:compile-cache` should
    /// keep the default body returning
    /// [`crate::RuntimeError::CapabilityUnavailable`].
    fn serialize(&self) -> crate::RuntimeResult<Vec<u8>> {
        Err(crate::RuntimeError::CapabilityUnavailable(
            crate::CapabilityError::new(
                crate::capability::well_known::WASMOS_COMPILE_CACHE,
                Vec::new(),
            ),
        ))
    }
}
