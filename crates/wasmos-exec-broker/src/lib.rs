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
#[derive(Clone)]
pub struct Invocation {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub stdin: StdinMode,
    /// Hard wall-clock timeout for the invocation. The provider
    /// kills the process group when this expires.
    pub timeout: Option<Duration>,
    /// Honest-limits A2: optional workspace handle. When `Some`,
    /// providers resolve namespaces through the workspace (so cwd
    /// becomes `Namespace::Workspace`, target output goes under
    /// `Namespace::Target`, caches under their namespaces) and MAY
    /// invoke `commit_workspace()` after execution to publish
    /// mutations as a new generation. When `None`, providers use
    /// `cwd` verbatim — Phase-1 behavior.
    pub workspace: Option<Arc<dyn wasmos_exec_workspace::Workspace>>,
}

impl std::fmt::Debug for Invocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invocation")
            .field("argv", &self.argv)
            .field("cwd", &self.cwd)
            .field("env", &self.env)
            .field("stdin", &self.stdin)
            .field("timeout", &self.timeout)
            .field(
                "workspace",
                &self.workspace.as_ref().map(|w| w.id().to_string()),
            )
            .finish()
    }
}

// Re-export so consumers of wasmos-exec-broker can name the trait
// without pulling the workspace crate directly.
pub use wasmos_exec_workspace::{self, Namespace, Workspace, WorkspaceId, Generation};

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

/// Infrastructure-side failure taxonomy (brief §27).
///
/// These are the error shapes a provider or broker produces for
/// things that happened OUTSIDE the agent's code. A compiler error
/// or test failure is NOT a `BrokerError` — it surfaces as a normal
/// `ExecutionEvent::Exited { code: Some(_) }` with a non-zero code.
///
/// A caller may map any of these variants to agent-visible text via
/// [`BrokerError::agent_diagnostic`], which produces a short,
/// infrastructure-neutral phrase like
/// `"cargo: native execution worker unavailable; retrying"`.
#[derive(Debug, Error)]
pub enum BrokerError {
    /// No registered provider's `can_satisfy` returned true for
    /// this requirement.
    #[error("no provider can satisfy {req:?}")]
    NoProvider { req: Box<ExecutionRequirement> },

    /// Known provider is temporarily out of capacity / offline /
    /// in cooldown. Distinct from `NoProvider` (which means no
    /// provider in principle can satisfy the request). Candidate
    /// for pre-execution retry.
    #[error("provider {provider} currently unavailable: {reason}")]
    ProviderUnavailable { provider: String, reason: String },

    /// Provider accepted the request but booting the worker
    /// failed (microVM failed to launch, droplet failed to come
    /// up, remote image missing, …). Candidate for pre-execution
    /// retry.
    #[error("provider {provider}: worker boot failed: {reason}")]
    WorkerBootFailed { provider: String, reason: String },

    /// Provider rejected the acquire for a reason that is neither
    /// "unavailable" nor "boot failed" (quota, auth, policy).
    /// NOT retried automatically.
    #[error("provider {provider} rejected acquire: {reason}")]
    Acquire { provider: String, reason: String },

    #[error("lease {lease} not known to broker")]
    UnknownLease { lease: LeaseId },

    #[error("lease {lease} has expired")]
    LeaseExpired { lease: LeaseId },

    /// Worker became unreachable mid-execution. Provider sets this
    /// as a terminal `ExecutionEvent::Failed` rather than a
    /// `BrokerError` in most cases; this variant covers the race
    /// where a caller's follow-up broker call races the worker's
    /// disappearance.
    #[error("provider {provider}: worker {worker_id} unreachable: {reason}")]
    WorkerUnavailable {
        provider: String,
        worker_id: String,
        reason: String,
    },

    /// Workspace sync (Phase 4+) failed before execution started.
    /// Pre-execution retryable.
    #[error("workspace sync failed: {reason}")]
    WorkspaceSyncFailed { reason: String },

    /// Provider's network policy enforcement refused a destination
    /// the capability needed. NOT retried — the capability must
    /// adjust its `NetworkPolicy` request.
    #[error("network denied: {reason}")]
    NetworkDenied { reason: String },

    /// Capability or operator wall-clock timeout fired for a
    /// pre-execution step (acquire queue, workspace fetch).
    #[error("execution timed out before start: {reason}")]
    ExecutionTimeout { reason: String },

    /// Build-agent / provider protocol mismatch or malformed
    /// framing. Phase 3+ specific but reserved now.
    #[error("protocol error with provider {provider}: {reason}")]
    ProtocolError { provider: String, reason: String },

    #[error("provider {provider} rejected execute: {reason}")]
    Execute { provider: String, reason: String },

    #[error("provider {provider} rejected release: {reason}")]
    Release { provider: String, reason: String },

    #[error("provider error: {0}")]
    Provider(String),
}

impl BrokerError {
    /// Whether a pre-execution retry is safe (brief §28). Once
    /// execution starts the broker MUST NOT auto-retry — those
    /// cases don't produce a `BrokerError` from `execute`; they
    /// stream through as `ExecutionEvent::Failed`.
    pub fn is_pre_execution_retryable(&self) -> bool {
        matches!(
            self,
            BrokerError::ProviderUnavailable { .. }
                | BrokerError::WorkerBootFailed { .. }
                | BrokerError::WorkspaceSyncFailed { .. }
                | BrokerError::ExecutionTimeout { .. }
        )
    }

    /// Short, agent-facing rephrasing for a capability's error
    /// surface. The capability prefixes with its own name (e.g.
    /// `"cargo"`); this method supplies the suffix.
    ///
    /// This is deliberately infrastructure-neutral — nothing about
    /// Firecracker, Fly, GCP, etc. The agent only ever sees
    /// phrases of the shape "native execution worker unavailable",
    /// "workspace unavailable", "network denied", …
    pub fn agent_diagnostic(&self) -> String {
        match self {
            BrokerError::NoProvider { .. } => {
                "no native execution environment available".into()
            }
            BrokerError::ProviderUnavailable { .. }
            | BrokerError::WorkerUnavailable { .. } => {
                "native execution worker unavailable".into()
            }
            BrokerError::WorkerBootFailed { .. } => {
                "native execution worker failed to start".into()
            }
            BrokerError::Acquire { .. } => {
                "native execution environment refused this request".into()
            }
            BrokerError::UnknownLease { .. } => {
                "native execution lease lost (internal state desync)".into()
            }
            BrokerError::LeaseExpired { .. } => {
                "native execution lease expired".into()
            }
            BrokerError::WorkspaceSyncFailed { .. } => {
                "workspace unavailable to native execution worker".into()
            }
            BrokerError::NetworkDenied { .. } => {
                "network destination blocked by policy".into()
            }
            BrokerError::ExecutionTimeout { .. } => {
                "native execution environment did not start in time".into()
            }
            BrokerError::ProtocolError { .. } => {
                "communication with native execution worker failed".into()
            }
            BrokerError::Execute { .. } => {
                "native execution environment refused to run the command".into()
            }
            BrokerError::Release { .. } => {
                "native execution environment failed to release cleanly".into()
            }
            BrokerError::Provider(_) => "native execution environment error".into(),
        }
    }
}

// ---------------------------------------------------------------
// Provider trait
// ---------------------------------------------------------------

/// F1 (honest-limits): cost / preference score a provider returns
/// for a specific requirement. The broker's selection layer sorts
/// providers by this score (lower is better) before first-fit.
///
/// Fields are intentionally coarse — a dashboard-friendly summary,
/// not a performance model. Providers that have no good number
/// pick a reasonable default and move on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProviderScore {
    /// Base weight — lower is better. The broker uses this
    /// first for a stable ordering; ties fall through to the
    /// other fields.
    pub base: u32,
    /// Expected acquire + boot time in milliseconds. 0 for a
    /// warm pool slot.
    pub latency_ms: u32,
    /// Operator-facing dollar cost per worker-hour in cents.
    /// 0 for a local provider.
    pub cost_cents_per_hour: u32,
}

impl ProviderScore {
    pub const LOCAL_PREFERRED: ProviderScore = ProviderScore {
        base: 10,
        latency_ms: 50,
        cost_cents_per_hour: 0,
    };
    pub const REMOTE_FALLBACK: ProviderScore = ProviderScore {
        base: 100,
        latency_ms: 5_000,
        cost_cents_per_hour: 15,
    };
}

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

    /// F1 (honest-limits): optional cost / preference score for a
    /// specific requirement. A broker that sorts providers before
    /// first-fit uses this to prefer e.g. the local provider over
    /// a remote one when both can serve. Lower is better.
    /// Default: `None` → the broker preserves registration order
    /// (Phase-1 behavior).
    async fn score(
        &self,
        _req: &ExecutionRequirement,
    ) -> Option<ProviderScore> {
        None
    }

    /// F2 (honest-limits): extend a lease's TTL. The provider
    /// decides whether an extension is possible — a backing cloud
    /// worker may have a hard cap. Returns the lease's new
    /// expires_at on success. Default: not supported; providers
    /// that can renew override.
    async fn renew(
        &self,
        lease: &WorkerLease,
        _extra: Duration,
    ) -> Result<SystemTime, BrokerError> {
        Err(BrokerError::Provider(format!(
            "provider {} does not support lease renew (lease {})",
            self.name(),
            lease.lease_id
        )))
    }

    /// F2: force-cancel an in-flight execution without going
    /// through the Execution stream. Used by broker policy to
    /// enforce hard timeouts across lease boundaries. Default:
    /// not supported; providers that can cancel without the
    /// stream override.
    async fn cancel(&self, lease: &WorkerLease) -> Result<(), BrokerError> {
        Err(BrokerError::Provider(format!(
            "provider {} does not support out-of-band cancel (lease {})",
            self.name(),
            lease.lease_id
        )))
    }

    /// F2: operator-facing lease inspection. Returns metadata the
    /// broker + a dashboard find useful. Default returns a
    /// minimal LeaseInfo built from fields the provider already
    /// has.
    async fn inspect(&self, lease: &WorkerLease) -> Result<LeaseInfo, BrokerError> {
        Ok(LeaseInfo {
            lease_id: lease.lease_id,
            provider: self.name().to_string(),
            worker_id: lease.worker_id.clone(),
            issued_at: lease.issued_at,
            expires_at: lease.expires_at,
            state: LeaseState::Unknown,
        })
    }
}

/// F2: lease-state view returned by `inspect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseInfo {
    pub lease_id: LeaseId,
    pub provider: String,
    pub worker_id: String,
    pub issued_at: SystemTime,
    pub expires_at: SystemTime,
    pub state: LeaseState,
}

/// F2: lease state as the provider sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseState {
    /// Provider doesn't track state at this fidelity.
    Unknown,
    /// Worker is up + idle, ready for execute().
    Ready,
    /// Worker is currently serving an execute().
    Executing,
    /// Worker has been released but the registry hasn't been
    /// purged yet (brief transient).
    Draining,
    /// Lease expired per expires_at.
    Expired,
}

// ---------------------------------------------------------------
// Broker
// ---------------------------------------------------------------

/// Retry policy for pre-execution broker failures.
///
/// Brief §28: automatic retries are allowed ONLY for failures that
/// occur BEFORE execution begins (worker boot flake, acquire queue
/// time-out). Once arbitrary user code has started running, retrying
/// is unsafe — those failures stream through as
/// `ExecutionEvent::Failed` and are never auto-retried by the broker.
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    /// Max total attempts (initial + retries). `1` disables retry.
    pub max_attempts: u32,
    /// Initial backoff; doubles each attempt up to `max_backoff`.
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl RetryPolicy {
    pub const NONE: RetryPolicy = RetryPolicy {
        max_attempts: 1,
        initial_backoff: Duration::from_millis(0),
        max_backoff: Duration::from_millis(0),
    };
    pub const DEFAULT: RetryPolicy = RetryPolicy {
        max_attempts: 3,
        initial_backoff: Duration::from_millis(200),
        max_backoff: Duration::from_secs(5),
    };
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Phase-1 broker. Holds a static list of providers and asks each
/// one in registration order whether it can satisfy a requirement.
/// First yes wins. Later phases will replace this with a scoring /
/// policy layer, but the trait surface stays the same.
pub struct Broker {
    providers: Vec<Arc<dyn ExecutionProvider>>,
    issued: Mutex<HashMap<LeaseId, Arc<dyn ExecutionProvider>>>,
    retry: RetryPolicy,
}

impl Broker {
    pub fn new() -> Self {
        Self {
            providers: Vec::new(),
            issued: Mutex::new(HashMap::new()),
            retry: RetryPolicy::DEFAULT,
        }
    }

    /// Replace the retry policy. Default is [`RetryPolicy::DEFAULT`]
    /// (3 attempts, 200ms→5s exponential backoff).
    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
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
    ///
    /// Emits a `broker_acquire_ms` span (brief §29 metric name)
    /// with the total elapsed time (across any retries) and the
    /// picked provider.
    ///
    /// Retries pre-execution failures per the broker's
    /// [`RetryPolicy`]. See [`BrokerError::is_pre_execution_retryable`]
    /// for which variants are retried.
    pub async fn acquire(
        &self,
        req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        let start = std::time::Instant::now();
        let mut backoff = self.retry.initial_backoff;
        let mut last_err: Option<BrokerError> = None;

        for attempt in 1..=self.retry.max_attempts {
            match self.acquire_inner(req).await {
                Ok(lease) => {
                    let elapsed_ms = start.elapsed().as_millis() as u64;
                    tracing::info!(
                        stage = "broker_acquire",
                        elapsed_ms,
                        attempt,
                        provider = %lease.provider,
                        lease = %lease.lease_id,
                        "lease acquired",
                    );
                    return Ok(lease);
                }
                Err(e) if e.is_pre_execution_retryable()
                    && attempt < self.retry.max_attempts =>
                {
                    tracing::warn!(
                        stage = "broker_acquire_retry",
                        attempt,
                        error = %e,
                        backoff_ms = backoff.as_millis() as u64,
                        "retryable failure; sleeping before retry",
                    );
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(self.retry.max_backoff);
                    last_err = Some(e);
                }
                Err(e) => {
                    let elapsed_ms = start.elapsed().as_millis() as u64;
                    tracing::warn!(
                        stage = "broker_acquire",
                        elapsed_ms,
                        attempt,
                        error = %e,
                        "lease acquire failed (not retried)",
                    );
                    return Err(e);
                }
            }
        }
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let err = last_err.unwrap_or_else(|| BrokerError::Provider(
            "retry exhausted without a captured error".into(),
        ));
        tracing::warn!(
            stage = "broker_acquire",
            elapsed_ms,
            attempts = self.retry.max_attempts,
            error = %err,
            "lease acquire exhausted retries",
        );
        Err(err)
    }

    async fn acquire_inner(
        &self,
        req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        // F1 (honest-limits): build an ordered candidate list.
        // Providers that return a ProviderScore sort first (ascending);
        // providers with None preserve registration order after.
        // This gives us scoring behavior where providers opt in,
        // without disturbing the Phase-1 first-fit shape for
        // providers that haven't been taught to score yet.
        let mut scored: Vec<(Option<ProviderScore>, Arc<dyn ExecutionProvider>)> =
            Vec::with_capacity(self.providers.len());
        for provider in &self.providers {
            if !provider.can_satisfy(req).await {
                continue;
            }
            let score = provider.score(req).await;
            scored.push((score, Arc::clone(provider)));
        }
        scored.sort_by(|(a, _), (b, _)| match (a, b) {
            (Some(l), Some(r)) => l.cmp(r),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });

        let mut last_retryable: Option<BrokerError> = None;
        for (_score, provider) in &scored {
            match provider.acquire(req).await {
                Ok(lease) => {
                    self.issued
                        .lock()
                        .await
                        .insert(lease.lease_id, Arc::clone(provider));
                    return Ok(lease);
                }
                Err(e) if e.is_pre_execution_retryable() => {
                    // Try the next-ranked provider before giving
                    // up. Remember the error so the outer retry
                    // loop can decide whether to retry.
                    tracing::debug!(
                        provider = provider.name(),
                        error = %e,
                        "scored provider acquire failed; trying next-ranked"
                    );
                    last_retryable = Some(e);
                    continue;
                }
                Err(e) => return Err(e),
            }
        }

        if scored.is_empty() {
            Err(BrokerError::NoProvider {
                req: Box::new(req.clone()),
            })
        } else {
            // Every candidate failed with a retryable error. Return
            // the LAST specific error we saw so the outer retry
            // loop + the caller see the real reason, not a
            // synthesized one.
            Err(last_retryable.unwrap_or_else(|| BrokerError::NoProvider {
                req: Box::new(req.clone()),
            }))
        }
    }

    /// Dispatch an invocation. Emits a `worker_start_ms` span —
    /// per brief §29, this is the time from `execute` call to the
    /// provider returning a running `Execution` handle; the
    /// `execution_ms` interval between start and terminal event
    /// is captured by the caller around the event stream.
    pub async fn execute(
        &self,
        lease: &WorkerLease,
        invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        let start = std::time::Instant::now();
        let result = self.execute_inner(lease, invocation).await;
        let elapsed_ms = start.elapsed().as_millis() as u64;
        match &result {
            Ok(_) => tracing::info!(
                stage = "worker_start",
                elapsed_ms,
                provider = %lease.provider,
                lease = %lease.lease_id,
                "execution started",
            ),
            Err(e) => tracing::warn!(
                stage = "worker_start",
                elapsed_ms,
                provider = %lease.provider,
                lease = %lease.lease_id,
                error = %e,
                "execution start failed",
            ),
        }
        result
    }

    async fn execute_inner(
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

    /// Release the lease. Emits a `worker_release_ms` span.
    pub async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        let start = std::time::Instant::now();
        let lease_id = lease.lease_id;
        let provider_name = lease.provider.clone();
        let result = self.release_inner(lease).await;
        let elapsed_ms = start.elapsed().as_millis() as u64;
        match &result {
            Ok(()) => tracing::info!(
                stage = "worker_release",
                elapsed_ms,
                provider = %provider_name,
                lease = %lease_id,
                "lease released",
            ),
            Err(e) => tracing::warn!(
                stage = "worker_release",
                elapsed_ms,
                provider = %provider_name,
                lease = %lease_id,
                error = %e,
                "release failed",
            ),
        }
        result
    }

    async fn release_inner(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        let provider = self
            .issued
            .lock()
            .await
            .remove(&lease.lease_id)
            .ok_or(BrokerError::UnknownLease {
                lease: lease.lease_id,
            })?;
        provider.release(lease).await
    }

    /// F2: extend a lease's TTL. Delegates to the lease's
    /// provider. On success, returns the new `expires_at` — the
    /// caller is responsible for keeping their local `WorkerLease`
    /// struct in sync.
    pub async fn renew(
        &self,
        lease: &WorkerLease,
        extra: Duration,
    ) -> Result<SystemTime, BrokerError> {
        let provider = self
            .issued
            .lock()
            .await
            .get(&lease.lease_id)
            .cloned()
            .ok_or(BrokerError::UnknownLease {
                lease: lease.lease_id,
            })?;
        provider.renew(lease, extra).await
    }

    /// F2: out-of-band cancel. Does NOT purge the lease from the
    /// broker's registry — callers still call `release` to clean
    /// up. Provider decides what cancel does; typically it kills
    /// the running process and emits a terminal event on any
    /// outstanding Execution stream.
    pub async fn cancel(&self, lease: &WorkerLease) -> Result<(), BrokerError> {
        let provider = self
            .issued
            .lock()
            .await
            .get(&lease.lease_id)
            .cloned()
            .ok_or(BrokerError::UnknownLease {
                lease: lease.lease_id,
            })?;
        provider.cancel(lease).await
    }

    /// F2: inspect a lease. Returns the provider's view of the
    /// lease — operator-facing diagnostics. Does not mutate state.
    pub async fn inspect(
        &self,
        lease: &WorkerLease,
    ) -> Result<LeaseInfo, BrokerError> {
        let provider = self
            .issued
            .lock()
            .await
            .get(&lease.lease_id)
            .cloned()
            .ok_or(BrokerError::UnknownLease {
                lease: lease.lease_id,
            })?;
        provider.inspect(lease).await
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
    use std::sync::atomic::{AtomicU32, Ordering};

    fn test_req() -> ExecutionRequirement {
        ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::HOST,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        }
    }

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

    #[test]
    fn retryable_errors_are_classified_correctly() {
        assert!(BrokerError::WorkerBootFailed {
            provider: "p".into(),
            reason: "r".into()
        }
        .is_pre_execution_retryable());
        assert!(BrokerError::ProviderUnavailable {
            provider: "p".into(),
            reason: "r".into()
        }
        .is_pre_execution_retryable());
        assert!(!BrokerError::NoProvider {
            req: Box::new(test_req())
        }
        .is_pre_execution_retryable());
        assert!(!BrokerError::Acquire {
            provider: "p".into(),
            reason: "r".into()
        }
        .is_pre_execution_retryable());
    }

    #[test]
    fn agent_diagnostic_is_infrastructure_neutral() {
        let msg = BrokerError::WorkerBootFailed {
            provider: "firecracker".into(),
            reason: "KVM /dev/kvm not accessible".into(),
        }
        .agent_diagnostic();
        // Must not leak provider name or internal reason.
        assert!(!msg.contains("firecracker"));
        assert!(!msg.contains("KVM"));
        assert!(!msg.contains("/dev/kvm"));
    }

    #[tokio::test]
    async fn empty_broker_reports_no_provider() {
        let broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        let err = broker.acquire(&test_req()).await.unwrap_err();
        assert!(matches!(err, BrokerError::NoProvider { .. }));
    }

    /// Provider that fails `fail_count` times with a retryable
    /// error, then succeeds. Used to prove the broker's retry
    /// policy.
    struct FlakeyProvider {
        name: String,
        fail_count: AtomicU32,
        boot_failures_before_success: u32,
    }

    #[async_trait]
    impl ExecutionProvider for FlakeyProvider {
        fn name(&self) -> &str {
            &self.name
        }
        async fn can_satisfy(&self, _req: &ExecutionRequirement) -> bool {
            true
        }
        async fn acquire(
            &self,
            _req: &ExecutionRequirement,
        ) -> Result<WorkerLease, BrokerError> {
            let n = self.fail_count.fetch_add(1, Ordering::SeqCst);
            if n < self.boot_failures_before_success {
                return Err(BrokerError::WorkerBootFailed {
                    provider: self.name.clone(),
                    reason: format!("simulated flake #{n}"),
                });
            }
            let now = SystemTime::now();
            Ok(WorkerLease {
                lease_id: LeaseId::new(),
                provider: self.name.clone(),
                worker_id: "test".into(),
                issued_at: now,
                expires_at: now + Duration::from_secs(60),
                execution_capability: ExecutionCapability(Bytes::new()),
            })
        }
        async fn execute(
            &self,
            _lease: &WorkerLease,
            _invocation: Invocation,
        ) -> Result<Execution, BrokerError> {
            unreachable!("test only exercises acquire retry")
        }
        async fn release(&self, _lease: WorkerLease) -> Result<(), BrokerError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn pre_execution_retry_recovers_from_boot_flake() {
        let flakey = Arc::new(FlakeyProvider {
            name: "flakey".into(),
            fail_count: AtomicU32::new(0),
            boot_failures_before_success: 2,
        });
        let mut broker = Broker::new().with_retry_policy(RetryPolicy {
            max_attempts: 3,
            initial_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(1),
        });
        broker.register(flakey.clone());
        let lease = broker.acquire(&test_req()).await.unwrap();
        assert_eq!(lease.provider, "flakey");
        assert_eq!(flakey.fail_count.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn retry_exhaustion_surfaces_last_error() {
        let flakey = Arc::new(FlakeyProvider {
            name: "flakey".into(),
            fail_count: AtomicU32::new(0),
            boot_failures_before_success: 10,
        });
        let mut broker = Broker::new().with_retry_policy(RetryPolicy {
            max_attempts: 2,
            initial_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(1),
        });
        broker.register(flakey);
        let err = broker.acquire(&test_req()).await.unwrap_err();
        assert!(matches!(err, BrokerError::WorkerBootFailed { .. }));
    }

    /// Provider that fails with a non-retryable error. Broker
    /// MUST NOT retry.
    struct NonRetryableProvider;

    #[async_trait]
    impl ExecutionProvider for NonRetryableProvider {
        fn name(&self) -> &str {
            "nonretryable"
        }
        async fn can_satisfy(&self, _req: &ExecutionRequirement) -> bool {
            true
        }
        async fn acquire(
            &self,
            _req: &ExecutionRequirement,
        ) -> Result<WorkerLease, BrokerError> {
            Err(BrokerError::Acquire {
                provider: "nonretryable".into(),
                reason: "quota exceeded".into(),
            })
        }
        async fn execute(
            &self,
            _lease: &WorkerLease,
            _invocation: Invocation,
        ) -> Result<Execution, BrokerError> {
            unreachable!()
        }
        async fn release(&self, _lease: WorkerLease) -> Result<(), BrokerError> {
            Ok(())
        }
    }

    /// Provider that supports renew/cancel/inspect. Verifies the
    /// trait default is overridable.
    struct SupportsEverythingProvider {
        acquire_count: AtomicU32,
    }

    #[async_trait]
    impl ExecutionProvider for SupportsEverythingProvider {
        fn name(&self) -> &str {
            "supports-everything"
        }
        async fn can_satisfy(&self, _req: &ExecutionRequirement) -> bool {
            true
        }
        async fn acquire(
            &self,
            _req: &ExecutionRequirement,
        ) -> Result<WorkerLease, BrokerError> {
            let _ = self.acquire_count.fetch_add(1, Ordering::SeqCst);
            let now = SystemTime::now();
            Ok(WorkerLease {
                lease_id: LeaseId::new(),
                provider: "supports-everything".into(),
                worker_id: "w1".into(),
                issued_at: now,
                expires_at: now + Duration::from_secs(60),
                execution_capability: ExecutionCapability(Bytes::new()),
            })
        }
        async fn execute(
            &self,
            _lease: &WorkerLease,
            _invocation: Invocation,
        ) -> Result<Execution, BrokerError> {
            unreachable!()
        }
        async fn release(&self, _lease: WorkerLease) -> Result<(), BrokerError> {
            Ok(())
        }
        async fn renew(
            &self,
            lease: &WorkerLease,
            extra: Duration,
        ) -> Result<SystemTime, BrokerError> {
            Ok(lease.expires_at + extra)
        }
        async fn cancel(&self, _lease: &WorkerLease) -> Result<(), BrokerError> {
            Ok(())
        }
        async fn inspect(
            &self,
            lease: &WorkerLease,
        ) -> Result<LeaseInfo, BrokerError> {
            Ok(LeaseInfo {
                lease_id: lease.lease_id,
                provider: "supports-everything".into(),
                worker_id: "w1".into(),
                issued_at: lease.issued_at,
                expires_at: lease.expires_at,
                state: LeaseState::Ready,
            })
        }
    }

    /// F1: provider with a configurable score.
    struct ScoredProvider {
        name: &'static str,
        score: Option<ProviderScore>,
        acquires: AtomicU32,
    }
    #[async_trait]
    impl ExecutionProvider for ScoredProvider {
        fn name(&self) -> &str {
            self.name
        }
        async fn can_satisfy(&self, _r: &ExecutionRequirement) -> bool {
            true
        }
        async fn score(
            &self,
            _r: &ExecutionRequirement,
        ) -> Option<ProviderScore> {
            self.score
        }
        async fn acquire(
            &self,
            _r: &ExecutionRequirement,
        ) -> Result<WorkerLease, BrokerError> {
            self.acquires.fetch_add(1, Ordering::SeqCst);
            let now = SystemTime::now();
            Ok(WorkerLease {
                lease_id: LeaseId::new(),
                provider: self.name.into(),
                worker_id: "w".into(),
                issued_at: now,
                expires_at: now + Duration::from_secs(60),
                execution_capability: ExecutionCapability(Bytes::new()),
            })
        }
        async fn execute(
            &self,
            _l: &WorkerLease,
            _i: Invocation,
        ) -> Result<Execution, BrokerError> {
            unreachable!()
        }
        async fn release(&self, _l: WorkerLease) -> Result<(), BrokerError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn f1_scored_provider_wins_over_unscored_when_lower() {
        let local = Arc::new(ScoredProvider {
            name: "local",
            score: Some(ProviderScore::LOCAL_PREFERRED),
            acquires: AtomicU32::new(0),
        });
        let remote = Arc::new(ScoredProvider {
            name: "remote",
            score: Some(ProviderScore::REMOTE_FALLBACK),
            acquires: AtomicU32::new(0),
        });
        // Register remote FIRST — Phase-1 would have picked it.
        let mut broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        broker.register(remote.clone());
        broker.register(local.clone());
        let lease = broker.acquire(&test_req()).await.unwrap();
        assert_eq!(lease.provider, "local");
        assert_eq!(local.acquires.load(Ordering::SeqCst), 1);
        assert_eq!(remote.acquires.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn f1_unscored_providers_preserve_registration_order() {
        // Baseline behavior: when nobody scores, first-fit still
        // wins.
        let a = Arc::new(ScoredProvider {
            name: "a",
            score: None,
            acquires: AtomicU32::new(0),
        });
        let b = Arc::new(ScoredProvider {
            name: "b",
            score: None,
            acquires: AtomicU32::new(0),
        });
        let mut broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        broker.register(a.clone());
        broker.register(b.clone());
        let lease = broker.acquire(&test_req()).await.unwrap();
        assert_eq!(lease.provider, "a");
    }

    #[tokio::test]
    async fn f1_scored_outranks_unscored() {
        let scored = Arc::new(ScoredProvider {
            name: "scored",
            score: Some(ProviderScore::LOCAL_PREFERRED),
            acquires: AtomicU32::new(0),
        });
        let unscored = Arc::new(ScoredProvider {
            name: "unscored",
            score: None,
            acquires: AtomicU32::new(0),
        });
        let mut broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        broker.register(unscored.clone());
        broker.register(scored.clone());
        let lease = broker.acquire(&test_req()).await.unwrap();
        // Any Some score beats None.
        assert_eq!(lease.provider, "scored");
    }

    #[tokio::test]
    async fn f2_renew_extends_expires_at() {
        let mut broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        broker.register(Arc::new(SupportsEverythingProvider {
            acquire_count: AtomicU32::new(0),
        }));
        let lease = broker.acquire(&test_req()).await.unwrap();
        let original_expires = lease.expires_at;
        let new_expires = broker
            .renew(&lease, Duration::from_secs(300))
            .await
            .unwrap();
        assert!(new_expires > original_expires);
    }

    #[tokio::test]
    async fn f2_cancel_delegates_to_provider() {
        let mut broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        broker.register(Arc::new(SupportsEverythingProvider {
            acquire_count: AtomicU32::new(0),
        }));
        let lease = broker.acquire(&test_req()).await.unwrap();
        broker.cancel(&lease).await.unwrap();
    }

    #[tokio::test]
    async fn f2_inspect_returns_provider_view() {
        let mut broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        broker.register(Arc::new(SupportsEverythingProvider {
            acquire_count: AtomicU32::new(0),
        }));
        let lease = broker.acquire(&test_req()).await.unwrap();
        let info = broker.inspect(&lease).await.unwrap();
        assert_eq!(info.lease_id, lease.lease_id);
        assert_eq!(info.state, LeaseState::Ready);
    }

    #[tokio::test]
    async fn f2_unknown_lease_renew_rejected() {
        let broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        // Synthetic lease; broker has never seen it.
        let now = SystemTime::now();
        let lease = WorkerLease {
            lease_id: LeaseId::new(),
            provider: "ghost".into(),
            worker_id: "w1".into(),
            issued_at: now,
            expires_at: now + Duration::from_secs(60),
            execution_capability: ExecutionCapability(Bytes::new()),
        };
        let err = broker
            .renew(&lease, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(matches!(err, BrokerError::UnknownLease { .. }));
    }

    #[tokio::test]
    async fn f2_default_impl_rejects_renew() {
        let mut broker = Broker::new().with_retry_policy(RetryPolicy::NONE);
        broker.register(Arc::new(FlakeyProvider {
            name: "no-renew".into(),
            fail_count: AtomicU32::new(0),
            boot_failures_before_success: 0,
        }));
        let lease = broker.acquire(&test_req()).await.unwrap();
        let err = broker
            .renew(&lease, Duration::from_secs(60))
            .await
            .unwrap_err();
        assert!(matches!(err, BrokerError::Provider(_)));
    }

    #[tokio::test]
    async fn non_retryable_error_does_not_retry() {
        let mut broker = Broker::new().with_retry_policy(RetryPolicy::DEFAULT);
        broker.register(Arc::new(NonRetryableProvider));
        let start = std::time::Instant::now();
        let err = broker.acquire(&test_req()).await.unwrap_err();
        let elapsed = start.elapsed();
        // Default policy would sleep at least 200ms if it retried.
        assert!(
            elapsed < Duration::from_millis(100),
            "non-retryable error should fail-fast (took {:?})",
            elapsed
        );
        assert!(matches!(err, BrokerError::Acquire { .. }));
    }
}
