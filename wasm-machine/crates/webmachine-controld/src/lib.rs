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
pub mod placement;

use std::sync::Arc;

use axum::extract::FromRef;
use passkey_server::PasskeyState;

/// Shared control plane state.
///
/// Cloned into every axum handler via `with_state(state)`. All interior
/// mutability is behind `Arc<Mutex<...>>` (or `PasskeyState` — the
/// passkey-server state owns its own interior mutability).
#[derive(Clone)]
pub struct ControlState {
    pub config: config::ControlConfig,
    pub admission: Arc<tokio::sync::Mutex<admission::AdmissionController>>,
    pub placement: Arc<tokio::sync::Mutex<placement::PlacementController>>,
    pub signing_key: Arc<ed25519_dalek::SigningKey>,
    /// Passkey state; `None` means auth is disabled (dev mode) and every
    /// gated route yields a synthetic `dev` principal.
    pub auth: Option<PasskeyState>,
}

/// `passkey-server` mounts its sub-router with `.with_state(...)` where
/// the state is `PasskeyState`. Nesting under our composite `ControlState`
/// works because `FromRef` projects the inner `PasskeyState`.
///
/// Only mount the `/v1/auth` sub-router when `state.auth.is_some()` —
/// this `FromRef` panics in dev mode, which is fine because the router
/// factory guards the mount.
impl FromRef<ControlState> for PasskeyState {
    fn from_ref(input: &ControlState) -> Self {
        input
            .auth
            .clone()
            .expect("PasskeyState requested from ControlState in dev mode; guard the mount")
    }
}
