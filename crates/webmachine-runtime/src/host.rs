//! Host-side bindgen! macro invocation, the `Host` impl that receives
//! the guest's `webauthn-broker.assert(..)` call, and the sync
//! [`StubBroker`] trait Phase 1 tests plug in.
//!
//! # Phase 2 delta
//!
//! Phase 2 will:
//!
//! 1. Flip the `bindgen!` invocation to `async: true` so the
//!    generated `Host` trait's methods are `async fn`.
//! 2. Replace `Arc<dyn StubBroker>` with `Arc<dyn HostWebauthnBroker>`
//!    (the async trait already defined in
//!    `webmachine-webauthn::broker`).
//! 3. Delete `HardcodedStub`.
//! 4. Move `HostCtx.broker` to the real dispatcher.
//!
//! Everything else — `HostCtx` shape, `WasiView` impl, `add_to_linker`
//! signature — stays as-is.

use std::sync::Arc;

use wasmtime::component::{Linker, ResourceTable};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use webmachine_webauthn::broker::{AssertRequest, DelegatedAssertion, WebauthnError};

// pathfinder.wit lives at `wit/pathfinder/` and its webauthn-broker
// dep is symlinked in under `deps/`.  The path is resolved relative
// to this crate's Cargo.toml.  We point at the subdirectory (not the
// top-level `wit/`) because wit-parser treats each directory as a
// single package — see wit/pathfinder/pathfinder.wit for the full
// rationale.
//
// `imports: { default: trappable }` makes every imported function
// return `wasmtime::Result<Result<T, E>>` — the outer `Result` is the
// trap/error channel, the inner is the WIT `result<T, E>`.  Phase 1's
// stub only ever returns Ok, but wiring the trappable path now costs
// nothing.
wasmtime::component::bindgen!({
    path: "../../wit/pathfinder",
    world: "pathfinder",
    imports: { default: trappable },
});

use webmachine::webauthn::webauthn_broker as broker_iface;

/// Sync mirror of `HostWebauthnBroker` — Phase 2 will swap uses of
/// this trait for `Arc<dyn HostWebauthnBroker>` (async) and flip the
/// bindgen! macro to `async: true`.
///
/// The whole reason this exists as its own trait is so Phase 1 can
/// keep the entire crate synchronous (no tokio runtime inside
/// `run_component`) while still exercising the exact same shape of
/// wiring — Store, Linker, `impl Host for HostCtx`, `Arc<dyn _>` on
/// the state.  Nothing about `Runtime` changes when Phase 2 lands.
pub trait StubBroker: Send + Sync {
    fn assert(&self, req: &AssertRequest) -> Result<DelegatedAssertion, WebauthnError>;
}

/// Hardcoded Phase-1 stub.  The point of the pathfinder is that the
/// guest reaches THIS `assert` — no real crypto involved.  The
/// integration test greps for `credential_id: "hello"` and
/// `issued_at_ms: 42` on stdout to prove the WIT boundary carried
/// both a string and a `u64` intact.
pub struct HardcodedStub;

impl StubBroker for HardcodedStub {
    fn assert(&self, _req: &AssertRequest) -> Result<DelegatedAssertion, WebauthnError> {
        Ok(DelegatedAssertion {
            credential_id: "hello".to_string(),
            signature: "AAAA".to_string(),
            // base64url of "{}" — real client-data-json shape, so a
            // future guest-side assertion-validating test could still
            // parse it.
            client_data_json: "e30".to_string(),
            authenticator_data: "AAAA".to_string(),
            issued_at_ms: 42,
        })
    }
}

/// Per-store host state.
///
/// `WasiCtx` and `ResourceTable` are the two things `wasmtime-wasi`
/// requires; `broker` is the Phase-1 stub the `Host` impl below
/// dispatches into.
pub struct HostCtx {
    pub wasi: WasiCtx,
    pub table: ResourceTable,
    pub broker: Arc<dyn StubBroker>,
}

impl WasiView for HostCtx {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl broker_iface::Host for HostCtx {
    fn assert(
        &mut self,
        req: broker_iface::AssertRequest,
    ) -> wasmtime::Result<Result<broker_iface::Assertion, broker_iface::BrokerError>> {
        // WIT `record` -> host struct; dispatch; convert back.  Phase
        // 2 will keep this shape and just await the async result.
        let host_req = AssertRequest {
            relying_party: req.relying_party,
            challenge: req.challenge,
            origin: req.origin,
            session_id: req.session_id,
            machine_id: req.machine_id,
            purpose: req.purpose,
        };
        match self.broker.assert(&host_req) {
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

    fn list_credentials(
        &mut self,
        _session_id: String,
    ) -> wasmtime::Result<Vec<broker_iface::CredentialSummary>> {
        // Phase 1 only exists to exercise `assert`.  Returning the
        // empty list is the honest answer (no credentials registered
        // against this stub) and satisfies the WIT contract.
        Ok(vec![])
    }
}

/// Best-effort mapping from the rich `WebauthnError` (which carries
/// extra detail strings) to the enum-only WIT `broker-error`.
/// Phase 1 only ever hits `broker_error` in the sync-stub path, but
/// wiring the mapping up front means Phase 2 diff-only replaces the
/// broker impl without touching this file.
fn map_webauthn_error(e: &WebauthnError) -> broker_iface::BrokerError {
    match e {
        WebauthnError::RelyingPartyNotAllowed { .. } => broker_iface::BrokerError::RelyingPartyNotAllowed,
        WebauthnError::NoCredential { .. } => broker_iface::BrokerError::NoCredential,
        WebauthnError::NoLiveBrowser => broker_iface::BrokerError::NoLiveBrowser,
        WebauthnError::UserDeclined => broker_iface::BrokerError::UserDeclined,
        WebauthnError::Timeout => broker_iface::BrokerError::Timeout,
        WebauthnError::SessionRevoked { .. } => broker_iface::BrokerError::SessionRevoked,
        WebauthnError::BrokerError { .. } => broker_iface::BrokerError::BrokerError,
    }
}

/// Wire WASIp2 + the pathfinder broker interface into `linker`.
/// Called once at `Runtime::new` time and reused across every
/// `run_component` invocation.
pub(crate) fn add_to_linker(linker: &mut Linker<HostCtx>) -> anyhow::Result<()> {
    // Sync bindings — Phase 1 doesn't need a tokio reactor at
    // instantiation time.  `add_to_linker_sync` uses a per-store
    // block_on internally for the wasip2 interfaces that *do* need to
    // await (streams, tcp), which is fine because the toy guest
    // never actually calls them.
    wasmtime_wasi::p2::add_to_linker_sync(linker)?;
    broker_iface::add_to_linker::<HostCtx, HasHost>(linker, |ctx: &mut HostCtx| ctx)?;
    Ok(())
}

// wasmtime 45's per-interface `add_to_linker` takes a `HasData` type
// parameter that names the concrete `Data<'a>` fed to the closure.
// For a plain `&mut HostCtx` view this is the trivial impl.
struct HasHost;

impl wasmtime::component::HasData for HasHost {
    type Data<'a> = &'a mut HostCtx;
}
