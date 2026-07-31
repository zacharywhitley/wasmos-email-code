//! Host-side resolver for `wasmos:configuration/provider@1.0.0`
//! components.
//!
//! Slice 2 of the zero-arg-bootstrap arc — see
//! `docs/design/wasmos-zero-arg-bootstrap-and-sql.md` §7. The
//! runtime instantiates a provider component and calls its exported
//! `get-configuration` to obtain the initial [`SystemConfiguration`].
//! The existing embedder API (`caps::*` + `HostState::with_*`) is
//! untouched — this module is purely additive scaffolding that the
//! zero-argument `init()` (landing in slice 5) will drive.
//!
//! Design notes:
//!
//! - The provider world in slice 1 has no imports, so instantiation
//!   is against an empty [`Linker`] — no capability wiring needed
//!   before a configuration is even resolved. That matches the
//!   spec's "smallest, most stable bootstrap surface" intent.
//! - Errors from the WIT `configuration-error` variant are lifted
//!   into a Rust-native [`ConfigurationError`] so callers don't
//!   have to depend on the bindgen-generated symbol names.
//! - The resolver takes raw bytes rather than a component path so
//!   callers can supply embedded artefacts, disk reads, HTTP
//!   fetches, etc. via the eventual `wasmos:bootstrap-host/
//!   artifact-source` primitive without this module having to know
//!   which.
//!
//! What's *not* here (slice 2 scope):
//!
//! - Discovery order (Phase-4 walk of embedded / persisted /
//!   host-bound / recovery candidates). Slice 2 resolves a specific
//!   provider you hand it; the walk lands in slice 5.
//! - Provider signature verification. The WIT contract lets a
//!   provider self-report `signature-invalid` via the error variant;
//!   host-side signature checking is a policy layer above the
//!   resolver.
//! - Configuration validation / graph resolution. Those are the
//!   consumer of a resolved configuration, not the resolver.

use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Engine, Store};
use wasmtime_wasi::WasiCtx;

wasmtime::component::bindgen!({
    path: "wit",
    world: "wasmos:configuration/configuration-provider",
    // Every export goes async so we can drive `call_get_configuration`
    // under the outer tokio runtime.
    exports: { default: async },
});

pub use wasmos::configuration::types::{
    BootContext as WitBootContext, ProvenanceRecord as WitProvenanceRecord,
    SystemConfiguration as WitSystemConfiguration,
};

/// Owned, Rust-native mirror of the WIT `boot-context` record.
/// Used at the resolver boundary so callers don't have to depend on
/// the bindgen-generated types.
#[derive(Debug, Clone, Default)]
pub struct BootContext {
    /// Stable per-boot id assigned by bootstrap Phase 0. Providers
    /// use this to fan out per-instance overrides.
    pub system_id: String,
    /// Snapshot of `wasmos:bootstrap-host/environment` values the
    /// bootstrap read at Phase 0. Providers consult these for
    /// deployment-target / profile selection.
    pub environment_hints: Vec<(String, String)>,
}

impl BootContext {
    fn to_wit(&self) -> WitBootContext {
        WitBootContext {
            system_id: self.system_id.clone(),
            environment_hints: self.environment_hints.clone(),
        }
    }
}

/// Owned, Rust-native mirror of the WIT `system-configuration`
/// record.
#[derive(Debug, Clone)]
pub struct SystemConfiguration {
    pub configuration_id: String,
    pub version: String,
    pub digest: String,
    pub body_content_type: String,
    pub body: Vec<u8>,
    pub provenance: Vec<ProvenanceRecord>,
}

/// Owned, Rust-native mirror of the WIT `provenance-record` record.
#[derive(Debug, Clone)]
pub struct ProvenanceRecord {
    pub source_id: String,
    pub source_type: String,
    pub source_reference: String,
    pub source_digest: String,
    pub priority: u32,
    pub signer: Option<String>,
}

impl From<WitProvenanceRecord> for ProvenanceRecord {
    fn from(w: WitProvenanceRecord) -> Self {
        Self {
            source_id: w.source_id,
            source_type: w.source_type,
            source_reference: w.source_reference,
            source_digest: w.source_digest,
            priority: w.priority,
            signer: w.signer,
        }
    }
}

impl From<WitSystemConfiguration> for SystemConfiguration {
    fn from(w: WitSystemConfiguration) -> Self {
        Self {
            configuration_id: w.configuration_id,
            version: w.version,
            digest: w.digest,
            body_content_type: w.body_content_type,
            body: w.body,
            provenance: w.provenance.into_iter().map(Into::into).collect(),
        }
    }
}

/// Resolver failure modes. Combines the provider-declared
/// `configuration-error` variants with the two host-side failure
/// classes ([`ProviderInstantiate`](Self::ProviderInstantiate) and
/// [`ProviderInvoke`](Self::ProviderInvoke)) so callers get one
/// error type across the whole call.
#[derive(Debug)]
pub enum ConfigurationError {
    /// Component bytes couldn't be compiled or instantiated.
    ProviderInstantiate(String),
    /// Provider was instantiated but calling `get-configuration`
    /// trapped or produced a runtime error.
    ProviderInvoke(String),
    /// Provider returned `not-found`. Bootstrap discovery falls
    /// through to the next candidate per spec §7.
    NotFound,
    /// Provider-side I/O failure. Bootstrap treats as fatal for this
    /// candidate.
    Io(String),
    /// Provider retrieved bytes but its own schema rejected them.
    Invalid(String),
    /// Signature check failed inside the provider. Bootstrap records
    /// the failed signer and moves on.
    SignatureInvalid(String),
    /// Anything the provider couldn't classify.
    ProviderInternal(String),
}

impl std::fmt::Display for ConfigurationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProviderInstantiate(s) => write!(f, "provider instantiate: {s}"),
            Self::ProviderInvoke(s) => write!(f, "provider invoke: {s}"),
            Self::NotFound => write!(f, "provider reported not-found"),
            Self::Io(s) => write!(f, "provider io: {s}"),
            Self::Invalid(s) => write!(f, "provider invalid: {s}"),
            Self::SignatureInvalid(s) => write!(f, "provider signature invalid: {s}"),
            Self::ProviderInternal(s) => write!(f, "provider internal: {s}"),
        }
    }
}

impl std::error::Error for ConfigurationError {}

/// Store-state for the resolver's provider sandbox — carries the
/// minimal `wasi:cli/*` + `wasi:io/*` + `wasi:clocks/*` + friends
/// that cargo-component's default `wasm32-wasip1` toolchain injects
/// into every componentized cdylib.
///
/// The provider gets a locked-down sandbox: read-only stdio-style
/// streams (empty in, /dev/null out), no filesystem preopens, no
/// networking, empty args + env. That's enough to satisfy the
/// baseline imports without giving the provider a way to escape.
struct ProviderStoreState {
    wasi: WasiCtx,
    table: ResourceTable,
}

impl wasmtime_wasi::WasiView for ProviderStoreState {
    fn ctx(&mut self) -> wasmtime_wasi::WasiCtxView<'_> {
        wasmtime_wasi::WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Instantiate a provider component from raw bytes and call its
/// exported `get-configuration`.
///
/// The engine is caller-supplied so the resolver plays nicely with
/// an outer runtime that has its own configuration (wasm feature
/// flags, cache). Providers built via cargo-component's default
/// `wasm32-wasip1` target pick up baseline `wasi:cli/*` imports even
/// when the WIT declares none; the resolver wires
/// `wasmtime_wasi::p2::add_to_linker_async` with a locked-down
/// [`ProviderStoreState`] so those imports resolve without giving
/// the provider capabilities the WIT contract doesn't grant.
///
/// # Errors
///
/// - [`ConfigurationError::ProviderInstantiate`] on any wasmtime
///   compile / instantiate failure.
/// - [`ConfigurationError::ProviderInvoke`] on a trap or wasmtime
///   error inside the exported call.
/// - One of the specific `configuration-error` variants when the
///   provider itself returned an error.
pub async fn resolve_configuration_from_component_bytes(
    engine: &Engine,
    component_bytes: &[u8],
    context: &BootContext,
) -> Result<SystemConfiguration, ConfigurationError> {
    let component = Component::from_binary(engine, component_bytes)
        .map_err(|e| ConfigurationError::ProviderInstantiate(e.to_string()))?;

    let mut linker: Linker<ProviderStoreState> = Linker::new(engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .map_err(|e| ConfigurationError::ProviderInstantiate(e.to_string()))?;

    let wasi = wasmtime_wasi::WasiCtxBuilder::new().build();
    let state = ProviderStoreState {
        wasi,
        table: ResourceTable::new(),
    };
    let mut store: Store<ProviderStoreState> = Store::new(engine, state);

    let bindings =
        ConfigurationProvider::instantiate_async(&mut store, &component, &linker)
            .await
            .map_err(|e| ConfigurationError::ProviderInstantiate(e.to_string()))?;

    let wit_ctx = context.to_wit();
    let wit_result = bindings
        .wasmos_configuration_provider()
        .call_get_configuration(&mut store, &wit_ctx)
        .await
        .map_err(|e| ConfigurationError::ProviderInvoke(e.to_string()))?;

    match wit_result {
        Ok(config) => Ok(config.into()),
        Err(e) => Err(map_provider_error(e)),
    }
}

fn map_provider_error(
    e: wasmos::configuration::types::ConfigurationError,
) -> ConfigurationError {
    use wasmos::configuration::types::ConfigurationError as W;
    match e {
        W::NotFound => ConfigurationError::NotFound,
        W::Io(s) => ConfigurationError::Io(s),
        W::Invalid(s) => ConfigurationError::Invalid(s),
        W::SignatureInvalid(s) => ConfigurationError::SignatureInvalid(s),
        W::Internal(s) => ConfigurationError::ProviderInternal(s),
    }
}
