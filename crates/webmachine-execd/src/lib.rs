//! `webmachine-execd` — multi-tenant execution host.
//!
//! Hosts many execution cells.  Each cell is one isolated machine
//! instance.  Accepts signed execution requests from controld.  MUST
//! NOT modify policy, admit capabilities, or expand authority.
//!
//! # Public shape (Phase 3 Stage 2)
//!
//! The crate exposes its modules as a library so integration tests
//! (`tests/backend_parity.rs`, `tests/embedded_pty.rs`) can exercise
//! the [`backend::CellBackend`] trait + its two implementations
//! against real wasip2 guests without going through the axum HTTP
//! surface.
//!
//! Consumers outside the test binary should stay on the HTTP API —
//! the module surface is internal-use-only and may churn.
//!
//! # Phase 3 Stage 3 clippy gate
//!
//! `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`
//! forces production code paths to typed-error handling.  Test-only
//! code paths carry a scoped `#[allow]` at the module boundary where
//! needed.  Rationale: an unwrap on the host-side path is a panic;
//! phase3-isolation-design "panic_containment" (b) forbids them.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use tokio::sync::Mutex;

pub mod api;
pub mod backend;
pub mod cache;
pub mod cell;
pub mod config;
pub mod consent_client;
pub mod pty;

/// Shared execution host state — passed into the axum router as
/// axum::State, and consumed by parity tests that boot the router
/// in-process.
#[derive(Clone)]
pub struct ExecState {
    pub config: config::ExecConfig,
    pub cell_manager: Arc<Mutex<cell::CellManager>>,
    pub cache: Arc<cache::ArtifactCache>,
}
