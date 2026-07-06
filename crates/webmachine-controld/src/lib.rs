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
pub mod consent_ws;
pub mod placement;

pub use webmachine_webauthn as webauthn_broker;

use std::sync::Arc;
use tokio::sync::Mutex;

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
}
