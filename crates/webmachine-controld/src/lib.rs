//! webmachine-controld — control plane daemon (library crate).
//!
//! `main.rs` is a thin binary wrapper around this library. Exposing the
//! internals as a library is what lets integration tests (in `tests/*.rs`)
//! build a real `axum` router in-process and drive real HTTP requests against
//! the real handlers.

pub mod admission;
pub mod api;
pub mod auth;
pub mod config;
pub mod consent_http;
pub mod consent_ws;
pub mod placement;

pub use webmachine_webauthn as webauthn_broker;

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

/// Registry of execd host bearer tokens keyed by host_id. Populated at
/// `/v1/hosts/register` (when a host presents an `execd_auth_token`) and
/// consulted by the `ExecHostPrincipal` extractor. Kept in-memory only for
/// the MVP; a persistent store is a follow-up.
pub type ExecHostRegistry = Arc<Mutex<HashMap<String, String>>>;

/// Shared control plane state.
///
/// Cloned into every axum handler via `with_state(state)`. All interior
/// mutability is behind `Arc<Mutex<...>>` (or `Arc<AuthState>` — AuthState
/// keeps its own interior mutability).
#[derive(Clone)]
pub struct ControlState {
    pub config: config::ControlConfig,
    pub admission: Arc<Mutex<admission::AdmissionController>>,
    pub placement: Arc<Mutex<placement::PlacementController>>,
    pub signing_key: Arc<ed25519_dalek::SigningKey>,
    /// WebAuthn state; `None` means auth is disabled (dev mode) and every
    /// gated route yields a synthetic `dev` principal.
    pub auth: Option<Arc<auth::AuthState>>,
    pub consent: Arc<consent_ws::ConsentRegistry>,
    /// Execd host bearer tokens. Consulted by the `ExecHostPrincipal`
    /// extractor on `POST /v1/consent/request` and populated by the
    /// `/v1/hosts/register` endpoint when a shared token is provided.
    pub exec_hosts: ExecHostRegistry,
}
