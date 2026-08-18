//! Native-lane loader.
//!
//! Slice A shipped a fabricating stub — [`load_into_registry`] —
//! that assigned a UUIDv7 and stored caller-supplied metadata
//! verbatim without touching wasmtime. Slice B (ADR-0010 §Rollout
//! step 3) upgraded the mainline `load` procedure to actually
//! resolve the caller's source, compile it with
//! `wasmtime::component::Component::from_binary`, and record the
//! sha256 + byte size on the [`ComponentRecord`]. Slice C (ADR-0010
//! §Rollout step 4) now adds [`instantiate_component`], which
//! builds a fresh sub-store, runs `Linker::instantiate`, and hands
//! back an [`InstantiateResult`] that
//! [`crate::registry::InstanceRecord`] parks under an
//! `Arc<Mutex<Store<S>>>` so the store stays live until
//! `stop` drops the last `Arc`.
//!
//! What Slice C does NOT do:
//!
//! - **Capability wiring.** The linker Slice C builds is a plain
//!   `wasmtime::component::Linker::<CmStoreState>::new(&engine)` —
//!   nothing linked. This is enough to instantiate components with
//!   zero imports (the 10-byte `wat::parse_str("(component)")`
//!   fixture the tests use), and intentionally not enough for a
//!   component that imports `wasmos:host/*`. The full Layer-1
//!   capability wiring is Slice C.2 / D (see the ADR-0010 §Rollout
//!   step 4-6 discussion and the module-level rationale below on
//!   [`instantiate_component`]).
//! - **Lane selection.** Every real load is tagged
//!   [`LaneHint::Native`] — Slice C is still the native lane only.
//!   The WasmCM lane arrives with ADR-0010 §Slice D and will set
//!   [`LaneHint::WasmCm`] here. The ADR-0022 §Slice D invariant —
//!   "whatever lane a record carries, `handle_instantiate` uses the
//!   embedder's `LinkerBuilder`" — is already locked in by the
//!   scaffold test
//!   `procedures::tests::wasm_cm_lane_tag_still_routes_through_linker_builder`,
//!   so the future WasmCM-lane dispatch has no room to bypass the
//!   builder without regressing that test.
//! - **`start`.** The `start` procedure is workflow-class and its
//!   Slice-A fabrication path is preserved via
//!   [`load_into_registry`]; Slice E rewires `start` on the
//!   workflow substrate.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use wasmtime::component::{Component, Instance, Linker};
use wasmtime::{Engine, Store};

use crate::registry::{Compiled, ComponentRecord, LaneHint, Registry};

/// ADR-0022 §Decision seam for CM linker sharing.
///
/// A `LinkerBuilder<S>` is what the embedder implements to populate
/// the `wasmtime::component::Linker<S>` that
/// [`instantiate_component`] would otherwise build empty. The trait
/// is intentionally generic on the store-data type `S` because
/// wasmtime pins `Linker<T>` and `Store<T>` to the same `T`: an
/// embedder wiring `HostState`-shaped `add_to_linker` fns picks
/// `S = HostState`; a downstream that only needs a subset picks
/// something narrower.
///
/// # Contract
///
/// - `add_to_linker` is called once per instantiate; the linker is
///   fresh per call so failures do not leak partial registrations.
/// - `build_store_state` is called once per instantiate so each
///   instance gets an independent host state — the returned value
///   becomes the `Store<S>`'s data.
///
/// # Wiring
///
/// C.2a landed the trait + [`NullLinkerBuilder`] as public API.
/// C.2b threads the builder handle through
/// [`crate::ComponentManager::new_with_linker`] and reaches this
/// trait's `add_to_linker` on each
/// [`crate::loader::instantiate_component`] call, and adds a real
/// `RuntimeLinkerBuilder<HostState>` on the `wasmos-runtime` side
/// that registers exactly `wasmos:host/timers`.
///
/// See `docs/adr/ADR-0022-cm-linker-sharing.md` §Decision for the full
/// rationale + rejected alternatives.
pub trait LinkerBuilder<S>: Send + Sync + 'static {
    /// Populate `linker` with every capability the CM's guest
    /// instances are expected to import.
    fn add_to_linker(&self, linker: &mut Linker<S>) -> wasmtime::Result<()>;

    /// ADR-0026 §Rollout F.5b — register only the caps whose
    /// cap-strings appear in `allowed_caps`. Default impl calls
    /// [`Self::add_to_linker`] (no scoping) so pre-F.5b embedders
    /// keep working. Overriders filter registration per-cap; the
    /// bootstrap-required infrastructure surfaces (`host:wasmtime`,
    /// `host:bootstrap`, `host:caps`, `host:grants`) SHOULD register
    /// unconditionally even under scoping — the guest cannot even
    /// initialize without them.
    ///
    /// `allowed_caps` is the vector of ADR-0012 cap-strings the
    /// authority permitted for this instantiate (already gated by
    /// the dispatcher before this call). The linker builder is
    /// authoritative for the cap-string → linker-fn mapping;
    /// unknown cap-strings SHOULD be silently ignored (the
    /// dispatcher's gate already rejected any cap the authority
    /// denied, so anything unknown here is a caller who requested
    /// a real cap that this builder just doesn't wire).
    fn add_to_linker_scoped(
        &self,
        linker: &mut Linker<S>,
        _allowed_caps: &[String],
    ) -> wasmtime::Result<()> {
        self.add_to_linker(linker)
    }

    /// Build a fresh `S` for the new store the instance will own.
    fn build_store_state(&self) -> S;

    /// ADR-0026 §Rollout F.6c — build a fresh `S` and attach a
    /// per-instance grants list (name + opaque body per row) so
    /// downstream guest-facing grants-introspect impls can read
    /// them via `wasmos:host/grants-introspect`. Default impl
    /// falls back to [`Self::build_store_state`] (no grants
    /// attached) so pre-F.6c embedders keep working. Overriders
    /// stash the grants on whatever state field their impl reads
    /// from (see `RuntimeLinkerBuilder` in wasmos-runtime for the
    /// reference wiring).
    ///
    /// Grant rows are `(name, body)` tuples — the name is the
    /// router-resolved cap-string, the body is the router-emitted
    /// opaque payload. Embedders that don't care about body
    /// bytes can pass an empty `Vec<u8>` per row.
    fn build_store_state_with_grants(
        &self,
        _grants: Vec<(String, Vec<u8>)>,
    ) -> S {
        self.build_store_state()
    }
}

/// No-op [`LinkerBuilder`]: registers nothing on the linker and
/// hands back `S::default()` as the store state.
///
/// This is the shape [`crate::ComponentManager::new`] /
/// [`crate::ComponentManager::default`] use — the default type
/// parameter `S = ()` composes with `NullLinkerBuilder::<()>` for
/// the empty-linker path Slice-C tests rely on
/// (`wat::parse_str("(component)")` and other import-free fixtures).
/// Embedders that DO need real Layer-1 caps implement their own
/// [`LinkerBuilder`] and pick a non-unit `S`.
///
/// # Type parameter
///
/// `S: Default + Send + 'static` — `Default` so
/// `build_store_state` has something to hand back; the other bounds
/// match wasmtime's store-data requirements.
///
/// # Example
///
/// ```
/// use wasmos_component_manager::{LinkerBuilder, NullLinkerBuilder};
/// use wasmtime::{Engine, component::Linker};
///
/// let engine = Engine::default();
/// let builder: NullLinkerBuilder<()> = NullLinkerBuilder::new();
/// let mut linker: Linker<()> = Linker::new(&engine);
/// builder.add_to_linker(&mut linker).unwrap();
/// let _state: () = builder.build_store_state();
/// ```
pub struct NullLinkerBuilder<S: Default + Send + 'static>(
    std::marker::PhantomData<fn() -> S>,
);

impl<S: Default + Send + 'static> NullLinkerBuilder<S> {
    /// Fresh null builder. No allocation; the `PhantomData` is a
    /// zero-sized carrier for the `S` type parameter.
    #[must_use]
    pub fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<S: Default + Send + 'static> Default for NullLinkerBuilder<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Default + Send + 'static> LinkerBuilder<S> for NullLinkerBuilder<S> {
    fn add_to_linker(&self, _linker: &mut Linker<S>) -> wasmtime::Result<()> {
        Ok(())
    }

    fn build_store_state(&self) -> S {
        S::default()
    }
}

/// ADR-0010 §Slice D seam for per-lane instantiation dispatch.
///
/// A [`LaneDispatcher<S>`] chooses the concrete instantiation path
/// for a component based on the [`crate::registry::LaneHint`] tag the
/// loader put on the record at load time. The dependency-inversion
/// shape mirrors [`LinkerBuilder<S>`]: the CM crate holds the trait,
/// downstream embedders (wasmos-runtime, tests) provide impls that
/// route WasmCM-lane instantiations through the wasm-cm runtime-guest
/// while keeping the CM crate itself free of a `wasm-cm` dep.
///
/// # Invariant
///
/// Whichever lane the dispatcher routes through, the returned
/// [`InstantiateResult<S>`]'s `Store<S>` MUST have been constructed
/// via `builder.build_store_state()`, and the linker used to
/// instantiate MUST have been populated via `builder.add_to_linker()`.
/// This is the ADR-0022 §Slice D invariant — the LinkerBuilder is
/// lane-agnostic. The scaffold test
/// `procedures::tests::wasm_cm_lane_tag_still_routes_through_linker_builder`
/// enforces it across dispatcher implementations.
///
/// # Wiring
///
/// D.2 lands the trait + [`NullLaneDispatcher`] as public API. D.3
/// lands the runtime-side `RuntimeLaneDispatcher<HostState>` stub
/// (errors on `LaneHint::WasmCm` with "wasm-cm parse/instantiate
/// wiring not yet landed"). D.4 wires it to `RuntimeGuest::
/// parse_component` / `instantiate_component` from wasmcm-cm-host.
pub trait LaneDispatcher<S: Send + 'static>: Send + Sync + 'static {
    /// Instantiate `compiled` for the given `lane`. Native + Unresolved
    /// arms fall back to [`instantiate_component`] (the wasmtime path
    /// D.2 already ships). The WasmCm arm is where lane-specific
    /// routing lives; impls that do not know about wasm-cm return
    /// [`LoaderError::Instantiate`] with a clear "not attached"
    /// message.
    ///
    /// `source_envelope` is the original policy-json blob the caller
    /// passed to `wasmos.components.load` — path, base64, or CAS
    /// digest per [`resolve_source`]. Native-lane dispatchers ignore
    /// it (they have the pre-compiled [`Component`] to work from);
    /// WasmCm-lane dispatchers call [`resolve_source`] to get the
    /// raw bytes needed for `RuntimeGuest::parse_component`. Passed
    /// on every call rather than resolved once at load time so a
    /// scaffold dispatcher does not need a component-id side-table
    /// to cache the resolution — production dispatchers can add
    /// their own memoisation.
    ///
    /// `caps` is the ADR-0026 §Rollout F.4 caller-supplied cap
    /// list — parsed from the policy-json `caps` field on the
    /// `wasmos.components.instantiate` args. Empty vec preserves
    /// pre-F.4 behaviour (no cap gating; every wired import
    /// remains reachable). Non-empty lists are consulted per-lane:
    /// WasmCm dispatchers hand them to the
    /// `wasmcm_cm_host::CapabilityRouter` and pass the resulting
    /// imports_frame to `RuntimeGuest::instantiate_component_with_imports`;
    /// native-lane dispatchers currently ignore the list (Cap-per-
    /// import LinkerBuilder gating is deferred per the ADR-0026
    /// §Consequences).
    ///
    /// `principal` is the invoking principal in the wire form
    /// `kind:id` — the same shape [`crate::procedures::InvocationContext::
    /// principal`] carries. Dispatchers that consult an authority
    /// (F.7: `WasmosCapabilityRouter::set_principal` sets it before
    /// per-cap check) use this to route `check` against the actual
    /// caller instead of the router's default principal. Pass empty
    /// (`""`) to let the router fall back to its default.
    ///
    /// # Errors
    ///
    /// - [`LoaderError::Instantiate`] wrapping the underlying
    ///   wasmtime or wasm-cm error message.
    fn instantiate(
        &self,
        lane: crate::registry::LaneHint,
        engine: &Engine,
        compiled: &Component,
        source_envelope: &str,
        builder: &dyn LinkerBuilder<S>,
        caps: &[RequestedCap],
        principal: &str,
    ) -> Result<InstantiateResult<S>, LoaderError>;
}

/// ADR-0026 §Rollout F.4 — one requested capability the caller
/// passed to `wasmos.components.instantiate` via the policy-json
/// `caps` field. Mirrors the WIT `capability { name, scope }`
/// record from `component-runtime.wit` so the WasmCM-lane
/// dispatcher can hand this straight to the router without a
/// second name/shape.
///
/// `name` is an ADR-0012 cap-string verbatim. `scope` is the
/// ADR-0011 `key=value` narrow-scope wire form (see
/// [`crate::WasmosCapabilityRouter`] in wasmos-runtime for the
/// split semantics) — `None` when the caller asks for the
/// unconstrained variant.
///
/// F.4a scaffold: every existing `LaneDispatcher` impl accepts the
/// list but ignores non-empty values; F.4b lands the actual
/// router-consulting wiring on `RuntimeLaneDispatcher`'s WasmCm
/// arm. Native-lane cap-per-import gating (LinkerBuilder scope
/// awareness) is deferred to a follow-up per the ADR §Consequences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestedCap {
    /// ADR-0012 cap-string, e.g. `"wasmos:host/timers/now"`.
    pub name: String,
    /// ADR-0011 narrow scope in `key=value` wire form, or `None`
    /// for the unconstrained variant. Router splits on the FIRST
    /// `=` per ADR-0011's opaque-value stance.
    pub scope: Option<String>,
}

impl RequestedCap {
    /// Construct a requested cap. Convenience for tests + policy
    /// parsers.
    #[must_use]
    pub fn new(name: impl Into<String>, scope: Option<String>) -> Self {
        Self {
            name: name.into(),
            scope,
        }
    }
}

/// Default [`LaneDispatcher`]: native + unresolved lanes go through
/// [`instantiate_component`]; WasmCm returns
/// [`LoaderError::Instantiate`] with "wasmcm lane not attached".
///
/// This is what [`crate::ComponentManager::new`] /
/// [`crate::ComponentManager::default`] wire when no embedder-supplied
/// dispatcher is provided — behaviour matches the pre-D.2 code path
/// exactly for records the loader has tagged Native / Unresolved. A
/// component tagged WasmCm (which today requires an explicit
/// `{"engine":"wasmcm"}` in provenance) fails at instantiate with a
/// clear diagnostic pointing the operator at the follow-up wiring.
pub struct NullLaneDispatcher<S>(std::marker::PhantomData<fn() -> S>);

impl<S> NullLaneDispatcher<S> {
    /// Fresh null dispatcher. No allocation.
    #[must_use]
    pub fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<S> Default for NullLaneDispatcher<S> {
    fn default() -> Self {
        Self::new()
    }
}

// Manual Debug: PhantomData<fn() -> S> is not Debug for arbitrary S,
// but the struct itself carries no runtime state.
impl<S> std::fmt::Debug for NullLaneDispatcher<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NullLaneDispatcher").finish()
    }
}

impl<S: Send + 'static> LaneDispatcher<S> for NullLaneDispatcher<S> {
    fn instantiate(
        &self,
        lane: crate::registry::LaneHint,
        engine: &Engine,
        compiled: &Component,
        _source_envelope: &str,
        builder: &dyn LinkerBuilder<S>,
        _caps: &[RequestedCap],
        _principal: &str,
    ) -> Result<InstantiateResult<S>, LoaderError> {
        match lane {
            crate::registry::LaneHint::Native | crate::registry::LaneHint::Unresolved => {
                instantiate_component(engine, compiled, builder)
            }
            crate::registry::LaneHint::WasmCm => Err(LoaderError::Instantiate(
                "wasmcm lane not attached — install a real LaneDispatcher \
                 via ComponentManager::new_with_lane_dispatcher (D.3 landing) \
                 or drop the {\"engine\":\"wasmcm\"} override from the load's \
                 policy-json to route through the native lane"
                    .into(),
            )),
        }
    }
}

/// Load-time result: the fabricated component id + the record that
/// went into the registry. `procedures.rs` returns the id; the
/// caller-visible record is exposed for tests and future audit logs.
#[derive(Debug, Clone)]
pub struct LoadOutcome {
    /// UUIDv7 handle assigned by the loader.
    pub component_id: Uuid,
    /// The record inserted into the registry.
    pub record: ComponentRecord,
}

/// A compiled component plus the bytes-derived metadata `list()`
/// publishes. Held in [`ComponentRecord`] via [`Compiled`] so the
/// same `Arc<Component>` reaches Slice-C `instantiate` without a
/// second parse.
#[derive(Clone)]
pub struct CompiledComponent {
    /// The parsed + validated component. `Arc` so `instantiate`
    /// can hold its own reference without a defensive clone of
    /// the whole record.
    pub component: Arc<Component>,
    /// SHA-256 of the resolved bytes. Raw digest — the
    /// registry stores it hex-encoded on the record.
    pub sha256: [u8; 32],
    /// Byte length of the resolved bytes. `u64` to match the
    /// `list()` row shape.
    pub size: u64,
}

impl std::fmt::Debug for CompiledComponent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledComponent")
            .field("component", &"<wasmtime::component::Component>")
            .field("sha256", &hex_encode(&self.sha256))
            .field("size", &self.size)
            .finish()
    }
}

/// Failure modes the loader surfaces. `procedures.rs` maps every
/// variant to [`wasmos_sql_types::procedures::ProcedureError::InvalidArgument`]
/// today — the split exists so future slices can widen error
/// mapping (e.g. `Io` → provider-level retryable) without churning
/// the loader signature.
#[derive(Debug, thiserror::Error)]
pub enum LoaderError {
    /// The `source` string is neither an existing filesystem path
    /// nor a valid base64 blob.
    #[error("source: {0}")]
    InvalidSource(String),
    /// The `source` resolved to a filesystem path but reading it
    /// failed.
    #[error("read {path}: {source}")]
    Io {
        /// The path that failed to read.
        path: String,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// `wasmtime::component::Component::from_binary` rejected the
    /// resolved bytes.
    #[error("compile: {0}")]
    Compile(String),
    /// [`Linker::instantiate`] failed — the component either
    /// imports something the Slice-C empty linker cannot satisfy
    /// or trapped during its start section. Message carries the
    /// wasmtime error verbatim (formatted with `{e:#}`) so the
    /// unresolved import name reaches the caller.
    #[error("instantiate: {0}")]
    Instantiate(String),
}

/// Slice-C result of [`instantiate_component`]: the fresh sub-store
/// the instance runs in, plus the `Instance` handle indexing into
/// that store.
///
/// Both fields are owned; the caller (`register_instance` in
/// [`crate::registry::Registry`]) parks them on an
/// [`crate::registry::InstanceRecord`] where the `Arc<Mutex<Store>>`
/// keeps the store alive until `stop` drops the last reference.
///
/// `Debug` is implemented by hand because `Store<S>` prints as
/// `Store { .. }` which is noisy; the placeholder here matches the
/// [`crate::registry::InstanceRecord`] convention.
///
/// ADR-0022 C.2b — generic on the store-data type `S` (default
/// `S = ()`), matching [`crate::registry::InstanceRecord<S>`].
pub enum InstantiateResult<S: Send + 'static = ()> {
    /// Native wasmtime lane result — the sub-store owns the instance
    /// memory, and the [`Instance`] handle indexes into it. This is
    /// what [`instantiate_component`] produces and what every
    /// [`LaneDispatcher`] impl's Native / Unresolved arm returns
    /// today.
    Native {
        /// Live sub-store — owns the instance memory + module state.
        /// `Arc<Mutex<...>>` for Send+Sync while still allowing
        /// interior mutation on future export calls.
        store: Arc<Mutex<Store<S>>>,
        /// Handle into the store. `Copy`, so freely embedded.
        instance: Instance,
    },
    /// ADR-0010 §Slice D.4 WasmCM lane result — an opaque `u32`
    /// handle inside the runtime-guest's memory, plus a lane-specific
    /// "invoker" the dispatcher supplies for future export-call
    /// routing. The runtime-guest owns instance lifetime for its
    /// whole life; there is no per-instance drop on this variant, so
    /// storing the handle is sufficient. The invoker is
    /// [`Arc<dyn WasmCmInstance>`] so wasmos-runtime can hand back a
    /// concrete impl (holding an `Arc<Mutex<RuntimeGuest>>`) without
    /// the CM crate depending on `wasmcm-cm-host`.
    ///
    /// D.4.a lands the shape; the CM's default null dispatcher does
    /// not produce this variant (WasmCm still errors). D.4.b wires
    /// the runtime-side dispatcher to return it for real.
    WasmCm {
        /// Runtime-guest-owned handle to the live instance.
        /// Diagnostic + future-invoke use; the CM never inspects it.
        instance_handle: u32,
        /// Opaque per-lane instance handle. Concrete impl holds the
        /// shared runtime-guest reference; the trait keeps the CM
        /// crate free of a `wasmcm-cm-host` dep.
        invoker: Arc<dyn WasmCmInstance>,
    },
}

/// Opaque per-lane instance handle for the
/// [`InstantiateResult::WasmCm`] variant. Concrete impls live in
/// wasmos-runtime (D.4.b); this trait is the CM-side seam so the
/// CM crate does NOT depend on `wasmcm-cm-host`.
///
/// The trait is deliberately minimal — the CM never invokes exports
/// today. When Slice E / F lands the export-call surface, this
/// trait grows a `call_export` (or equivalent) method that routes
/// through the runtime-guest's `call_export` entry point.
pub trait WasmCmInstance: std::fmt::Debug + Send + Sync + 'static {
    /// Runtime-guest instance handle. Same value as the outer
    /// [`InstantiateResult::WasmCm::instance_handle`]; exposed here
    /// so an `Arc<dyn WasmCmInstance>` alone is self-describing.
    fn instance_handle(&self) -> u32;

    /// Short human-readable identifier for operator diagnostics
    /// (audit fields, log lines). Concrete impls typically fold the
    /// runtime-guest identity + this instance's handle into one
    /// string.
    fn debug_id(&self) -> String;
}

impl<S: Send + 'static> InstantiateResult<S> {
    /// Native-arm accessor helpers — Slice-C tests use these
    /// heavily. Returns `Some((store, instance))` on the Native
    /// variant, `None` on the WasmCm variant.
    #[must_use]
    pub fn as_native(&self) -> Option<(&Arc<Mutex<Store<S>>>, &Instance)> {
        match self {
            InstantiateResult::Native { store, instance } => Some((store, instance)),
            InstantiateResult::WasmCm { .. } => None,
        }
    }
}

impl<S: Send + 'static> std::fmt::Debug for InstantiateResult<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstantiateResult::Native { instance, .. } => f
                .debug_struct("InstantiateResult::Native")
                .field("store", &"<Arc<Mutex<Store<S>>>>")
                .field("instance", instance)
                .finish(),
            InstantiateResult::WasmCm {
                instance_handle,
                invoker,
            } => f
                .debug_struct("InstantiateResult::WasmCm")
                .field("instance_handle", instance_handle)
                .field("invoker_debug_id", &invoker.debug_id())
                .finish(),
        }
    }
}

/// Resolve the `source` string into raw component bytes.
///
/// Slice-B heuristic (path-first, base64-fallback), documented so
/// callers can predict which branch a given input lands on:
///
/// 1. If `Path::new(source).is_file()` — the source is treated as
///    a filesystem path and read via [`std::fs::read`]. A directory
///    or non-existent path skips this branch.
/// 2. Otherwise the source is decoded as standard-alphabet base64
///    (`RFC 4648 §4`). Failure to decode surfaces as
///    [`LoaderError::InvalidSource`].
///
/// The heuristic is deliberately not the ADR-0010 JSON envelope
/// (`{"bytes": "<b64>"} | {"path": "<abs>"} | {"cas": "<digest>"}`).
/// The typed envelope is a Slice-C+ concern that couples the
/// procedure argument shape to a full source-type enum; keeping
/// the Slice-B loader on a heuristic lets `bytes-or-path` stay
/// on the opaque-string convention `parameter_type` uses today
/// (see `provider::build_definitions`).
///
/// A base64 string that also happens to name an existing file
/// resolves as the file — this is the intentional fixed-priority
/// resolution and is called out in the crate-level docs.
///
/// # Errors
///
/// - [`LoaderError::Io`] when the path branch is taken but the
///   read fails.
/// - [`LoaderError::InvalidSource`] when neither branch succeeds
///   (not a path, not base64).
pub fn resolve_source(source: &str) -> Result<Vec<u8>, LoaderError> {
    let path = Path::new(source);
    if path.is_file() {
        return std::fs::read(path).map_err(|source_err| LoaderError::Io {
            path: source.to_string(),
            source: source_err,
        });
    }
    base64::engine::general_purpose::STANDARD
        .decode(source)
        .map_err(|e| {
            LoaderError::InvalidSource(format!(
                "not an existing file path and not valid base64 (RFC 4648 §4): {e}"
            ))
        })
}

/// Compile a byte slice into a [`CompiledComponent`], computing the
/// sha256 + size at the same time.
///
/// The digest is computed from the exact input bytes rather than
/// re-serializing the compiled component — this way `list()` shows
/// the digest a caller can verify against the source they handed
/// in, not a wasmtime-internal canonicalized form.
///
/// # Errors
///
/// [`LoaderError::Compile`] wrapping the wasmtime error when the
/// bytes fail component-model validation.
pub fn compile_component(
    engine: &Engine,
    bytes: &[u8],
) -> Result<CompiledComponent, LoaderError> {
    let component = Component::from_binary(engine, bytes)
        .map_err(|e| LoaderError::Compile(format!("{e:#}")))?;
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let sha256: [u8; 32] = hasher.finalize().into();
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    Ok(CompiledComponent {
        component: Arc::new(component),
        sha256,
        size,
    })
}

/// Slice-C instantiation: build a fresh sub-store, run
/// `Linker::instantiate`, hand back the live pair.
///
/// ADR-0022 C.2b — takes a `builder: &dyn LinkerBuilder<S>` so the
/// embedder can populate the fresh `Linker<S>` with whatever
/// `wasmos:host/*` (or other) capabilities the composed guest is
/// expected to import, and so `Store<S>`'s data is whatever the
/// same builder decides to hand back. The default constructor path
/// wires a [`NullLinkerBuilder<()>`], preserving the Slice-C
/// empty-linker behaviour for import-free component fixtures like
/// `wat::parse_str("(component)")`.
///
/// A component that imports something the supplied builder did not
/// register still fails cleanly as
/// [`LoaderError::Instantiate`] carrying the unresolved import name
/// from wasmtime; that error surfaces as
/// `ProcedureError::InvalidArgument` at the `instantiate` CALL so a
/// caller sees a diagnostic pointing at the missing import rather
/// than a silent partial start.
///
/// Uses the sync `Linker::instantiate` — enough for components
/// whose start section does not invoke async host imports. Guests
/// whose `run` (or other exports) exercise async imports go through
/// `.call_async(...)` from the caller (see the ADR-0022 §Rollout
/// C.2b smoke test in `wasmos-runtime` for the shape).
///
/// # Errors
///
/// - [`LoaderError::Instantiate`] wrapping the wasmtime error when
///   the linker cannot satisfy imports or the component's start
///   section traps.
/// - [`LoaderError::Instantiate`] wrapping any error returned from
///   `builder.add_to_linker(&mut linker)` — a failing registration
///   is treated the same as a failed instantiate because the
///   consequence for the caller is the same (an unresolved-import
///   diagnostic).
pub fn instantiate_component<S: Send + 'static>(
    engine: &Engine,
    compiled: &Component,
    builder: &dyn LinkerBuilder<S>,
) -> Result<InstantiateResult<S>, LoaderError> {
    let mut linker: Linker<S> = Linker::new(engine);
    builder
        .add_to_linker(&mut linker)
        .map_err(|e| LoaderError::Instantiate(format!("add_to_linker: {e:#}")))?;
    let mut store = Store::new(engine, builder.build_store_state());
    // Sync `instantiate` is the correct call for components whose
    // start section does not invoke async imports — the CALL surface
    // for `instantiate` on the manager is itself sync.
    let instance = linker
        .instantiate(&mut store, compiled)
        .map_err(|e| LoaderError::Instantiate(format!("{e:#}")))?;
    Ok(InstantiateResult::Native {
        store: Arc::new(Mutex::new(store)),
        instance,
    })
}

/// ADR-0026 §Rollout F.5b — cap-scoped sibling of
/// [`instantiate_component`]. Calls
/// [`LinkerBuilder::add_to_linker_scoped`] with `allowed_caps` so
/// only the caller-granted caps register on the fresh linker.
///
/// Semantics match [`instantiate_component`] otherwise — a fresh
/// linker + fresh store per call, wasmtime's sync `instantiate`
/// (the CM's CALL surface is sync). Empty `allowed_caps` is
/// deliberately valid: some embedders wire only bootstrap-required
/// infrastructure surfaces (`host:wasmtime/*`, `host:bootstrap`,
/// `host:caps`, `host:grants`) via the "always-on" branch of their
/// scoped impl and register zero Layer-1 caps in that case.
///
/// # Errors
///
/// Same shape as [`instantiate_component`], except the
/// `add_to_linker: ...` error prefix becomes
/// `add_to_linker_scoped: ...` so operator logs distinguish which
/// path failed.
pub fn instantiate_component_scoped<S: Send + 'static>(
    engine: &Engine,
    compiled: &Component,
    builder: &dyn LinkerBuilder<S>,
    allowed_caps: &[String],
) -> Result<InstantiateResult<S>, LoaderError> {
    instantiate_component_scoped_with_grants(
        engine,
        compiled,
        builder,
        allowed_caps,
        Vec::new(),
    )
}

/// ADR-0026 §Rollout F.6c — scoped instantiate with a per-instance
/// grants payload attached to the store state. Same shape as
/// [`instantiate_component_scoped`] except the builder's
/// [`LinkerBuilder::build_store_state_with_grants`] path fires
/// instead of [`LinkerBuilder::build_store_state`], so the
/// resulting `Store<S>` carries the resolved grants — visible from
/// inside the sandbox via `wasmos:host/grants-introspect` when the
/// LinkerBuilder wired that interface.
///
/// Grant rows are `(name, body)` tuples. Empty vec is valid: the
/// resulting store carries an empty grants list; the interface
/// still resolves cleanly (returns empty from `list-grants()`).
///
/// # Errors
///
/// Same shape as [`instantiate_component`], with the
/// `add_to_linker_scoped: ...` prefix on registration failures.
pub fn instantiate_component_scoped_with_grants<S: Send + 'static>(
    engine: &Engine,
    compiled: &Component,
    builder: &dyn LinkerBuilder<S>,
    allowed_caps: &[String],
    grants: Vec<(String, Vec<u8>)>,
) -> Result<InstantiateResult<S>, LoaderError> {
    let mut linker: Linker<S> = Linker::new(engine);
    builder
        .add_to_linker_scoped(&mut linker, allowed_caps)
        .map_err(|e| {
            LoaderError::Instantiate(format!("add_to_linker_scoped: {e:#}"))
        })?;
    let mut store = Store::new(engine, builder.build_store_state_with_grants(grants));
    let instance = linker
        .instantiate(&mut store, compiled)
        .map_err(|e| LoaderError::Instantiate(format!("{e:#}")))?;
    Ok(InstantiateResult::Native {
        store: Arc::new(Mutex::new(store)),
        instance,
    })
}

/// Async sibling of [`instantiate_component`] — same builder-driven
/// linker + store construction, but drives `Linker::instantiate_async`
/// so guests whose start section (or downstream export calls chained
/// off the returned handle) invoke async host imports (`wasmos:host/*`
/// marked `async` in their `bindgen!` block) succeed instead of
/// panicking inside wasmtime's futures poll.
///
/// The sync sibling stays the CM's CALL path because
/// `ProcedureProvider::invoke` is sync; this async helper is the
/// entry point ADR-0022 §Rollout C.2b's smoke test uses to prove a
/// real `wasmos:host/timers/monotonic-now-nanos` call reaches the
/// host handler.
///
/// # Errors
///
/// Same shape as [`instantiate_component`].
pub async fn instantiate_component_async<S: Send + 'static>(
    engine: &Engine,
    compiled: &Component,
    builder: &dyn LinkerBuilder<S>,
) -> Result<InstantiateResult<S>, LoaderError> {
    let mut linker: Linker<S> = Linker::new(engine);
    builder
        .add_to_linker(&mut linker)
        .map_err(|e| LoaderError::Instantiate(format!("add_to_linker: {e:#}")))?;
    let mut store = Store::new(engine, builder.build_store_state());
    let instance = linker
        .instantiate_async(&mut store, compiled)
        .await
        .map_err(|e| LoaderError::Instantiate(format!("{e:#}")))?;
    Ok(InstantiateResult::Native {
        store: Arc::new(Mutex::new(store)),
        instance,
    })
}

/// The Slice-B `load` path: resolve → compile → insert.
///
/// End-to-end contract:
///
/// 1. Resolve `source_envelope` to bytes per [`resolve_source`].
/// 2. Compile the bytes into a [`CompiledComponent`] via
///    [`compile_component`].
/// 3. Insert a [`ComponentRecord`] carrying the compiled artifact,
///    hex-encoded sha256, byte size, and [`LaneHint::Native`].
/// 4. Return the fabricated UUIDv7 handle plus a clone of the
///    inserted record for tests / audit consumers.
///
/// The fabricated-handle Slice-A path ([`load_into_registry`])
/// remains alongside for `start`, which is workflow-shape and
/// deliberately non-wasmtime through Slice B (Slice E rewires it).
///
/// # Errors
///
/// Any [`LoaderError`] surfaces verbatim; the caller
/// (`procedures::handle_load`) maps to `ProcedureError`.
pub fn load<S: Send + 'static>(
    registry: &mut Registry<S>,
    engine: &Engine,
    name: String,
    source_envelope: String,
    provenance: String,
    principal: String,
) -> Result<LoadOutcome, LoaderError> {
    let bytes = resolve_source(&source_envelope)?;
    let compiled = compile_component(engine, &bytes)?;
    let component_id = Uuid::now_v7();
    // ADR-0010 §Lane selection D.1 — parse the `policy-json`
    // provenance blob and honour an explicit `{"engine": "wasmcm" |
    // "native"}` override. Missing key / malformed JSON / any other
    // shape falls back to Native (permissive default matching the
    // ADR: "explicit override, then BootResult.cm_selection, then
    // native"). BootResult.cm_selection integration is a follow-up.
    let lane = parse_lane_from_provenance(&provenance);
    let record = ComponentRecord {
        id: component_id,
        name,
        source_envelope,
        provenance,
        sha256: hex_encode(&compiled.sha256),
        size: compiled.size,
        loaded_at_ns: wall_clock_ns(),
        principal,
        lane,
        compiled: Some(Compiled(compiled.component.clone())),
    };
    registry.insert_component(record.clone());
    Ok(LoadOutcome {
        component_id,
        record,
    })
}

/// Parse the `policy-json` provenance blob and extract the caller's
/// explicit lane override, if any. Recognised shape:
///
/// ```json
/// {"engine": "wasmcm"}
/// {"engine": "native"}
/// ```
///
/// Anything else — JSON with no `engine` key, non-object root, unknown
/// engine string, or bytes that do not parse as JSON — resolves to
/// [`LaneHint::Native`] (the ADR-0010 default). Rejecting on malformed
/// input would surprise callers who pass provenance blobs that carry
/// unrelated metadata; the CM records the whole envelope on the
/// record regardless, so a downstream audit can still tell what the
/// caller sent.
///
/// Non-string `engine` values, or unknown strings, are also treated as
/// "native" — a future ADR that adds more lanes can add matches here
/// without changing the fallback shape.
fn parse_lane_from_provenance(provenance: &str) -> LaneHint {
    // Empty provenance is common in tests; short-circuit before
    // parsing.
    if provenance.trim().is_empty() {
        return LaneHint::Native;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(provenance) else {
        return LaneHint::Native;
    };
    match value.get("engine").and_then(|v| v.as_str()) {
        Some("wasmcm") => LaneHint::WasmCm,
        Some("native") => LaneHint::Native,
        _ => LaneHint::Native,
    }
}

/// Insert a fabricated component record into `registry` and return
/// the assigned handle + a clone of the stored record.
///
/// Slice-A stub. Retained through Slice B for the `start`
/// procedure (workflow-class; Slice E rewires it) and for tests
/// that assert the fabricated shape. `sha256` stays empty and
/// `size` stays zero — the caller has to know the record is a
/// stub, not a real compile.
pub fn load_into_registry<S: Send + 'static>(
    registry: &mut Registry<S>,
    name: String,
    source_envelope: String,
    provenance: String,
    principal: String,
) -> LoadOutcome {
    let component_id = Uuid::now_v7();
    let loaded_at_ns = wall_clock_ns();
    let record = ComponentRecord {
        id: component_id,
        name,
        source_envelope,
        provenance,
        sha256: String::new(),
        size: 0,
        loaded_at_ns,
        principal,
        lane: LaneHint::Unresolved,
        compiled: None,
    };
    registry.insert_component(record.clone());
    LoadOutcome {
        component_id,
        record,
    }
}

/// Wall-clock nanoseconds since Unix epoch. `SystemTime::now()`
/// pre-1970 wraps to 0 (`duration_since` fails); non-monotonic
/// clock jumps are the caller's problem — audit records already
/// carry the correlation id for ordering purposes.
fn wall_clock_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Lowercase hex encoding for the sha256 digest. Inlined rather
/// than pulling in the `hex` crate — the input is always 32
/// bytes and the loop is trivially auditable.
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimum viable component — just the component-model
    /// preamble. `wat::parse_str("(component)")` is stable across
    /// wat 1.x and produces bytes `Component::from_binary`
    /// accepts.
    fn tiny_component_bytes() -> Vec<u8> {
        wat::parse_str("(component)").expect("wat parses empty component")
    }

    fn test_engine() -> Engine {
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        Engine::new(&cfg).expect("engine")
    }

    /// ADR-0022 C.2a — the null builder registers nothing on the
    /// linker and hands back `S::default()`. Exercises the trait
    /// object path an embedder would consume.
    #[test]
    fn null_linker_builder_is_a_no_op() {
        let engine = test_engine();
        let builder: NullLinkerBuilder<()> = NullLinkerBuilder::new();
        let mut linker: Linker<()> = Linker::new(&engine);
        // add_to_linker is Ok; nothing to observe on the linker
        // itself (wasmtime does not expose a "count registered" API).
        builder.add_to_linker(&mut linker).expect("null add_to_linker");
        // build_store_state hands back S::default() — unit is unit.
        let _state: () = builder.build_store_state();

        // Trait-object dispatch works: an embedder holding an
        // `Arc<dyn LinkerBuilder<()>>` from C.2b will call these
        // via vtable.
        let boxed: std::sync::Arc<dyn LinkerBuilder<()>> =
            std::sync::Arc::new(NullLinkerBuilder::<()>::new());
        let mut linker: Linker<()> = Linker::new(&engine);
        boxed.add_to_linker(&mut linker).expect("dyn add_to_linker");
    }

    #[test]
    fn load_into_registry_assigns_unique_uuids() {
        // Legacy Slice-A stub path — still used by `start`.
        let mut r: Registry<()> = Registry::new();
        let a = load_into_registry(
            &mut r,
            "a".into(),
            "{}".into(),
            "{}".into(),
            "p".into(),
        );
        let b = load_into_registry(
            &mut r,
            "b".into(),
            "{}".into(),
            "{}".into(),
            "p".into(),
        );
        assert_ne!(a.component_id, b.component_id);
        assert_eq!(r.component_count(), 2);
        // Slice-A stub records leave sha256 empty.
        assert!(a.record.sha256.is_empty());
        assert_eq!(a.record.size, 0);
        assert_eq!(a.record.lane, LaneHint::Unresolved);
        assert!(a.record.compiled.is_none());
    }

    #[test]
    fn load_into_registry_stores_caller_metadata_verbatim() {
        // Legacy Slice-A stub path — records the metadata but
        // does not touch wasmtime; used only by `start` today.
        let mut r: Registry<()> = Registry::new();
        let out = load_into_registry(
            &mut r,
            "my-name".into(),
            r#"{"path":"/opt/foo.wasm"}"#.into(),
            r#"{"signer":"alice"}"#.into(),
            "principal-x".into(),
        );
        assert_eq!(out.record.name, "my-name");
        assert_eq!(out.record.source_envelope, r#"{"path":"/opt/foo.wasm"}"#);
        assert_eq!(out.record.provenance, r#"{"signer":"alice"}"#);
        assert_eq!(out.record.principal, "principal-x");
        assert_eq!(out.record.sha256, "");
        assert_eq!(out.record.size, 0);
        assert_eq!(out.record.lane, LaneHint::Unresolved);
    }

    #[test]
    fn compile_component_populates_sha256_and_size() {
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let compiled =
            compile_component(&engine, &bytes).expect("empty component parses");
        assert_eq!(compiled.size, bytes.len() as u64);
        // sha256 of the exact input bytes is deterministic.
        let mut h = Sha256::new();
        h.update(&bytes);
        let expected: [u8; 32] = h.finalize().into();
        assert_eq!(compiled.sha256, expected);
    }

    #[test]
    fn compile_component_deterministic_hash() {
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let a = compile_component(&engine, &bytes).unwrap();
        let b = compile_component(&engine, &bytes).unwrap();
        // Same bytes → same hash. Compiled artifact objects are
        // distinct `Arc`s but the digest is a pure function of
        // the input.
        assert_eq!(a.sha256, b.sha256);
        assert_eq!(a.size, b.size);
    }

    #[test]
    fn compile_component_rejects_garbage() {
        let engine = test_engine();
        let err = compile_component(&engine, &[0x00, 0x01, 0x02])
            .expect_err("3-byte garbage cannot be a component");
        assert!(matches!(err, LoaderError::Compile(_)), "{err:?}");
    }

    #[test]
    fn resolve_source_reads_existing_path() {
        // Write a tiny file to the OS temp dir, read it back
        // through the loader path branch.
        let mut p = std::env::temp_dir();
        p.push(format!(
            "wasmos-component-manager-loader-{}.bin",
            std::process::id()
        ));
        std::fs::write(&p, b"hello-bytes").expect("write fixture");
        let out = resolve_source(p.to_str().unwrap()).expect("resolve");
        assert_eq!(out, b"hello-bytes");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn resolve_source_falls_back_to_base64() {
        let raw = [0x11u8, 0x22, 0x33, 0x44];
        let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
        let out = resolve_source(&b64).expect("base64");
        assert_eq!(out, raw);
    }

    #[test]
    fn resolve_source_rejects_non_path_non_base64() {
        // `{}` — contains `{` which is NOT in the standard base64
        // alphabet and does not exist as a file.
        let err = resolve_source("{}").expect_err("must reject");
        assert!(matches!(err, LoaderError::InvalidSource(_)), "{err:?}");
    }

    #[test]
    fn load_populates_record_with_real_component() {
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut r: Registry<()> = Registry::new();
        let out = load(
            &mut r,
            &engine,
            "demo".into(),
            b64,
            "{}".into(),
            "p".into(),
        )
        .expect("load");
        assert_eq!(out.record.size, bytes.len() as u64);
        assert_eq!(out.record.sha256.len(), 64, "sha256 hex is 64 chars");
        assert!(
            out.record.sha256.chars().all(|c| c.is_ascii_hexdigit()),
            "hex only: {}",
            out.record.sha256
        );
        assert_eq!(out.record.lane, LaneHint::Native);
        assert!(out.record.compiled.is_some());
        assert_eq!(r.component_count(), 1);
    }

    /// ADR-0010 §Lane selection — `load` reads
    /// `{"engine": "wasmcm"}` from provenance and tags the record
    /// [`LaneHint::WasmCm`]. Actual dispatch on the tag is D.2/D.3
    /// (LaneDispatcher); the D.1 landing is the tag itself.
    #[test]
    fn load_honours_provenance_engine_wasmcm() {
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut r: Registry<()> = Registry::new();
        let out = load(
            &mut r,
            &engine,
            "demo".into(),
            b64,
            r#"{"engine":"wasmcm"}"#.into(),
            "p".into(),
        )
        .expect("load");
        assert_eq!(out.record.lane, LaneHint::WasmCm);
    }

    #[test]
    fn load_honours_provenance_engine_native_explicit() {
        // Explicit "native" is the same as absent — the default —
        // but it should not error and should tag Native.
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut r: Registry<()> = Registry::new();
        let out = load(
            &mut r,
            &engine,
            "demo".into(),
            b64,
            r#"{"engine":"native","other":"metadata"}"#.into(),
            "p".into(),
        )
        .expect("load");
        assert_eq!(out.record.lane, LaneHint::Native);
    }

    #[test]
    fn load_falls_back_to_native_on_malformed_provenance() {
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut r: Registry<()> = Registry::new();
        // Bad JSON — permissive fallback per parse_lane_from_provenance
        // docs. Loader must not surface this as an error since the
        // provenance field is documented as opaque to the manager.
        let out = load(
            &mut r,
            &engine,
            "demo".into(),
            b64.clone(),
            "not-json-at-all".into(),
            "p".into(),
        )
        .expect("load");
        assert_eq!(out.record.lane, LaneHint::Native);

        // Valid JSON but non-object root — fallback.
        let mut r2: Registry<()> = Registry::new();
        let out2 = load(
            &mut r2,
            &engine,
            "demo".into(),
            b64.clone(),
            "[\"array\",\"root\"]".into(),
            "p".into(),
        )
        .expect("load");
        assert_eq!(out2.record.lane, LaneHint::Native);

        // Valid JSON object, no `engine` key — fallback.
        let mut r3: Registry<()> = Registry::new();
        let out3 = load(
            &mut r3,
            &engine,
            "demo".into(),
            b64.clone(),
            r#"{"other":"metadata"}"#.into(),
            "p".into(),
        )
        .expect("load");
        assert_eq!(out3.record.lane, LaneHint::Native);

        // Unknown engine string — fallback (forward-compat for
        // future lane names).
        let mut r4: Registry<()> = Registry::new();
        let out4 = load(
            &mut r4,
            &engine,
            "demo".into(),
            b64,
            r#"{"engine":"jvm"}"#.into(),
            "p".into(),
        )
        .expect("load");
        assert_eq!(out4.record.lane, LaneHint::Native);
    }

    #[test]
    fn parse_lane_from_provenance_direct() {
        // Direct-driver tests for the parser — cheaper than a full
        // `load()` and catches regressions on the fallback shape
        // even if `load()`'s call site changes.
        assert_eq!(parse_lane_from_provenance(""), LaneHint::Native);
        assert_eq!(parse_lane_from_provenance("   "), LaneHint::Native);
        assert_eq!(parse_lane_from_provenance("{}"), LaneHint::Native);
        assert_eq!(
            parse_lane_from_provenance(r#"{"engine":"native"}"#),
            LaneHint::Native
        );
        assert_eq!(
            parse_lane_from_provenance(r#"{"engine":"wasmcm"}"#),
            LaneHint::WasmCm
        );
        // Non-string engine value — fallback.
        assert_eq!(
            parse_lane_from_provenance(r#"{"engine":42}"#),
            LaneHint::Native
        );
    }

    #[test]
    fn load_bad_bytes_returns_compile_error() {
        let engine = test_engine();
        let b64 =
            base64::engine::general_purpose::STANDARD.encode([0x00u8, 0x01, 0x02]);
        let mut r: Registry<()> = Registry::new();
        let err =
            load(&mut r, &engine, "bad".into(), b64, "{}".into(), "p".into())
                .expect_err("garbage must not compile");
        assert!(matches!(err, LoaderError::Compile(_)), "{err:?}");
        // Failed load must not leave a partial record behind.
        assert_eq!(r.component_count(), 0);
    }

    #[test]
    fn instantiate_component_builds_live_pair() {
        // Slice-C: an empty component instantiates against an empty
        // linker. Result carries a live Store (single Arc) + Instance
        // on the Native variant (D.4.a enum).
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let compiled = Component::from_binary(&engine, &bytes).expect("compile");
        let builder = NullLinkerBuilder::<()>::new();
        let live = instantiate_component(&engine, &compiled, &builder)
            .expect("instantiate");
        let (store, _instance) =
            live.as_native().expect("Native variant on the wasmtime path");
        assert_eq!(
            Arc::strong_count(store),
            1,
            "InstantiateResult owns the sole Arc"
        );
        let dbg = format!("{live:?}");
        assert!(dbg.contains("InstantiateResult::Native"), "{dbg}");
    }

    #[test]
    fn instantiate_component_dropping_result_drops_store() {
        // The drop chain flows: InstantiateResult drops → last Arc
        // drops → Store drops. Assert via a sibling clone whose
        // strong count falls back to 1 once the result is dropped.
        let engine = test_engine();
        let bytes = tiny_component_bytes();
        let compiled = Component::from_binary(&engine, &bytes).expect("compile");
        let builder = NullLinkerBuilder::<()>::new();
        let live = instantiate_component(&engine, &compiled, &builder)
            .expect("instantiate");
        let (store, _instance) =
            live.as_native().expect("Native variant on the wasmtime path");
        let witness = store.clone();
        assert_eq!(Arc::strong_count(&witness), 2);
        drop(live);
        assert_eq!(
            Arc::strong_count(&witness),
            1,
            "dropping InstantiateResult releases its Arc"
        );
    }

    #[test]
    fn instantiate_component_with_import_fails() {
        // A component that imports a function from a `foo` interface
        // cannot instantiate against the Slice-C empty linker.
        // Confirms the failure path maps to LoaderError::Instantiate.
        let engine = test_engine();
        let wat = r#"
            (component
              (import "foo" (instance $i
                (export "bar" (func))))
            )
        "#;
        let bytes = wat::parse_str(wat).expect("wat parses import-only component");
        let compiled = Component::from_binary(&engine, &bytes).expect("compile");
        let builder = NullLinkerBuilder::<()>::new();
        let err = instantiate_component(&engine, &compiled, &builder)
            .expect_err("empty linker cannot satisfy `foo`");
        assert!(matches!(err, LoaderError::Instantiate(_)), "{err:?}");
    }

    #[test]
    fn load_via_path_source_matches_bytes_source() {
        // Same component bytes reached two ways — via a filesystem
        // path and via a base64 envelope — should produce the same
        // sha256 + size on the resulting record.
        let engine = test_engine();
        let bytes = tiny_component_bytes();

        // Path branch.
        let mut p = std::env::temp_dir();
        p.push(format!(
            "wasmos-cm-loader-path-{}.component.wasm",
            std::process::id()
        ));
        std::fs::write(&p, &bytes).expect("write fixture");
        let mut r_path: Registry<()> = Registry::new();
        let via_path = load(
            &mut r_path,
            &engine,
            "via-path".into(),
            p.to_str().unwrap().to_string(),
            "{}".into(),
            "p".into(),
        )
        .expect("load path");
        let _ = std::fs::remove_file(&p);

        // Base64 branch.
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mut r_b64: Registry<()> = Registry::new();
        let via_b64 = load(
            &mut r_b64,
            &engine,
            "via-b64".into(),
            b64,
            "{}".into(),
            "p".into(),
        )
        .expect("load b64");

        assert_eq!(via_path.record.sha256, via_b64.record.sha256);
        assert_eq!(via_path.record.size, via_b64.record.size);
    }
}
