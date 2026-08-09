//! ADR-0014 workflow substrate — Rust-native types + provider trait.
//!
//! This crate hosts the substrate's typed vocabulary and the
//! [`WorkflowProvider`] trait each subsystem implements. The
//! substrate itself (the `ProcedureProvider` that publishes five
//! `wasmos.workflow.*` CALLs, plus the `wasmos.workflows`
//! `ProjectionProvider`) lands in the S1.b / S1.c commits on top of
//! this foundation.
//!
//! # Provider-prefix convention
//!
//! Every [`WorkflowId`] is a `<provider>:<tail>` pair. The prefix is
//! a lowercase-kebab short name the provider registered with the
//! substrate at boot (`sched`, `cm`, `auth` are the three initial
//! prefixes per the ADR); the tail is provider-chosen (UUIDv7 today,
//! opaque to the substrate). Every substrate CALL parses the wire-
//! form into [`WorkflowId`] and dispatches to the provider whose
//! `provider_prefix()` matches.
//!
//! # Persistence model
//!
//! The substrate owns **no storage**. Each [`WorkflowProvider`] impl
//! persists its own workflow records under whatever store it
//! already has (scheduler KV, CM in-memory registry, authority
//! SQLite). The substrate is a router + typed vocabulary.
//!
//! # Sync surface
//!
//! [`WorkflowProvider`] is a sync trait — matching
//! `ProcedureProvider::invoke`'s sync contract. Providers with
//! async workers observe cancel intent via a flag read between
//! steps; the substrate does not orchestrate async cancellation
//! (see ADR-0014 §Cancellation under sync invoke).
//!
//! # WIT vs Rust-native
//!
//! `wit/deps/wasmos-workflow/` holds the WIT package guests will
//! bind against once the resource ergonomics stabilise (see
//! ADR-0014 §Resolved decision #2). The Rust-native trait in this
//! crate is what in-process providers implement today; a bindgen
//! bridge to the WIT interface is a follow-up.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

pub mod projections;

pub use projections::{WorkflowsProjection, RELATION_WORKFLOWS, SCHEMA_WORKFLOWS};

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Provider prefix + provider-chosen tail. Wire format is the same
/// opaque string a `ProcedureResult::WorkflowId` returns; this
/// struct is what the substrate parses it into.
///
/// The prefix must be a lowercase-kebab short name registered with
/// the substrate at boot. The tail is provider-owned — the
/// substrate never inspects it beyond echoing it back through the
/// wire-form serializer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkflowId {
    /// The registered provider prefix, e.g. `"sched"`, `"cm"`,
    /// `"auth"`. Lowercase-kebab by convention.
    pub provider: String,
    /// Provider-chosen tail. UUIDv7 across every initial provider
    /// but opaque to the substrate.
    pub tail: String,
}

impl WorkflowId {
    /// Construct a [`WorkflowId`] from a wire-form string like
    /// `"sched:e19f-...-..."`. Splits on the FIRST `:` so a tail
    /// that itself contains a colon (unlikely for UUIDv7 but
    /// theoretically legal for any provider that picks its own
    /// format) round-trips cleanly.
    ///
    /// # Errors
    ///
    /// [`WorkflowError::WrongProvider`] if the string does not
    /// contain a `:` separator or the prefix is empty. Callers
    /// that want to accept a bare tail (e.g. legacy synthetic-
    /// terminal ids) should convert to a
    /// `WorkflowId { provider: "legacy".into(), tail: s }`
    /// explicitly rather than relying on parse-side leniency.
    pub fn parse(wire: &str) -> Result<Self, WorkflowError> {
        let (prefix, tail) = wire.split_once(':').ok_or_else(|| {
            WorkflowError::WrongProvider(format!(
                "workflow-id missing `:` separator: {wire:?}"
            ))
        })?;
        if prefix.is_empty() {
            return Err(WorkflowError::WrongProvider(format!(
                "workflow-id has empty provider prefix: {wire:?}"
            )));
        }
        Ok(Self {
            provider: prefix.to_string(),
            tail: tail.to_string(),
        })
    }

    /// Wire-form serialization — `"<provider>:<tail>"`. Round-trips
    /// through [`Self::parse`].
    #[must_use]
    pub fn wire_form(&self) -> String {
        format!("{}:{}", self.provider, self.tail)
    }
}

impl fmt::Display for WorkflowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.wire_form())
    }
}

/// Lifecycle state of a workflow. Same shape as the WIT
/// `workflow-status` enum. Ordering is intentionally not `PartialOrd`
/// because the state machine is directed — a workflow does not
/// naturally compare "greater than" another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowStatus {
    /// Enqueued, not yet running.
    Pending,
    /// Worker is actively progressing.
    Running,
    /// Paused externally (scheduler `pause`, etc.).
    Suspended,
    /// Cancel intent recorded, worker not yet drained.
    Cancelling,
    /// Terminated successfully.
    Completed,
    /// Terminated with an error.
    Failed,
    /// Terminated in response to a cancel intent.
    Cancelled,
    /// Terminated by host restart mid-flight.
    Interrupted,
}

impl WorkflowStatus {
    /// `true` if the status is a terminal one — no further
    /// transitions are legal.
    ///
    /// The substrate uses this to decide whether a `cancel` CALL
    /// returns `already-terminal` (see ADR-0014 §Cancellation).
    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }

    /// Stable lowercase-kebab string form — matches the WIT enum
    /// name convention and what the `wasmos.workflows` projection
    /// row serializes to.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Suspended => "suspended",
            Self::Cancelling => "cancelling",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }
}

/// One step in a workflow's history. Providers with richer histories
/// (the scheduler's per-firing rows carry target + arguments +
/// outcome + retry-count) surface the extra fields via
/// `wasmos.workflow.firings-history` — a typed pass-through — while
/// the base `describe` returns the substrate-normalised
/// [`StepRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRecord {
    /// Monotonic within a workflow.
    pub seq: u32,
    /// Wall-clock nanoseconds since Unix epoch at step end.
    pub timestamp_ns: u64,
    /// Provider-chosen: `"parsed"`, `"instantiated"`, `"fired"`, …
    /// Kept a free-form string so a provider can grow new kinds
    /// without a substrate-side schema bump.
    pub kind: String,
    /// Provider-shaped structured payload. `None` for plain
    /// transition markers; `Some(json)` when the step carries
    /// diagnostic detail worth surfacing.
    pub payload: Option<String>,
    /// If the step spawned an audit event, the correlation id that
    /// links back to it.
    pub correlation_id: Option<String>,
}

/// Substrate-level view of a workflow. Same fields as the WIT
/// `workflow-descriptor` record. `progress_pct` is optional because
/// not every provider tracks it — the scheduler's per-firing view
/// does not (a firing is binary: fired or not); the component
/// manager's `start` can plausibly report `50%` between load and
/// instantiate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowDescriptor {
    /// Wire-form + parsed id.
    pub id: WorkflowId,
    /// Fully-qualified CALL that spawned the workflow, e.g.
    /// `"wasmos.components.start"`. Kept in the descriptor so
    /// operator queries can filter "all component-manager starts
    /// since 09:00" without joining across systems.
    pub origin: String,
    /// Principal (ADR-0018 invocation-context) that spawned the
    /// workflow. Empty string when the substrate cannot resolve
    /// (should be rare — every real CALL carries a principal).
    pub principal: String,
    /// Current status.
    pub status: WorkflowStatus,
    /// Wall-clock nanoseconds at spawn.
    pub started_at_ns: u64,
    /// Wall-clock nanoseconds at the most recent status change.
    pub updated_at_ns: u64,
    /// Wall-clock nanoseconds at terminal transition, or `None` if
    /// still non-terminal.
    pub completed_at_ns: Option<u64>,
    /// Optional integer 0..=100 progress reading. `None` when the
    /// provider does not track it.
    pub progress_pct: Option<u8>,
}

/// Errors the substrate + providers surface. Same variants as the
/// WIT `workflow-error` variant.
#[derive(Debug, Clone, Error, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "detail")]
pub enum WorkflowError {
    /// The workflow-id does not exist in the owning provider's
    /// registry. Distinct from `WrongProvider` — the prefix
    /// resolved to a real provider that then said "I have no
    /// record of this tail".
    #[error("workflow not found")]
    NotFound,
    /// The workflow-id's provider prefix does not resolve to any
    /// registered [`WorkflowProvider`]. Includes the prefix string
    /// so operators can tell whether they typoed it or whether the
    /// provider they expected is not registered on this node.
    #[error("wrong provider: {0}")]
    WrongProvider(String),
    /// A `cancel` CALL on a workflow that is already in a terminal
    /// state (`Completed`, `Failed`, `Cancelled`, `Interrupted`).
    /// Distinct from `NotFound` — the workflow exists, it just
    /// cannot be cancelled.
    #[error("workflow already terminal")]
    AlreadyTerminal,
    /// Provider-side failure the substrate cannot classify. Carries
    /// an opaque diagnostic string.
    #[error("internal: {0}")]
    Internal(String),
}

/// The trait each subsystem that owns workflow-ids implements. The
/// substrate holds `Vec<Arc<dyn WorkflowProvider>>`, dispatches
/// per-id CALLs by prefix match on [`Self::provider_prefix`], and
/// fans `list` out across all providers.
///
/// # Sync contract
///
/// Every method is sync — the substrate's `ProcedureProvider::invoke`
/// is sync (see ADR-0013 §Sync-invoke → async-tokio bridging). A
/// provider whose workflow work is truly async (scheduler, component
/// manager) runs its worker in a background tokio task and observes
/// cancel intent via a flag between steps. See ADR-0014
/// §Cancellation under sync invoke for the shape.
///
/// # `Send + Sync + 'static`
///
/// Required because the substrate holds providers behind an `Arc`
/// and hands them to the SqlService's dispatch layer, which itself
/// crosses task boundaries.
pub trait WorkflowProvider: Send + Sync + 'static {
    /// Provider prefix this implementation claims — e.g. `"sched"`,
    /// `"cm"`, `"auth"`. Called once at substrate registration
    /// time. Must be lowercase-kebab; the substrate does not
    /// re-validate today but future ADRs may.
    fn provider_prefix(&self) -> &str;

    /// Look up the descriptor for one workflow-id. `id.provider`
    /// always matches this provider's prefix at the call site (the
    /// substrate routes before calling), so implementations can
    /// treat `id.provider` as a redundant check.
    ///
    /// # Errors
    ///
    /// - [`WorkflowError::NotFound`] if the tail is unknown.
    /// - [`WorkflowError::Internal`] on store-side failures.
    fn status(&self, id: &WorkflowId) -> Result<WorkflowDescriptor, WorkflowError>;

    /// Return the step history for one workflow-id.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::status`].
    fn describe(&self, id: &WorkflowId) -> Result<Vec<StepRecord>, WorkflowError>;

    /// Record cancel intent for one workflow-id. The provider's own
    /// worker observes the intent between steps and transitions to
    /// `Cancelled`. Idempotent — a second cancel on a `Cancelling`
    /// or `Cancelled` workflow returns `Ok(())`. A cancel on a
    /// terminal workflow returns [`WorkflowError::AlreadyTerminal`].
    ///
    /// `reason` is a free-form operator-visible string threaded
    /// into the audit record the substrate emits + the terminal
    /// [`StepRecord`] the provider writes.
    ///
    /// # Errors
    ///
    /// - [`WorkflowError::NotFound`], [`WorkflowError::AlreadyTerminal`],
    ///   or [`WorkflowError::Internal`] per shape.
    fn cancel(&self, id: &WorkflowId, reason: &str) -> Result<(), WorkflowError>;

    /// Enumerate workflow-ids this provider owns, optionally
    /// filtered by principal. The substrate's `list` CALL fans this
    /// across every registered provider, then hydrates each id with
    /// a `status` lookup — O(providers × workflows-per-provider),
    /// bounded by the small provider count (three today).
    fn list_ids(&self, principal_filter: Option<&str>) -> Vec<WorkflowId>;
}

/// No-op [`WorkflowProvider`] used at bootstrap and in smoke tests.
/// Registers a fixed prefix, holds no state, and returns
/// [`WorkflowError::NotFound`] for every id-scoped CALL. `list_ids`
/// returns an empty vec.
///
/// The substrate registers one of these under the `null` prefix at
/// boot so `CALL wasmos.workflow.list()` returns zero rows on a
/// bare install (rather than "no providers registered" errors).
/// Downstream subsystems register their real providers alongside;
/// the null provider stays wired.
#[derive(Debug, Clone)]
pub struct NullWorkflowProvider {
    prefix: String,
}

impl NullWorkflowProvider {
    /// Fresh null provider claiming the `"null"` prefix.
    #[must_use]
    pub fn new() -> Self {
        Self {
            prefix: "null".to_string(),
        }
    }

    /// Construct with a caller-supplied prefix — useful when a test
    /// needs multiple null providers under distinct prefixes.
    #[must_use]
    pub fn with_prefix(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }
}

impl Default for NullWorkflowProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkflowProvider for NullWorkflowProvider {
    fn provider_prefix(&self) -> &str {
        &self.prefix
    }

    fn status(&self, _id: &WorkflowId) -> Result<WorkflowDescriptor, WorkflowError> {
        Err(WorkflowError::NotFound)
    }

    fn describe(&self, _id: &WorkflowId) -> Result<Vec<StepRecord>, WorkflowError> {
        Err(WorkflowError::NotFound)
    }

    fn cancel(&self, _id: &WorkflowId, _reason: &str) -> Result<(), WorkflowError> {
        Err(WorkflowError::NotFound)
    }

    fn list_ids(&self, _principal_filter: Option<&str>) -> Vec<WorkflowId> {
        Vec::new()
    }
}

// -----------------------------------------------------------------
// ADR-0014 §S1.b — WorkflowSubstrate ProcedureProvider
// -----------------------------------------------------------------

use std::sync::Arc;
use wasmos_sql_types::procedures::{
    ExecutionClass, InvocationContext, ParameterDefinition, ProcedureDefinition,
    ProcedureError, ProcedureProvider, ProcedureResult, ReturnShape,
};
use wasmos_sql_types::Value;

/// The workflow substrate. Holds `Vec<Arc<dyn WorkflowProvider>>`
/// keyed by prefix and implements [`ProcedureProvider`] to publish
/// the five `wasmos.workflow.*` CALLs the ADR defines.
///
/// Construction is empty — the bootstrap wires providers in one at
/// a time via [`Self::install_workflow`] (matches the existing
/// `install()` / `install_projections()` pattern the SqlService
/// uses). Provider registration is boot-time-only; the ADR pins
/// that as a resolved decision (§Resolved decisions #1) so dispatch
/// stays a cheap `Vec` scan.
pub struct WorkflowSubstrate {
    /// Registered providers. Ordered — the substrate scans in
    /// insertion order and takes the first prefix match. Duplicate
    /// prefixes are rejected at registration; see
    /// [`Self::install_workflow`].
    providers: std::sync::Mutex<Vec<Arc<dyn WorkflowProvider>>>,
    /// Precomputed procedure definitions — same shape every other
    /// `ProcedureProvider` uses (see `CapabilityAuthority::provider`).
    definitions: Vec<ProcedureDefinition>,
}

impl Default for WorkflowSubstrate {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for WorkflowSubstrate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `dyn WorkflowProvider` is not itself Debug (the trait bound
        // would force every impl to derive it); render as the list of
        // registered prefixes instead — enough for boot logs + test
        // failure output.
        f.debug_struct("WorkflowSubstrate")
            .field("registered_prefixes", &self.registered_prefixes())
            .finish()
    }
}

impl WorkflowSubstrate {
    /// Fresh substrate with zero providers. Bootstrap wires the null
    /// provider + subsystem providers via [`Self::install_workflow`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            providers: std::sync::Mutex::new(Vec::new()),
            definitions: build_definitions(),
        }
    }

    /// Register a [`WorkflowProvider`] under its own claimed prefix.
    /// Returns an error if another provider with the same prefix is
    /// already registered (per ADR-0014 §Resolved decision #1 —
    /// registration is boot-time; a duplicate is a bootstrap bug,
    /// not a runtime condition).
    ///
    /// # Errors
    ///
    /// - Returns a `String` diagnostic when the provider's prefix
    ///   collides with an already-registered one. Callers surface
    ///   this in boot logs; the SqlService itself never sees the
    ///   error path.
    pub fn install_workflow(
        &self,
        provider: Arc<dyn WorkflowProvider>,
    ) -> Result<(), String> {
        let prefix = provider.provider_prefix().to_string();
        if prefix.is_empty() {
            return Err(
                "workflow provider registered an empty prefix; must be lowercase-kebab"
                    .into(),
            );
        }
        let mut lock = self
            .providers
            .lock()
            .map_err(|e| format!("workflow substrate poisoned: {e}"))?;
        if lock.iter().any(|p| p.provider_prefix() == prefix) {
            return Err(format!(
                "workflow provider prefix collision: {prefix:?} already registered"
            ));
        }
        lock.push(provider);
        Ok(())
    }

    /// Snapshot of registered prefixes — useful for bootstrap logs
    /// and tests. Order matches registration order.
    #[must_use]
    pub fn registered_prefixes(&self) -> Vec<String> {
        self.providers
            .lock()
            .map(|l| l.iter().map(|p| p.provider_prefix().to_string()).collect())
            .unwrap_or_default()
    }

    /// Fan the given closure across every registered provider —
    /// used by both the [`ProcedureProvider::invoke`] `list`
    /// dispatch and the future [`crate::projections`] materialiser.
    /// Closure receives an `Arc<dyn WorkflowProvider>` so it can
    /// hold the borrow across method calls without keeping the
    /// substrate's outer lock.
    fn each_provider<T, F: FnMut(Arc<dyn WorkflowProvider>) -> T>(
        &self,
        mut f: F,
    ) -> Vec<T> {
        let lock = match self.providers.lock() {
            Ok(l) => l,
            Err(_) => return Vec::new(),
        };
        let snapshot: Vec<Arc<dyn WorkflowProvider>> =
            lock.iter().map(Arc::clone).collect();
        drop(lock);
        snapshot.into_iter().map(&mut f).collect()
    }

    /// Look up a provider by prefix. Returns `None` if the prefix
    /// is not registered. `pub(crate)` because the projection module
    /// re-uses the lookup path.
    pub(crate) fn provider_for(&self, prefix: &str) -> Option<Arc<dyn WorkflowProvider>> {
        let lock = self.providers.lock().ok()?;
        lock.iter()
            .find(|p| p.provider_prefix() == prefix)
            .cloned()
    }
}

/// Precomputed procedure definitions — matches the ADR-0014 §CALL
/// surface table byte-for-byte. Called once from
/// [`WorkflowSubstrate::new`]; the substrate stores + clones on
/// every `procedures()` call.
fn build_definitions() -> Vec<ProcedureDefinition> {
    vec![
        ProcedureDefinition {
            schema_name: "wasmos.workflow".into(),
            procedure_name: "status".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "workflow-id".into(),
                parameter_type: "string".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: "wasmos:workflow/read".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        ProcedureDefinition {
            schema_name: "wasmos.workflow".into(),
            procedure_name: "describe".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "workflow-id".into(),
                parameter_type: "string".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: "wasmos:workflow/read".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        ProcedureDefinition {
            schema_name: "wasmos.workflow".into(),
            procedure_name: "cancel".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "workflow-id".into(),
                    parameter_type: "string".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "reason".into(),
                    parameter_type: "string".into(),
                    required: false,
                },
            ],
            returns: None,
            required_capability: "wasmos:workflow/cancel".into(),
            execution_class: ExecutionClass::Atomic,
        },
        ProcedureDefinition {
            schema_name: "wasmos.workflow".into(),
            procedure_name: "list".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "principal-filter".into(),
                    parameter_type: "string".into(),
                    required: false,
                },
                ParameterDefinition {
                    parameter_name: "status-filter".into(),
                    parameter_type: "string".into(),
                    required: false,
                },
                ParameterDefinition {
                    parameter_name: "provider-filter".into(),
                    parameter_type: "string".into(),
                    required: false,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: "wasmos:workflow/read".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        ProcedureDefinition {
            schema_name: "wasmos.workflow".into(),
            procedure_name: "firings-history".into(),
            parameters: vec![ParameterDefinition {
                parameter_name: "workflow-id".into(),
                parameter_type: "string".into(),
                required: true,
            }],
            returns: Some(ReturnShape {
                shape_kind: "table".into(),
            }),
            required_capability: "wasmos:workflow/read".into(),
            execution_class: ExecutionClass::Idempotent,
        },
        // ADR-0014 §S5 — wait(workflow-id, timeout-ms?). Long-poll
        // sibling of status: blocks (up to timeout-ms) for the
        // workflow to reach a terminal state, then returns its
        // descriptor. Falls through with a still-non-terminal
        // descriptor when the timeout fires. Idempotent — safe to
        // retry on the same operation-id (repeated waits just
        // resume the poll).
        //
        // Operational caveat (documented in the handler): the wait
        // occupies the invoking SqlService caller's thread for the
        // duration. On a single-threaded runtime this blocks other
        // CALLs until the wait resolves; on multi-threaded runtimes
        // it blocks one worker. The bounded timeout is what keeps
        // the substrate honest — callers cannot request an
        // unbounded wait.
        //
        // Default timeout — chosen to be short enough that a
        // caller's dashboard round-trip doesn't stall forever, long
        // enough to actually catch most CM `start` completions
        // (which finish in ms today).
        ProcedureDefinition {
            schema_name: "wasmos.workflow".into(),
            procedure_name: "wait".into(),
            parameters: vec![
                ParameterDefinition {
                    parameter_name: "workflow-id".into(),
                    parameter_type: "string".into(),
                    required: true,
                },
                ParameterDefinition {
                    parameter_name: "timeout-ms".into(),
                    parameter_type: "u32".into(),
                    required: false,
                },
            ],
            returns: Some(ReturnShape {
                shape_kind: "scalar".into(),
            }),
            required_capability: "wasmos:workflow/read".into(),
            execution_class: ExecutionClass::Idempotent,
        },
    ]
}

impl ProcedureProvider for WorkflowSubstrate {
    fn procedures(&self) -> Vec<ProcedureDefinition> {
        self.definitions.clone()
    }

    fn invoke(
        &self,
        procedure: &str,
        arguments: &[Value],
        _context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError> {
        // Parse-once helper: extracts arg[0] as a wire-form workflow-
        // id + delegates to a per-CALL handler with the parsed
        // WorkflowId + owning provider already resolved.
        match procedure {
            "status" => handle_status(self, arguments),
            "describe" => handle_describe(self, arguments),
            "cancel" => handle_cancel(self, arguments),
            "list" => handle_list(self, arguments),
            "firings-history" => handle_firings_history(self, arguments),
            "wait" => handle_wait(self, arguments),
            _ => Err(ProcedureError::NotFound),
        }
    }
}

/// Extract the first argument as a wire-form workflow-id string.
fn extract_workflow_id_arg(args: &[Value]) -> Result<&str, ProcedureError> {
    match args.first() {
        Some(Value::String(s)) => Ok(s.as_str()),
        _ => Err(ProcedureError::InvalidArgument(
            "workflow-id argument required (string)".into(),
        )),
    }
}

/// Extract an optional string argument at `idx`. `None` when the arg
/// is absent OR when it is present as a null-shaped value the SqlService
/// might hand us (matches the ADR-0011 optional-arg convention).
fn extract_optional_string(args: &[Value], idx: usize) -> Option<String> {
    match args.get(idx) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// Parse the wire form + resolve the owning provider. Returns the
/// [`WorkflowId`] + a cloned `Arc` to the provider.
fn resolve_provider_for_id(
    substrate: &WorkflowSubstrate,
    wire: &str,
) -> Result<(WorkflowId, Arc<dyn WorkflowProvider>), ProcedureError> {
    let id = WorkflowId::parse(wire).map_err(workflow_err_to_procedure_err)?;
    let provider = substrate.provider_for(&id.provider).ok_or_else(|| {
        ProcedureError::InvalidArgument(format!(
            "no workflow provider registered for prefix {:?}",
            id.provider
        ))
    })?;
    Ok((id, provider))
}

/// Map a [`WorkflowError`] to the SqlService's [`ProcedureError`]
/// shape. WrongProvider + NotFound both surface as `NotFound` /
/// `InvalidArgument` respectively; `Internal` becomes
/// `InvalidArgument` with the message (until the SqlService grows a
/// generic `Internal` variant — see the ADR-0013 error-shape note).
fn workflow_err_to_procedure_err(err: WorkflowError) -> ProcedureError {
    match err {
        WorkflowError::NotFound => ProcedureError::NotFound,
        WorkflowError::WrongProvider(msg) => {
            ProcedureError::InvalidArgument(format!("wrong provider: {msg}"))
        }
        WorkflowError::AlreadyTerminal => ProcedureError::InvalidArgument(
            "workflow is already in a terminal state; cancel is a no-op".into(),
        ),
        WorkflowError::Internal(msg) => {
            ProcedureError::InvalidArgument(format!("workflow provider error: {msg}"))
        }
    }
}

/// Serialize a [`WorkflowDescriptor`] to the JSON row shape the
/// SqlService's scalar/table return path consumes.
fn descriptor_row(desc: &WorkflowDescriptor) -> Value {
    // Substrate serializes as {id, provider, tail, origin, principal,
    // status, started_at_ns, updated_at_ns, completed_at_ns,
    // progress_pct}. Keeping the flat shape (rather than nesting
    // `id: {provider, tail}`) matches how the projection provider
    // will materialise rows so operators writing SELECT queries see
    // the same columns everywhere.
    let json = serde_json::json!({
        "id": desc.id.wire_form(),
        "provider": desc.id.provider,
        "tail": desc.id.tail,
        "origin": desc.origin,
        "principal": desc.principal,
        "status": desc.status.as_str(),
        "started_at_ns": desc.started_at_ns,
        "updated_at_ns": desc.updated_at_ns,
        "completed_at_ns": desc.completed_at_ns,
        "progress_pct": desc.progress_pct,
    });
    Value::Json(json.to_string())
}

/// Serialize a [`StepRecord`] to the JSON row shape.
fn step_row(step: &StepRecord) -> Value {
    let json = serde_json::json!({
        "seq": step.seq,
        "timestamp_ns": step.timestamp_ns,
        "kind": step.kind,
        "payload": step.payload,
        "correlation_id": step.correlation_id,
    });
    Value::Json(json.to_string())
}

fn handle_status(
    substrate: &WorkflowSubstrate,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    let wire = extract_workflow_id_arg(args)?;
    let (id, provider) = resolve_provider_for_id(substrate, wire)?;
    let desc = provider.status(&id).map_err(workflow_err_to_procedure_err)?;
    Ok(ProcedureResult::Rows(vec![descriptor_row(&desc)]))
}

fn handle_describe(
    substrate: &WorkflowSubstrate,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    let wire = extract_workflow_id_arg(args)?;
    let (id, provider) = resolve_provider_for_id(substrate, wire)?;
    let steps = provider
        .describe(&id)
        .map_err(workflow_err_to_procedure_err)?;
    Ok(ProcedureResult::Rows(
        steps.iter().map(step_row).collect(),
    ))
}

fn handle_cancel(
    substrate: &WorkflowSubstrate,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    let wire = extract_workflow_id_arg(args)?;
    let reason = extract_optional_string(args, 1).unwrap_or_else(|| "".into());
    let (id, provider) = resolve_provider_for_id(substrate, wire)?;
    provider
        .cancel(&id, &reason)
        .map_err(workflow_err_to_procedure_err)?;
    Ok(ProcedureResult::Void)
}

fn handle_list(
    substrate: &WorkflowSubstrate,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    let principal_filter = extract_optional_string(args, 0);
    let status_filter = extract_optional_string(args, 1);
    let provider_filter = extract_optional_string(args, 2);
    let parsed_status_filter: Option<WorkflowStatus> =
        status_filter.as_deref().and_then(|s| match s {
            "pending" => Some(WorkflowStatus::Pending),
            "running" => Some(WorkflowStatus::Running),
            "suspended" => Some(WorkflowStatus::Suspended),
            "cancelling" => Some(WorkflowStatus::Cancelling),
            "completed" => Some(WorkflowStatus::Completed),
            "failed" => Some(WorkflowStatus::Failed),
            "cancelled" => Some(WorkflowStatus::Cancelled),
            "interrupted" => Some(WorkflowStatus::Interrupted),
            _ => None,
        });

    // Fan out: for every registered provider (or only the one whose
    // prefix matches `provider_filter`), collect list_ids →
    // hydrate → filter by status.
    let per_provider = substrate.each_provider(|provider| {
        if let Some(want) = provider_filter.as_deref() {
            if provider.provider_prefix() != want {
                return Vec::new();
            }
        }
        let ids = provider.list_ids(principal_filter.as_deref());
        ids.into_iter()
            .filter_map(|id| provider.status(&id).ok())
            .filter(|desc| {
                parsed_status_filter.map_or(true, |want| desc.status == want)
            })
            .map(|d| descriptor_row(&d))
            .collect::<Vec<Value>>()
    });
    Ok(ProcedureResult::Rows(
        per_provider.into_iter().flatten().collect(),
    ))
}

fn handle_firings_history(
    substrate: &WorkflowSubstrate,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    // S1.b: passthrough to describe() — the ADR calls out that
    // providers without a richer-than-step history "return the same
    // rows describe would". S2 wires the scheduler's real firings-
    // history through this path with its extra target/args/outcome
    // columns.
    handle_describe(substrate, args)
}

/// Default timeout for [`wait`] when the caller omits `timeout-ms`.
/// Chosen to be short enough that a caller's dashboard round-trip
/// doesn't stall forever, long enough to actually catch the CM
/// `start` / scheduler `trigger-now` completions that finish in ms
/// today. Tunable by the caller — the parameter is optional.
const WAIT_DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// Wall-clock interval between status polls inside [`wait`]. 50ms
/// balances "responsive on a fast completion" against "one worker
/// thread busy polling doesn't burn CPU". A future async slice
/// would replace this with a tokio Notify.
const WAIT_POLL_INTERVAL_MS: u64 = 50;

/// ADR-0014 §S5 — bounded long-poll for a workflow to reach a
/// terminal state. Blocks the invoking thread up to
/// `timeout-ms` (default [`WAIT_DEFAULT_TIMEOUT_MS`]), checking
/// status every [`WAIT_POLL_INTERVAL_MS`]. Returns the descriptor —
/// terminal on completion, still-non-terminal on timeout.
///
/// **Operational caveat.** This handler occupies the invoking
/// SqlService caller's thread for the wait duration. On a
/// single-threaded tokio runtime, other CALLs stall until the wait
/// resolves. On a multi-threaded runtime one worker is unavailable
/// for the duration. The bounded timeout is what keeps the substrate
/// honest — callers cannot request an unbounded wait.
///
/// The ADR-0014 §Progress observation section landed as "poll-only
/// in 0.1.0". This handler is the S5 amendment: callers who want
/// long-poll semantics can opt in explicitly per-CALL. Poll-and-
/// backoff via `status` remains the recommended default for chatty
/// dashboards.
fn handle_wait(
    substrate: &WorkflowSubstrate,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    let wire = extract_workflow_id_arg(args)?;
    let (id, provider) = resolve_provider_for_id(substrate, wire)?;
    let timeout_ms: u64 = match args.get(1) {
        None => WAIT_DEFAULT_TIMEOUT_MS,
        Some(Value::S64(v)) if *v > 0 => u64::try_from(*v).unwrap_or(WAIT_DEFAULT_TIMEOUT_MS),
        Some(Value::String(s)) if !s.is_empty() => s
            .parse::<u64>()
            .unwrap_or(WAIT_DEFAULT_TIMEOUT_MS),
        _ => WAIT_DEFAULT_TIMEOUT_MS,
    };

    // Loop: check status, break on terminal, sleep, retry until
    // timeout. Uses std::time::Instant + std::thread::sleep so the
    // sync ProcedureProvider::invoke contract stays unchanged — no
    // tokio Handle dependency, no async spread through the trait.
    let start = std::time::Instant::now();
    let deadline = start + std::time::Duration::from_millis(timeout_ms);
    loop {
        let desc = provider.status(&id).map_err(workflow_err_to_procedure_err)?;
        if desc.status.is_terminal() {
            return Ok(ProcedureResult::Rows(vec![descriptor_row(&desc)]));
        }
        if std::time::Instant::now() >= deadline {
            // Timeout — return the last non-terminal descriptor. The
            // caller can retry wait() or fall back to polling status.
            return Ok(ProcedureResult::Rows(vec![descriptor_row(&desc)]));
        }
        std::thread::sleep(std::time::Duration::from_millis(WAIT_POLL_INTERVAL_MS));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_id_parse_wire_form_roundtrip() {
        let wire = "sched:019fe264-03ee-7671-b737-29c4b285f2e0";
        let id = WorkflowId::parse(wire).expect("valid wire form");
        assert_eq!(id.provider, "sched");
        assert_eq!(id.tail, "019fe264-03ee-7671-b737-29c4b285f2e0");
        assert_eq!(id.wire_form(), wire);
        assert_eq!(format!("{id}"), wire);
    }

    #[test]
    fn workflow_id_parse_tail_with_embedded_colon() {
        // Split on the FIRST `:` — tails may contain further colons
        // for provider-chosen formats.
        let id = WorkflowId::parse("cm:instance:42").expect("valid");
        assert_eq!(id.provider, "cm");
        assert_eq!(id.tail, "instance:42");
        assert_eq!(id.wire_form(), "cm:instance:42");
    }

    #[test]
    fn workflow_id_parse_rejects_missing_separator() {
        let err = WorkflowId::parse("noprefix").expect_err("no `:`");
        assert!(matches!(err, WorkflowError::WrongProvider(_)));
    }

    #[test]
    fn workflow_id_parse_rejects_empty_prefix() {
        let err = WorkflowId::parse(":tail-only").expect_err("empty prefix");
        assert!(matches!(err, WorkflowError::WrongProvider(_)));
    }

    #[test]
    fn workflow_status_terminal_transitions() {
        for s in [
            WorkflowStatus::Completed,
            WorkflowStatus::Failed,
            WorkflowStatus::Cancelled,
            WorkflowStatus::Interrupted,
        ] {
            assert!(s.is_terminal(), "{} must be terminal", s.as_str());
        }
        for s in [
            WorkflowStatus::Pending,
            WorkflowStatus::Running,
            WorkflowStatus::Suspended,
            WorkflowStatus::Cancelling,
        ] {
            assert!(!s.is_terminal(), "{} must not be terminal", s.as_str());
        }
    }

    #[test]
    fn workflow_status_as_str_matches_kebab_case_serde() {
        // as_str() and serde's rename_all = "kebab-case" MUST agree
        // — the projection provider (S1.c) serialises via as_str and
        // downstream JOINs consume the serde form.
        for (status, expected) in [
            (WorkflowStatus::Pending, "pending"),
            (WorkflowStatus::Running, "running"),
            (WorkflowStatus::Suspended, "suspended"),
            (WorkflowStatus::Cancelling, "cancelling"),
            (WorkflowStatus::Completed, "completed"),
            (WorkflowStatus::Failed, "failed"),
            (WorkflowStatus::Cancelled, "cancelled"),
            (WorkflowStatus::Interrupted, "interrupted"),
        ] {
            assert_eq!(status.as_str(), expected);
            let json = serde_json::to_string(&status).expect("serialize");
            // Serde wraps enum variants in quotes.
            assert_eq!(json, format!("\"{expected}\""));
        }
    }

    #[test]
    fn null_provider_returns_not_found_and_empty_list() {
        let np = NullWorkflowProvider::new();
        assert_eq!(np.provider_prefix(), "null");
        let id = WorkflowId {
            provider: "null".into(),
            tail: "any".into(),
        };
        assert_eq!(np.status(&id), Err(WorkflowError::NotFound));
        assert_eq!(np.describe(&id), Err(WorkflowError::NotFound));
        assert_eq!(np.cancel(&id, "reason"), Err(WorkflowError::NotFound));
        assert!(np.list_ids(None).is_empty());
        assert!(np.list_ids(Some("some-principal")).is_empty());
    }

    #[test]
    fn null_provider_with_custom_prefix() {
        let np = NullWorkflowProvider::with_prefix("test");
        assert_eq!(np.provider_prefix(), "test");
        assert!(np.list_ids(None).is_empty());
    }

    // ---- ADR-0014 §S1.b — WorkflowSubstrate tests ----

    fn test_ctx() -> InvocationContext {
        InvocationContext {
            principal: "test:workflow".into(),
            capabilities: vec!["wasmos:workflow/read".into()],
            correlation_id: "corr-wf".into(),
            operation_id: None,
            cancel: Default::default(),
        }
    }

    #[test]
    fn substrate_procedures_publishes_six_definitions_in_the_wasmos_workflow_schema() {
        // Guard against a regression where a follow-up drops or
        // renames a CALL. Every entry must live under wasmos.workflow.
        // ADR-0014 §S1 pinned five CALLs; §S5 added `wait`.
        let sub = WorkflowSubstrate::new();
        let defs = sub.procedures();
        assert_eq!(defs.len(), 6, "S1 + S5 = six CALLs");
        let names: Vec<&str> = defs.iter().map(|d| d.procedure_name.as_str()).collect();
        for expected in [
            "status",
            "describe",
            "cancel",
            "list",
            "firings-history",
            "wait",
        ] {
            assert!(
                names.contains(&expected),
                "missing procedure {expected}; got {names:?}"
            );
        }
        for def in &defs {
            assert_eq!(def.schema_name, "wasmos.workflow");
            assert!(
                def.required_capability.starts_with("wasmos:workflow/"),
                "capability must sit under wasmos:workflow/*; got {:?}",
                def.required_capability
            );
        }
    }

    #[test]
    fn substrate_registration_rejects_duplicate_prefix() {
        let sub = WorkflowSubstrate::new();
        sub.install_workflow(Arc::new(NullWorkflowProvider::with_prefix("dup")))
            .expect("first registration");
        let err = sub
            .install_workflow(Arc::new(NullWorkflowProvider::with_prefix("dup")))
            .expect_err("second must collide");
        assert!(err.contains("dup"), "error must name the colliding prefix");
    }

    #[test]
    fn substrate_registration_rejects_empty_prefix() {
        let sub = WorkflowSubstrate::new();
        let err = sub
            .install_workflow(Arc::new(NullWorkflowProvider::with_prefix("")))
            .expect_err("empty prefix must be rejected");
        assert!(err.contains("empty prefix"), "error must name the condition");
    }

    #[test]
    fn substrate_list_returns_empty_rows_with_only_null_provider() {
        // The bare-install smoke: with just the null provider
        // registered, CALL wasmos.workflow.list() must return zero
        // rows (not error). This is the ADR-0014 §S1 acceptance
        // criterion.
        let sub = WorkflowSubstrate::new();
        sub.install_workflow(Arc::new(NullWorkflowProvider::new()))
            .expect("null provider registers");
        let out = sub
            .invoke("list", &[], &test_ctx())
            .expect("list must not error on a bare install");
        let ProcedureResult::Rows(rows) = out else {
            panic!("expected Rows, got {out:?}");
        };
        assert!(rows.is_empty(), "null-provider list must yield zero rows");
    }

    #[test]
    fn substrate_status_on_unknown_prefix_returns_invalid_argument() {
        // status('unknown:foo') — no provider registered under
        // 'unknown', so the substrate surfaces InvalidArgument
        // rather than delegating.
        let sub = WorkflowSubstrate::new();
        sub.install_workflow(Arc::new(NullWorkflowProvider::new()))
            .expect("register");
        let err = sub
            .invoke(
                "status",
                &[Value::String("unknown:tail".into())],
                &test_ctx(),
            )
            .expect_err("unknown prefix must error");
        let ProcedureError::InvalidArgument(msg) = err else {
            panic!("expected InvalidArgument, got {err:?}");
        };
        assert!(msg.contains("unknown"), "error must name the prefix");
    }

    #[test]
    fn substrate_status_on_null_provider_returns_not_found() {
        // status('null:any-tail') — prefix resolves, null provider
        // returns NotFound → surfaces as ProcedureError::NotFound.
        let sub = WorkflowSubstrate::new();
        sub.install_workflow(Arc::new(NullWorkflowProvider::new()))
            .expect("register");
        let err = sub
            .invoke(
                "status",
                &[Value::String("null:any-tail".into())],
                &test_ctx(),
            )
            .expect_err("null provider returns NotFound");
        assert_eq!(err, ProcedureError::NotFound);
    }

    #[test]
    fn substrate_status_rejects_missing_id_argument() {
        let sub = WorkflowSubstrate::new();
        let err = sub
            .invoke("status", &[], &test_ctx())
            .expect_err("missing arg must error");
        let ProcedureError::InvalidArgument(msg) = err else {
            panic!("expected InvalidArgument, got {err:?}");
        };
        assert!(msg.contains("workflow-id"), "error must name the missing arg");
    }

    #[test]
    fn substrate_unknown_procedure_returns_not_found() {
        let sub = WorkflowSubstrate::new();
        let err = sub
            .invoke("nope", &[], &test_ctx())
            .expect_err("unknown procedure must NotFound");
        assert_eq!(err, ProcedureError::NotFound);
    }

    #[test]
    fn substrate_cancel_on_null_provider_returns_not_found() {
        let sub = WorkflowSubstrate::new();
        sub.install_workflow(Arc::new(NullWorkflowProvider::new()))
            .expect("register");
        let err = sub
            .invoke(
                "cancel",
                &[
                    Value::String("null:t".into()),
                    Value::String("operator-abort".into()),
                ],
                &test_ctx(),
            )
            .expect_err("null cancel returns NotFound");
        assert_eq!(err, ProcedureError::NotFound);
    }

    // ---- ADR-0014 §S5 — wait tests ----

    #[test]
    fn substrate_wait_returns_immediately_when_workflow_is_already_terminal() {
        // Provider that reports a terminal workflow. wait() must
        // short-circuit before its first sleep — the whole call
        // finishes in less than one poll interval.
        struct TerminalProvider {
            fixed_id: WorkflowId,
        }
        impl WorkflowProvider for TerminalProvider {
            fn provider_prefix(&self) -> &str {
                "term"
            }
            fn status(&self, id: &WorkflowId) -> Result<WorkflowDescriptor, WorkflowError> {
                Ok(WorkflowDescriptor {
                    id: id.clone(),
                    origin: "test".into(),
                    principal: "test".into(),
                    status: WorkflowStatus::Completed,
                    started_at_ns: 1,
                    updated_at_ns: 2,
                    completed_at_ns: Some(2),
                    progress_pct: Some(100),
                })
            }
            fn describe(&self, _id: &WorkflowId) -> Result<Vec<StepRecord>, WorkflowError> {
                Ok(Vec::new())
            }
            fn cancel(&self, _id: &WorkflowId, _r: &str) -> Result<(), WorkflowError> {
                Ok(())
            }
            fn list_ids(&self, _p: Option<&str>) -> Vec<WorkflowId> {
                vec![self.fixed_id.clone()]
            }
        }
        let sub = WorkflowSubstrate::new();
        let id = WorkflowId {
            provider: "term".into(),
            tail: "abc".into(),
        };
        sub.install_workflow(Arc::new(TerminalProvider {
            fixed_id: id.clone(),
        }))
        .expect("register");
        let start = std::time::Instant::now();
        let out = sub
            .invoke(
                "wait",
                &[
                    Value::String(id.wire_form()),
                    Value::S64(5000), // 5s timeout — should not be used
                ],
                &test_ctx(),
            )
            .expect("wait on terminal must not error");
        let elapsed = start.elapsed();
        assert!(
            elapsed.as_millis() < 50,
            "wait on already-terminal must return before one poll interval; took {elapsed:?}"
        );
        let ProcedureResult::Rows(rows) = out else {
            panic!("expected Rows");
        };
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn substrate_wait_returns_after_timeout_on_still_running_workflow() {
        // Provider that ALWAYS reports Running. wait() must return
        // after ~timeout_ms elapsed, carrying the last (still non-
        // terminal) descriptor.
        struct StuckProvider {
            fixed_id: WorkflowId,
        }
        impl WorkflowProvider for StuckProvider {
            fn provider_prefix(&self) -> &str {
                "stuck"
            }
            fn status(&self, id: &WorkflowId) -> Result<WorkflowDescriptor, WorkflowError> {
                Ok(WorkflowDescriptor {
                    id: id.clone(),
                    origin: "test".into(),
                    principal: "test".into(),
                    status: WorkflowStatus::Running,
                    started_at_ns: 1,
                    updated_at_ns: 2,
                    completed_at_ns: None,
                    progress_pct: None,
                })
            }
            fn describe(&self, _id: &WorkflowId) -> Result<Vec<StepRecord>, WorkflowError> {
                Ok(Vec::new())
            }
            fn cancel(&self, _id: &WorkflowId, _r: &str) -> Result<(), WorkflowError> {
                Ok(())
            }
            fn list_ids(&self, _p: Option<&str>) -> Vec<WorkflowId> {
                vec![self.fixed_id.clone()]
            }
        }
        let sub = WorkflowSubstrate::new();
        let id = WorkflowId {
            provider: "stuck".into(),
            tail: "abc".into(),
        };
        sub.install_workflow(Arc::new(StuckProvider {
            fixed_id: id.clone(),
        }))
        .expect("register");
        let start = std::time::Instant::now();
        // 200ms timeout — short enough to not slow the test suite.
        let out = sub
            .invoke(
                "wait",
                &[
                    Value::String(id.wire_form()),
                    Value::S64(200),
                ],
                &test_ctx(),
            )
            .expect("wait on stuck workflow must not error");
        let elapsed = start.elapsed();
        assert!(
            elapsed.as_millis() >= 190,
            "wait must respect the timeout; expected >=190ms, got {elapsed:?}"
        );
        assert!(
            elapsed.as_millis() < 500,
            "wait must not overshoot the timeout materially; got {elapsed:?}"
        );
        let ProcedureResult::Rows(rows) = out else {
            panic!("expected Rows");
        };
        assert_eq!(rows.len(), 1);
        let Value::Json(row_json) = &rows[0] else {
            panic!("expected Json");
        };
        assert!(
            row_json.contains("\"status\":\"running\""),
            "timeout return must carry the last non-terminal status; got: {row_json}"
        );
    }

    #[test]
    fn substrate_wait_rejects_missing_id() {
        let sub = WorkflowSubstrate::new();
        let err = sub
            .invoke("wait", &[], &test_ctx())
            .expect_err("no id → error");
        assert!(matches!(err, ProcedureError::InvalidArgument(_)));
    }

    #[test]
    fn substrate_wait_on_unknown_prefix_returns_invalid_argument() {
        let sub = WorkflowSubstrate::new();
        let err = sub
            .invoke(
                "wait",
                &[Value::String("nowhere:xyz".into())],
                &test_ctx(),
            )
            .expect_err("unknown prefix");
        assert!(matches!(err, ProcedureError::InvalidArgument(_)));
    }

    #[test]
    fn substrate_list_dispatches_across_multiple_providers() {
        // A provider that returns fixed rows lets us assert the
        // list() fan-out actually reaches every registered provider.
        struct FixedProvider {
            prefix: String,
            fixed_id: WorkflowId,
        }
        impl WorkflowProvider for FixedProvider {
            fn provider_prefix(&self) -> &str {
                &self.prefix
            }
            fn status(&self, id: &WorkflowId) -> Result<WorkflowDescriptor, WorkflowError> {
                if id == &self.fixed_id {
                    Ok(WorkflowDescriptor {
                        id: id.clone(),
                        origin: "test.origin".into(),
                        principal: "test:p".into(),
                        status: WorkflowStatus::Running,
                        started_at_ns: 100,
                        updated_at_ns: 200,
                        completed_at_ns: None,
                        progress_pct: Some(42),
                    })
                } else {
                    Err(WorkflowError::NotFound)
                }
            }
            fn describe(&self, _id: &WorkflowId) -> Result<Vec<StepRecord>, WorkflowError> {
                Ok(Vec::new())
            }
            fn cancel(&self, _id: &WorkflowId, _reason: &str) -> Result<(), WorkflowError> {
                Ok(())
            }
            fn list_ids(&self, _principal_filter: Option<&str>) -> Vec<WorkflowId> {
                vec![self.fixed_id.clone()]
            }
        }
        let sub = WorkflowSubstrate::new();
        sub.install_workflow(Arc::new(FixedProvider {
            prefix: "prov-a".into(),
            fixed_id: WorkflowId {
                provider: "prov-a".into(),
                tail: "aaa".into(),
            },
        }))
        .expect("register a");
        sub.install_workflow(Arc::new(FixedProvider {
            prefix: "prov-b".into(),
            fixed_id: WorkflowId {
                provider: "prov-b".into(),
                tail: "bbb".into(),
            },
        }))
        .expect("register b");
        let ProcedureResult::Rows(rows) = sub
            .invoke("list", &[], &test_ctx())
            .expect("list must succeed")
        else {
            panic!("expected Rows");
        };
        assert_eq!(rows.len(), 2, "list must fan across both providers");
        // Filter by provider-filter — only rows from the requested
        // prefix.
        let ProcedureResult::Rows(filtered) = sub
            .invoke(
                "list",
                &[
                    Value::String("".into()), // principal-filter: empty
                    Value::String("".into()), // status-filter: empty
                    Value::String("prov-a".into()),
                ],
                &test_ctx(),
            )
            .expect("filtered list must succeed")
        else {
            panic!("expected Rows");
        };
        assert_eq!(filtered.len(), 1, "provider-filter must narrow to prov-a");
    }
}
