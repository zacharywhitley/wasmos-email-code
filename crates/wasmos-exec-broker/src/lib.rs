//! ADR-0035 Phase-1 execution broker.
//!
//! This crate ships *vocabulary only*: the types and traits a
//! capability (e.g. [`wasmos-capability-cargo`]) uses to describe
//! what it needs, and the trait a provider (e.g.
//! [`wasmos-exec-provider-local`] today, Firecracker/Fly/GCP later)
//! implements. The crate is deliberately infrastructure-agnostic —
//! it depends only on tokio primitives, async-trait, and the kinds
//! of types that would otherwise be re-invented at each layer.
//!
//! # The layering invariant
//!
//! ```text
//! Agent         ──▶ Capability           (what the agent invokes)
//! Capability    ──▶ ExecutionRequirement (what the environment needs)
//! Broker        ──▶ ExecutionProvider    (which provider satisfies)
//! Provider      ──▶ Infrastructure       (how a worker is produced)
//! ```
//!
//! A capability MUST NOT reference a specific provider.
//! A broker MUST NOT reference specific infrastructure.
//! Only providers may name Firecracker, Fly, GCP, AWS, etc.
//!
//! See `docs/adr/ADR-0035-native-build-capability.md` for the full
//! rationale.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, Mutex};

// ---------------------------------------------------------------
// Execution requirement
// ---------------------------------------------------------------

/// What the environment needs to look like for a capability to run.
///
/// Capability code constructs this from the invocation it was handed
/// and passes it to the broker. The capability MUST NOT name a
/// provider — "I need Rust stable on x86_64 with 8 preferred CPUs"
/// is a requirement; "I need a Firecracker VM" is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionRequirement {
    /// Whether the capability needs native execution or whether a
    /// Wasm sandbox would satisfy it. `Native` for cargo; later
    /// capabilities (e.g. a hypothetical pure-Wasm `yamlfmt`) might
    /// pick `Wasm`.
    pub runtime: RuntimeKind,
    /// Required instruction-set architecture of the worker.
    /// `Any` lets the broker route to whatever is available.
    pub architecture: Architecture,
    /// A short description of the toolchain the capability needs
    /// pre-installed on the worker. Phase-1 uses `(family, toolchain)`
    /// pairs (e.g. `("rust", "stable")`); later phases may extend to
    /// a structured constraint language.
    pub environment: EnvironmentReq,
    /// Resource hints. Providers interpret as a floor + preference.
    pub resources: Resources,
    /// What the capability intends to do with the network inside the
    /// worker. Providers enforce this at the VM/firewall layer.
    pub network: NetworkPolicy,
    /// How long the capability expects the lease to be useful for.
    /// A broker may issue a lease shorter than `ttl` and ask the
    /// capability to renew.
    pub ttl: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeKind {
    /// Full native execution. The provider owns isolation.
    Native,
    /// Wasm-sandboxed execution; included for symmetry — Phase 1
    /// providers may always answer `can_satisfy(Wasm) = false`.
    Wasm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Architecture {
    X86_64,
    Aarch64,
    /// Broker may pick whichever matches a provider.
    Any,
}

impl Architecture {
    /// The host architecture at compile time. Useful for the local
    /// provider's `can_satisfy` and for a capability that wants to
    /// default to "same arch as the agent."
    pub const HOST: Architecture = {
        #[cfg(target_arch = "x86_64")]
        {
            Architecture::X86_64
        }
        #[cfg(target_arch = "aarch64")]
        {
            Architecture::Aarch64
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            Architecture::Any
        }
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentReq {
    /// Toolchain family: `"rust"`, `"clang"`, `"go"`, `"node"`, …
    pub family: String,
    /// Within the family: `"stable"`, `"1.84.0"`, `"nightly"`, …
    pub toolchain: String,
}

impl EnvironmentReq {
    pub fn rust_stable() -> Self {
        Self {
            family: "rust".into(),
            toolchain: "stable".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resources {
    pub cpu_min: u32,
    pub cpu_preferred: u32,
    pub memory_min_mib: u64,
    pub memory_preferred_mib: u64,
}

impl Resources {
    /// A sensible default for cargo compilations.
    pub const CARGO_DEFAULT: Resources = Resources {
        cpu_min: 2,
        cpu_preferred: 8,
        memory_min_mib: 4 * 1024,
        memory_preferred_mib: 16 * 1024,
    };
}

/// Network policies named by their *purpose*, not by host lists.
/// Providers translate these into egress firewall rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkPolicy {
    /// No egress at all.
    Offline,
    /// Just enough to resolve crates.io, static.crates.io, and the
    /// common Git dependency hosts. Providers may extend the host
    /// list conservatively.
    CargoStandard,
    /// A capability that knows what it is doing may name explicit
    /// destinations. The broker may still refuse the policy per
    /// deployment configuration.
    Custom(Vec<String>),
}

// ---------------------------------------------------------------
// Lease
// ---------------------------------------------------------------

/// Opaque identifier for a lease. The provider's internal worker id
/// is NOT exposed through this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LeaseId(uuid::Uuid);

impl LeaseId {
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4())
    }
    pub fn as_uuid(&self) -> uuid::Uuid {
        self.0
    }
}

impl Default for LeaseId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for LeaseId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A capability token granting the broker (and no one else) the
/// right to execute against this lease. Opaque bytes — providers
/// pick the format. Phase-1 local provider uses an unforgeable UUID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionCapability(pub Bytes);

/// A granted lease. Callers hand this back to the broker on
/// `execute` and `release`. The provider name is included for
/// observability only; callers MUST NOT branch on it.
#[derive(Debug, Clone)]
pub struct WorkerLease {
    pub lease_id: LeaseId,
    pub provider: String,
    pub worker_id: String,
    pub issued_at: SystemTime,
    pub expires_at: SystemTime,
    pub execution_capability: ExecutionCapability,
}

// ---------------------------------------------------------------
// Invocation + execution
// ---------------------------------------------------------------

/// A single command to run inside the leased worker. Deliberately
/// narrower than `std::process::Command`: no inherited handles, no
/// signal masks — those surfaces come back only when a specific
/// capability asks for them.
#[derive(Debug, Clone)]
pub struct Invocation {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub stdin: StdinMode,
    /// Hard wall-clock timeout for the invocation. The provider
    /// kills the process group when this expires.
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone)]
pub enum StdinMode {
    /// Close stdin immediately (`/dev/null` on Unix).
    Null,
    /// Hand the bytes to the process, then close.
    Piped(Bytes),
    /// Inherit the host's stdin. Only valid for the local
    /// provider — remote providers reject it.
    InheritHost,
}

/// Handle to a running execution. Events arrive on `events`.
/// Dropping the handle without consuming `cancel` is NOT the same
/// as cancellation; use [`Execution::cancel`] explicitly if you
/// mean to kill the job.
pub struct Execution {
    /// Receive stdout/stderr frames + the terminal `Exited`/`Failed`
    /// event. Streams close after a terminal event.
    pub events: mpsc::Receiver<ExecutionEvent>,
    /// Signal cancellation. Providers kill the process group and
    /// emit a terminal event.
    pub cancel: oneshot::Sender<()>,
}

/// Every byte of stdout/stderr the process produces arrives as a
/// `Stdout` / `Stderr` frame; the stream always ends with exactly
/// one of `Exited` / `Failed`.
#[derive(Debug, Clone)]
pub enum ExecutionEvent {
    Started,
    Stdout(Bytes),
    Stderr(Bytes),
    /// Terminal. `code = None` means the process was signalled or
    /// cancelled; the provider SHOULD emit `Failed` instead when it
    /// has a specific infrastructure error to report.
    Exited { code: Option<i32> },
    /// Terminal. Infrastructure failure — distinct from a non-zero
    /// `code`. Capability code should surface this as "worker
    /// failed," not "cargo failed."
    Failed(String),
}

// ---------------------------------------------------------------
// Errors
// ---------------------------------------------------------------

#[derive(Debug, Error)]
pub enum BrokerError {
    #[error("no provider can satisfy {req:?}")]
    NoProvider { req: Box<ExecutionRequirement> },
    #[error("provider {provider} rejected acquire: {reason}")]
    Acquire { provider: String, reason: String },
    #[error("lease {lease} not known to broker")]
    UnknownLease { lease: LeaseId },
    #[error("lease {lease} has expired")]
    LeaseExpired { lease: LeaseId },
    #[error("provider {provider} rejected execute: {reason}")]
    Execute { provider: String, reason: String },
    #[error("provider {provider} rejected release: {reason}")]
    Release { provider: String, reason: String },
    #[error("provider error: {0}")]
    Provider(String),
}

// ---------------------------------------------------------------
// Provider trait
// ---------------------------------------------------------------

/// What a provider implements. Each provider is one strategy for
/// turning an [`ExecutionRequirement`] into a running worker.
/// Phase-1 ships `wasmos-exec-provider-local`; later phases add
/// Firecracker, Fly, GCP, AWS, …
#[async_trait]
pub trait ExecutionProvider: Send + Sync + 'static {
    /// Stable, slug-shaped name for observability. Not stable
    /// across major versions. Callers MUST NOT branch on it except
    /// for diagnostic output.
    fn name(&self) -> &str;

    /// Fast, no-side-effects check. The broker calls this to pick
    /// which provider gets `acquire`. A provider MAY return `true`
    /// and still fail `acquire` (e.g. the host just filled up).
    async fn can_satisfy(&self, req: &ExecutionRequirement) -> bool;

    /// Acquire a worker. Must either return a usable lease or an
    /// error. Must not block the caller indefinitely — if the
    /// provider has a queue, it should respect `req.ttl` as an
    /// upper bound on queue time.
    async fn acquire(&self, req: &ExecutionRequirement) -> Result<WorkerLease, BrokerError>;

    /// Start a process on the leased worker. The returned
    /// [`Execution`] streams events until a terminal event.
    async fn execute(
        &self,
        lease: &WorkerLease,
        invocation: Invocation,
    ) -> Result<Execution, BrokerError>;

    /// Release the lease. The provider MUST reset or destroy the
    /// worker before another lease can land on it.
    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError>;
}

// ---------------------------------------------------------------
// Broker
// ---------------------------------------------------------------

/// Phase-1 broker. Holds a static list of providers and asks each
/// one in registration order whether it can satisfy a requirement.
/// First yes wins. Later phases will replace this with a scoring /
/// policy layer, but the trait surface stays the same.
pub struct Broker {
    providers: Vec<Arc<dyn ExecutionProvider>>,
    issued: Mutex<HashMap<LeaseId, Arc<dyn ExecutionProvider>>>,
}

impl Broker {
    pub fn new() -> Self {
        Self {
            providers: Vec::new(),
            issued: Mutex::new(HashMap::new()),
        }
    }

    pub fn register(&mut self, provider: Arc<dyn ExecutionProvider>) {
        self.providers.push(provider);
    }

    /// How many providers are registered. Useful for a CLI's
    /// `--list-providers` surface.
    pub fn provider_count(&self) -> usize {
        self.providers.len()
    }

    /// First-fit provider selection. Returns a lease the caller
    /// hands to [`Broker::execute`] / [`Broker::release`].
    pub async fn acquire(
        &self,
        req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        for provider in &self.providers {
            if provider.can_satisfy(req).await {
                let lease = provider.acquire(req).await?;
                self.issued
                    .lock()
                    .await
                    .insert(lease.lease_id, Arc::clone(provider));
                tracing::debug!(
                    lease = %lease.lease_id,
                    provider = provider.name(),
                    "lease acquired",
                );
                return Ok(lease);
            }
        }
        Err(BrokerError::NoProvider {
            req: Box::new(req.clone()),
        })
    }

    pub async fn execute(
        &self,
        lease: &WorkerLease,
        invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        let provider = self
            .issued
            .lock()
            .await
            .get(&lease.lease_id)
            .cloned()
            .ok_or(BrokerError::UnknownLease {
                lease: lease.lease_id,
            })?;
        if SystemTime::now() > lease.expires_at {
            return Err(BrokerError::LeaseExpired {
                lease: lease.lease_id,
            });
        }
        provider.execute(lease, invocation).await
    }

    pub async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        let provider = self
            .issued
            .lock()
            .await
            .remove(&lease.lease_id)
            .ok_or(BrokerError::UnknownLease {
                lease: lease.lease_id,
            })?;
        tracing::debug!(
            lease = %lease.lease_id,
            provider = provider.name(),
            "lease released",
        );
        provider.release(lease).await
    }
}

impl Default for Broker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resources_cargo_default_is_sensible() {
        let r = Resources::CARGO_DEFAULT;
        assert!(r.cpu_min <= r.cpu_preferred);
        assert!(r.memory_min_mib <= r.memory_preferred_mib);
    }

    #[test]
    fn lease_ids_are_unique() {
        let a = LeaseId::new();
        let b = LeaseId::new();
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn empty_broker_reports_no_provider() {
        let broker = Broker::new();
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::HOST,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::Offline,
            ttl: Duration::from_secs(60),
        };
        let err = broker.acquire(&req).await.unwrap_err();
        assert!(matches!(err, BrokerError::NoProvider { .. }));
    }
}
