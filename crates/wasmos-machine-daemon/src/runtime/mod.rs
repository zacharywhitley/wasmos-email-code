//! `MachineRuntime` and `CapabilityRuntime` — the pluggable
//! ownership shapes.
//!
//! `MachineRuntime` realizes a machine URN into a running thing
//! whose lifetime is bound to the daemon (and NOT to any CLI
//! client), and offers an independent liveness probe.
//!
//! `CapabilityRuntime` (slice 6) launches a provisioned
//! capability inside an existing machine realization, keyed by
//! machine URN + capability id. The daemon models ownership as
//! a tree — a `Realization` owns its `CapabilityInstance`s and
//! tears them down when the machine itself is torn down. On
//! macOS this ownership is modeled in the data structures only;
//! both machine and capability are native sibling processes.
//! On Firecracker (slice 3b) it becomes real containment.

use std::collections::HashMap;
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
    pub realization_state_dir: std::path::PathBuf,
    pub inner: Box<dyn RealizationInner>,
    pub notes: Vec<String>,
    /// Capability instances launched inside this realization.
    /// Teardown of the realization MUST teardown every entry here.
    pub capabilities: HashMap<String, CapabilityInstance>,
    /// Ephemeral session attachments. Owned by this realization;
    /// machine death terminates all of them.
    pub sessions: HashMap<String, Session>,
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

// ----------------------------------------------------------------
// Capability runtime — slice 6.
// ----------------------------------------------------------------

/// A long-running capability process the daemon owns, launched
/// inside a specific machine realization. Teardown of the parent
/// `Realization` tears this down too (ownership tree).
pub struct CapabilityInstance {
    pub capability_id: String,
    pub instance_id: String,
    pub pid: Option<i32>,
    pub provider: &'static str,
    pub inner: Box<dyn CapabilityInstanceInner>,
    pub notes: Vec<String>,
}

#[async_trait]
pub trait CapabilityInstanceInner: Send + Sync {
    async fn probe(&mut self) -> RuntimeState;
    async fn teardown(&mut self);
}

#[async_trait]
pub trait CapabilityRuntime: Send + Sync {
    fn name(&self) -> &'static str;

    fn can_run(&self, capability_id: &str) -> bool;

    /// Launch the capability from a machine-owned artifact path.
    /// `realization_state_dir` is the daemon-owned transient
    /// directory for THIS realization — used for the capability's
    /// log file. `machine_durable_dir` is the machine's durable
    /// storage; the capability's cwd. The capability process must
    /// be spawned so that:
    ///   - it is a direct child of the daemon (so it survives the
    ///     CLI client),
    ///   - the daemon owns the Child handle (so teardown is explicit),
    ///   - its stdin is a kept-open pipe held by the daemon (same
    ///     pattern as the machine sentinel — EOF kills the child),
    ///   - its stdout/stderr are captured to a log in the
    ///     realization state dir.
    async fn start(
        &self,
        machine_urn: &str,
        capability_id: &str,
        artifact_path: &Path,
        machine_durable_dir: &Path,
        realization_state_dir: &Path,
    ) -> Result<CapabilityInstance, CapabilityRuntimeError>;
}

#[derive(Debug, thiserror::Error)]
pub enum CapabilityRuntimeError {
    #[error("no capability runtime for '{0}'")]
    NoRuntime(String),
    #[error("artifact missing: {0}")]
    ArtifactMissing(String),
    #[error("spawn failed: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("other: {0}")]
    Other(String),
}

pub fn pick_capability_runtime<'a>(
    registry: &'a [Box<dyn CapabilityRuntime>],
    capability_id: &str,
) -> Option<&'a dyn CapabilityRuntime> {
    registry
        .iter()
        .find(|p| p.can_run(capability_id))
        .map(|b| b.as_ref())
}

pub fn default_capability_registry() -> Vec<Box<dyn CapabilityRuntime>> {
    vec![Box::new(claude_exec::ClaudeExecCapabilityRuntime::new())]
}

// ----------------------------------------------------------------
// Session (slice 7) — ephemeral human attachment to a realization.
// ----------------------------------------------------------------
//
// A `Session` is an ephemeral attachment to a running machine
// realization. Unlike `CapabilityInstance`, it is not declared in
// Desired state — it is created by `wasmmachine connect` and
// torn down on client disconnect. Owned by the parent
// `Realization` so machine death terminates every session.
//
// The provider decides what the session IS. The slice-7
// implementation on macOS spawns `/bin/bash` as a daemon child
// with piped stdin/stdout/stderr and listens on a per-session
// UDS; the client connects to that UDS and reads/writes raw
// bytes. No PTY (slice-7 non-goal unless proven necessary).

pub struct Session {
    pub session_id: String,
    pub pid: Option<i32>,
    pub provider: &'static str,
    pub io_socket_path: std::path::PathBuf,
    pub inner: Box<dyn SessionInner>,
    pub notes: Vec<String>,
}

#[async_trait]
pub trait SessionInner: Send + Sync {
    async fn probe(&mut self) -> RuntimeState;
    async fn teardown(&mut self);
    /// Issue a terminal resize. Returns false if the session is
    /// not PTY-backed. Default implementation returns false so
    /// non-PTY session providers don't need to implement it.
    async fn resize(&mut self, _cols: u16, _rows: u16) -> bool {
        false
    }
}

#[async_trait]
pub trait SessionProvider: Send + Sync {
    fn name(&self) -> &'static str;

    /// Attach a new session to this realization. `machine_name`
    /// is the human-readable name. `provisioned_capability_bin_dirs`
    /// is the list of `<durable>/capabilities/<id>/bin/` paths
    /// that should be prepended to the session's PATH.
    /// `terminal`, when present, requests an interactive PTY
    /// session with the given dimensions and TERM; when absent,
    /// the session is a non-interactive piped shell (slice-7
    /// byte path).
    async fn attach(
        &self,
        machine_urn: &str,
        machine_name: &str,
        instance_id: &str,
        machine_durable_dir: &std::path::Path,
        realization_state_dir: &std::path::Path,
        provisioned_capability_bin_dirs: &[std::path::PathBuf],
        terminal: Option<crate::wire::TerminalRequest>,
    ) -> Result<Session, SessionError>;
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("other: {0}")]
    Other(String),
}

pub fn default_session_provider() -> Box<dyn SessionProvider> {
    Box::new(shell_session::ShellSessionProvider::new())
}

pub mod wasmtime_child;
pub mod claude_exec;
pub mod machine_user;
pub mod shell_session;

#[cfg(target_os = "linux")]
pub mod firecracker;
