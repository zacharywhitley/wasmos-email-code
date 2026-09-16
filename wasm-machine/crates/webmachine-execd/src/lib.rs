//! `webmachine-execd` — multi-tenant execution host.
//!
//! Hosts many execution cells. Each cell is one isolated machine
//! instance. Accepts signed execution requests from controld. MUST
//! NOT modify policy, admit capabilities, or expand authority.
//!
//! The crate exposes its modules as a library so integration tests can
//! exercise the [`backend::CellBackend`] trait against real cells
//! without going through the axum HTTP surface. Consumers outside the
//! test binary should stay on the HTTP API — the module surface is
//! internal-use-only and may churn.

use std::sync::Arc;
use tokio::sync::Mutex;

pub mod api;
pub mod backend;
pub mod cache;
pub mod cell;
pub mod config;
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
