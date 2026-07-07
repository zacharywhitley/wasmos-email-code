//! Host-side bindgen! macro invocation, the async `Host` impl that
//! receives the guest's `webauthn-broker.assert(..)` call, and the
//! per-store [`HostCtx`] holding the real
//! [`HostWebauthnBroker`](webmachine_webauthn::HostWebauthnBroker)
//! that dispatch flows through.
//!
//! # Phase 2 delta from Phase 1
//!
//! * `bindgen!` invocation: `imports: { default: async | trappable }`
//!   — wasmtime 45's syntax for "every imported function is
//!   trappable AND is generated as `async fn` on the Host trait".
//!   The old sync stub trait is gone; the generated `Host` trait's
//!   `assert` is `async fn`.
//! * `HostCtx::broker` is now `Arc<dyn HostWebauthnBroker>` — the
//!   real async broker.  Phase 1's `StubBroker` is retired.
//! * Two new fields on `HostCtx` — `machine_id` and
//!   `caller_session_id` — that the Host impl uses to OVERWRITE the
//!   guest-supplied `session_id`/`machine_id` before dispatch.  This
//!   is the "host-stamped; guest input is ignored" contract from
//!   wit/webauthn-broker.wit's doc-comments.
//! * `now_ms` — injected clock closure so tests can pin
//!   `issued_at_ms`.  Prod uses `SystemTime::now()`.

use std::collections::HashMap;
use std::sync::Arc;

use wasmtime::Engine;
use wasmtime::component::{Linker, ResourceTable};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use webmachine_duck_extensions::{ContentStore, ExtensionCatalog};
use webmachine_webauthn::HostWebauthnBroker;
use webmachine_webauthn::broker::{AssertRequest, WebauthnError};

use crate::extension_loader::LoadedExtensionState;
use crate::limits::CellResourceLimits;

// pathfinder.wit lives at `wit/pathfinder/` and its webauthn-broker
// dep is symlinked in under `deps/`.  The path is resolved relative
// to this crate's Cargo.toml.  We point at the subdirectory (not the
// top-level `wit/`) because wit-parser treats each directory as a
// single package — see wit/pathfinder/pathfinder.wit for the full
// rationale.
//
// `imports: { default: async | trappable }`:
// * `trappable` — every imported function returns
//   `wasmtime::Result<Result<T, E>>`; the outer Result is the
//   trap/error channel, the inner is the WIT `result<T, E>`.
// * `async` — the generated `Host` trait's methods are `async fn`.
//   This is required because our real broker's
//   `HostWebauthnBroker::assert` is `async fn` (the UserConsent path
//   awaits a browser round trip) and we bridge that future
//   through the wasm boundary without `block_on`.
wasmtime::component::bindgen!({
    path: "../../wit/pathfinder",
    world: "pathfinder",
    imports: { default: async | trappable },
});

use webmachine::webauthn::webauthn_broker as broker_iface;

/// Type alias for the injected clock closure so `HostCtx::new` and
/// downstream `Runtime::run_batch` signatures don't spell out the
/// whole trait object every time.  Production callers pass a closure
/// that reads `SystemTime::now()`; tests pin the return value so the
/// `issued_at_ms` field is deterministic.
pub type NowMs = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Per-store host state.
///
/// * `wasi` + `table` — required by `wasmtime_wasi::WasiView`.
/// * `webauthn` — the async broker dispatch flows through.  Owning
///   as `Arc<dyn>` so the same broker (with its ed25519 signing key
///   + manifest) can be shared across many Store's if the caller
///   chooses.
/// * `machine_id` + `caller_session_id` — host-stamped identity that
///   the Host impl OVERWRITES onto every AssertRequest before
///   dispatch (guest-supplied values are ignored).
/// * `now_ms` — injected clock the Host impl passes to
///   `broker.assert()` as `now_ms`.  Prod supplies SystemTime::now();
///   tests pin a constant.
pub struct HostCtx {
    pub wasi: WasiCtx,
    pub table: ResourceTable,
    pub webauthn: Arc<dyn HostWebauthnBroker>,
    pub machine_id: String,
    pub caller_session_id: Option<String>,
    pub now_ms: NowMs,
    /// Per-Store resource caps.  `Runtime::run_batch` attaches this
    /// to the store via `store.limiter(|ctx| &mut ctx.limits)` so
    /// wasmtime enforces `memory.grow` / `table.grow` caps at every
    /// attempt.  Kept `pub` so external embedders that build their
    /// own Store shapes can read/mutate it.
    pub limits: CellResourceLimits,
    /// A handle on the engine that owns this Store — Phase 2's
    /// extension-loader `load()` needs it to `Component::from_binary`
    /// the extension bytes before pushing a resource handle.
    ///
    /// Cheap to hold: `wasmtime::Engine` is `Clone` (it's Arc-inside).
    pub engine: Engine,
    /// Optional per-cell catalog of DuckDB extension names →
    /// content digests, consumed by the Phase 2 extension-loader
    /// host impl.  `None` means the loader import is registered but
    /// every call returns `LoaderError::PolicyDenied` — belt-and-
    /// suspenders default so a cell that never opted in to the
    /// loader cannot accidentally load an extension.
    pub extension_catalog: Option<Arc<ExtensionCatalog>>,
    /// Optional per-cell content store for extension `.wasm` blobs,
    /// keyed by the digest strings that appear in the catalog.
    /// Pairs with `extension_catalog` — both must be `Some` for the
    /// loader to serve a `load()`.
    pub extension_content_store: Option<Arc<dyn ContentStore>>,
    /// Live `loaded-extension` resource state, keyed by the u32 rep
    /// that appears in the corresponding `Resource<LoadedExtension>`
    /// handle.  The generated `LoadedExtension` marker is an
    /// uninhabited enum, so we cannot store state in the
    /// `ResourceTable` directly — see
    /// `crate::extension_loader`'s module doc-comment for the
    /// full rationale.  The map's lifetime is tied to the
    /// resource's WIT `drop()` call, which removes the entry.
    pub loaded_extensions: HashMap<u32, LoadedExtensionState>,
    /// The next rep to hand out from `extension-loader/load`.
    /// Starts at 1 so `0` remains "no such handle" (an implicit
    /// sentinel useful when reasoning about a wrap-around).
    pub next_ext_rep: u32,
}

impl HostCtx {
    /// Convenience constructor.  Callers who need finer control over
    /// the `WasiCtxBuilder` (stdio pipes, env vars) build it
    /// themselves and stuff the fields directly.
    ///
    /// `limits` defaults to [`CellResourceLimits::defaults`] — the
    /// caller can mutate `HostCtx.limits` before handing the ctx to
    /// `Store::new` if a per-cell override is needed.
    pub fn new(
        wasi: WasiCtx,
        webauthn: Arc<dyn HostWebauthnBroker>,
        machine_id: impl Into<String>,
        caller_session_id: Option<String>,
        now_ms: NowMs,
        engine: Engine,
    ) -> Self {
        Self {
            wasi,
            table: ResourceTable::new(),
            webauthn,
            machine_id: machine_id.into(),
            caller_session_id,
            now_ms,
            limits: CellResourceLimits::defaults(),
            engine,
            extension_catalog: None,
            extension_content_store: None,
            loaded_extensions: HashMap::new(),
            next_ext_rep: 1,
        }
    }
}

impl WasiView for HostCtx {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

// The async bindgen (imports: { default: async }) generates a Host
// trait whose methods are `async fn`.  wasmtime 45's macro expansion
// emits `async fn` directly (not `impl Future` boxes), so we mirror
// that shape here.  The trait is NOT `#[async_trait]` — the
// bindgen-generated version uses the modern `async fn in trait` shape.
impl broker_iface::Host for HostCtx {
    async fn assert(
        &mut self,
        req: broker_iface::AssertRequest,
    ) -> wasmtime::Result<Result<broker_iface::Assertion, broker_iface::BrokerError>> {
        // The WIT contract (wit/webauthn-broker.wit) is that
        // session-id and machine-id are HOST-STAMPED — the guest
        // cannot impersonate a different session or machine.  We
        // ignore whatever the guest supplied and overwrite with the
        // caller-configured values.  A guest test that supplies
        // `hostile` values relies on this to prove the mechanism.
        let host_req = AssertRequest {
            relying_party: req.relying_party,
            challenge: req.challenge,
            origin: req.origin,
            session_id: self.caller_session_id.clone().unwrap_or_default(),
            machine_id: self.machine_id.clone(),
            purpose: req.purpose,
        };
        let now = (self.now_ms)();
        // Clone the Arc so the future is not tied to `&mut self` — the
        // bindgen-generated fn wants `Send`-able returns and the
        // broker call itself takes `&self`, so an Arc clone is the
        // cheapest way to detach from the self borrow.
        let broker = self.webauthn.clone();
        match broker.assert(&host_req, now).await {
            Ok(a) => Ok(Ok(broker_iface::Assertion {
                credential_id: a.credential_id,
                signature: a.signature,
                client_data_json: a.client_data_json,
                authenticator_data: a.authenticator_data,
                issued_at_ms: a.issued_at_ms,
            })),
            Err(e) => Ok(Err(map_webauthn_error(&e))),
        }
    }

    async fn list_credentials(
        &mut self,
        _session_id: String,
    ) -> wasmtime::Result<Vec<broker_iface::CredentialSummary>> {
        // Phase 2 doesn't need list-credentials for the pathfinder;
        // returning the empty list is the honest answer against the
        // current broker (it doesn't index credentials by session).
        // Wiring the async signature costs nothing.
        Ok(vec![])
    }
}

/// Best-effort mapping from the rich `WebauthnError` (which carries
/// extra detail strings) to the enum-only WIT `broker-error`.
fn map_webauthn_error(e: &WebauthnError) -> broker_iface::BrokerError {
    match e {
        WebauthnError::RelyingPartyNotAllowed { .. } => {
            broker_iface::BrokerError::RelyingPartyNotAllowed
        }
        WebauthnError::NoCredential { .. } => broker_iface::BrokerError::NoCredential,
        WebauthnError::NoLiveBrowser => broker_iface::BrokerError::NoLiveBrowser,
        WebauthnError::UserDeclined => broker_iface::BrokerError::UserDeclined,
        WebauthnError::Timeout => broker_iface::BrokerError::Timeout,
        WebauthnError::SessionRevoked { .. } => broker_iface::BrokerError::SessionRevoked,
        WebauthnError::BrokerError { .. } => broker_iface::BrokerError::BrokerError,
    }
}

/// Wire WASIp2 (async), the pathfinder broker interface, and the
/// Phase 2 extension-loader interface into `linker`.  Called once at
/// `Runtime::new` time and reused across every `run_batch`
/// invocation.
///
/// The extension-loader import is registered UNCONDITIONALLY — even
/// when no cell will ever wire an `extension_catalog`.  The Host impl
/// defends against a missing catalog by returning
/// `LoaderError::PolicyDenied` (see `extension_loader.rs`); this way
/// a guest that imports the loader interface can still instantiate
/// against a stock runtime, and the policy check is deterministic
/// rather than a wasmtime linker-side "missing import" error.
pub(crate) fn add_to_linker(linker: &mut Linker<HostCtx>) -> anyhow::Result<()> {
    // Async bindings — the engine has async execution enabled (see
    // engine.rs) and every wasip2 interface goes through
    // wasmtime-wasi's async surface.  `add_to_linker_async` covers
    // the full wasi:cli/{command,stdio,exit,filesystem,clocks,…} set
    // that a wasip2 std guest imports.
    wasmtime_wasi::p2::add_to_linker_async(linker)?;
    broker_iface::add_to_linker::<HostCtx, HasHost>(linker, |ctx: &mut HostCtx| ctx)?;
    crate::extension_loader::add_to_linker(linker)?;
    Ok(())
}

// wasmtime 45's per-interface `add_to_linker` takes a `HasData` type
// parameter that names the concrete `Data<'a>` fed to the closure.
// For a plain `&mut HostCtx` view this is the trivial impl.
struct HasHost;

impl wasmtime::component::HasData for HasHost {
    type Data<'a> = &'a mut HostCtx;
}

/// Re-exports of the bindgen-generated WIT types so downstream
/// callers (Phase 3's execd `EmbeddedRuntime`) have ONE canonical
/// shape.  Deliberately re-exported from the crate root via
/// `pub use runtime::wit`.
pub mod wit {
    pub use super::broker_iface::{
        Assertion, AssertRequest, BrokerError, CredentialSummary,
    };
}
