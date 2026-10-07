//! `MachineRuntime` — the pluggable ownership shape.
//!
//! A runtime realizes a machine URN into a running thing whose
//! lifetime is bound to the daemon (and NOT to any CLI client),
//! and offers an independent liveness probe for later observation.
//!
//! The trait is deliberately narrow for slice 3: realize, probe,
//! release. No stop semantics. No capability provisioning. No
//! connect. Those are later slices and will be added by
//! extending the trait, not by widening what Slice 3 asked for.

use std::path::Path;

use async_trait::async_trait;

use crate::wire::RuntimeState;

/// A long-running process the daemon owns, representing one
/// machine's runtime realization. `inner` is private to the
/// provider; the daemon only interacts with it through the
/// trait methods.
pub struct Realization {
    pub instance_id: String,
    pub pid: Option<i32>,
    pub provider: &'static str,
    pub machine_durable_dir: Option<std::path::PathBuf>,
    pub inner: Box<dyn RealizationInner>,
    pub notes: Vec<String>,
}

/// Provider-private realization state. `probe` is the independent
/// liveness check — it must NOT return `Running` just because the
/// daemon's HashMap still contains an entry. It must inspect
/// kernel-visible state (process liveness, API socket, etc.).
#[async_trait]
pub trait RealizationInner: Send + Sync {
    async fn probe(&mut self) -> RuntimeState;

    /// Attempt a best-effort cleanup. Called when the daemon
    /// decides to drop this realization (e.g. because `probe`
    /// returned `Dead`). Must be idempotent.
    async fn teardown(&mut self);
}

/// What the daemon asks a provider to produce.
#[async_trait]
pub trait MachineRuntime: Send + Sync {
    fn name(&self) -> &'static str;

    /// Build a realization for this URN. `state_dir` is the
    /// daemon-owned transient directory the runtime may use for
    /// its own ephemeral state (sockets, logs, boot filesystems).
    /// `machine_durable_dir`, when provided, is a host path owned
    /// by the machine (not by the daemon or the realization); the
    /// provider mounts it into the realization as a hard-wired
    /// WASI preopen at `/machine` — the slice-4 M1-01 PARTIAL
    /// seam. Everything else about declared authority remains
    /// unenforced.
    async fn realize(
        &self,
        machine_urn: &str,
        state_dir: &Path,
        machine_durable_dir: Option<&Path>,
    ) -> Result<Realization, RealizeError>;
}

#[derive(Debug, thiserror::Error)]
pub enum RealizeError {
    #[error("provider not available on this host: {0}")]
    Unavailable(String),
    #[error("spawn failed: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("realization failed: {0}")]
    Other(String),
}

pub mod wasmtime_child;

#[cfg(target_os = "linux")]
pub mod firecracker;
