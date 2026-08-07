//! Native Rust `ProcedureProvider` — mirror of the
//! `wasmos:sql-procedure/provider@1.0.0` WIT interface.
//!
//! Slice 11 of the SQL-system-interface arc. Ships the CALL surface
//! and the trait real service crates will implement to publish
//! administrative operations (`CALL wasmos.components.start(...)`,
//! `CALL wasmos.capabilities.grant(...)`, etc.). Same pattern as
//! `ProjectionProvider` (still in `wasmos-runtime` for now — Phase 0
//! only extracted the procedure surface + the shared [`Value`] cell
//! type): the SqlService discovers registered providers, aggregates
//! their procedures into one virtual catalog, and routes CALL
//! statements to the owning provider.
//!
//! Slice 11 wires the infrastructure end-to-end with ONE
//! demonstrating procedure — `CALL wasmos.system.refresh()` — that
//! lives as an intrinsic on the SqlService itself rather than as an
//! external provider. External providers land as real service crates
//! arrive (component manager, capability authority, scheduler);
//! each implements this trait and registers via
//! `SqlService::register_procedure_provider`.
//!
//! Types parallel the WIT so the eventual bindgen bridge is a
//! mechanical From/Into layer atop these.

use crate::cancel::CancelToken;
use crate::value::Value;

/// One procedure a provider exposes. Enumerated by the SqlService
/// at catalog assembly time.
#[derive(Debug, Clone)]
pub struct ProcedureDefinition {
    pub schema_name: String,
    pub procedure_name: String,
    pub parameters: Vec<ParameterDefinition>,
    pub returns: Option<ReturnShape>,
    /// Capability the caller must hold. Checked centrally by the
    /// SqlService BEFORE `invoke` is called; a provider MAY enforce
    /// additional domain-specific authorization but cannot weaken
    /// this. Slice 11 stub: capability check is present-but-permissive
    /// (accepts any principal); real authority lands with the
    /// capability service.
    pub required_capability: String,
    pub execution_class: ExecutionClass,
}

#[derive(Debug, Clone)]
pub struct ParameterDefinition {
    pub parameter_name: String,
    /// Opaque type string for slice 11 (`"string"`, `"instance-id"`,
    /// `"policy-json"`). Typed shape grows once real service
    /// procedures need it.
    pub parameter_type: String,
    pub required: bool,
}

#[derive(Debug, Clone)]
pub struct ReturnShape {
    /// `"void"`, `"scalar"`, `"table"`, `"workflow-id"`, or
    /// `"operation-id"`. The SqlService uses this to shape the
    /// result set it returns.
    pub shape_kind: String,
}

/// Transactional class of the operation. Mirror of the WIT
/// `execution-class` enum. Determines how the SQL layer surfaces
/// retry, ID assignment, and result timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionClass {
    /// Operation commits entirely within one transactional
    /// authority. SQL transaction rollback rolls the operation back.
    Atomic,
    /// Operation may be retried safely using an `operation-id`.
    /// Non-atomic but safe to repeat.
    Idempotent,
    /// Operation executes as a durable multi-step workflow. SQL
    /// returns a workflow-id immediately; caller polls
    /// `wasmos.workflows.workflows` for progress.
    Workflow,
    /// Operation may partially complete. Result carries detailed
    /// per-step outcomes.
    BestEffort,
}

/// Context the SqlService passes to every `invoke` call. The
/// principal + capabilities snapshot is the same one used for the
/// central authorization check.
#[derive(Debug, Clone, Default)]
pub struct InvocationContext {
    pub principal: String,
    pub capabilities: Vec<String>,
    /// Correlates the invocation with its audit records and any
    /// spawned workflow. Assigned by the SqlService.
    pub correlation_id: String,
    /// Client-supplied idempotency token for `idempotent`-class
    /// operations. Providers keyed on this MUST return the stored
    /// result for a repeated `operation-id` rather than re-executing.
    pub operation_id: Option<String>,
    /// Cooperative-cancellation signal for this invocation. Callees
    /// performing long-running work SHOULD poll
    /// [`CancelToken::is_cancelled`] between chunks and, on `true`,
    /// return promptly with an appropriate error state — the
    /// dispatcher boundary maps a raised token to a cancelled outcome
    /// regardless of what the callee returned.
    ///
    /// Never intentionally `None` in production — dispatchers mint a
    /// fresh token per invocation and register it with the
    /// cancellation registry before dispatching. Callers that use
    /// `Default` (tests, quick fixtures) get an un-raised standalone
    /// token; the cancel side is inert unless someone explicitly
    /// wires it up.
    pub cancel: CancelToken,
}

/// Result variants match the three common shapes: pure side effect
/// (`Void`), tabular data returned inline (`Rows`), and long-running
/// operations that returned a handle the caller polls separately
/// (`WorkflowId`).
#[derive(Debug, Clone)]
pub enum ProcedureResult {
    Void,
    Rows(Vec<Value>),
    WorkflowId(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProcedureError {
    NotFound,
    /// Provider-level authorization denied the call after the
    /// central capability check passed. Distinct from central-
    /// check failure.
    Unauthorized,
    InvalidArgument(String),
    /// Optimistic-lock or state-transition conflict; caller MAY
    /// retry after reading the current state.
    Conflict(String),
    Internal(String),
}

impl std::fmt::Display for ProcedureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "procedure not found"),
            Self::Unauthorized => write!(f, "unauthorized"),
            Self::InvalidArgument(s) => write!(f, "invalid argument: {s}"),
            Self::Conflict(s) => write!(f, "conflict: {s}"),
            Self::Internal(s) => write!(f, "internal: {s}"),
        }
    }
}

impl std::error::Error for ProcedureError {}

/// Interface each administrative service implements to publish its
/// procedures to the WasmOS SQL catalog. Same shape as
/// ProjectionProvider: the SqlService discovers, aggregates,
/// authorizes, dispatches — the provider owns semantics.
pub trait ProcedureProvider: Send + Sync {
    /// Declare every procedure this provider exposes. Called once
    /// at catalog assembly time.
    fn procedures(&self) -> Vec<ProcedureDefinition>;

    /// Execute a procedure. The SqlService has already authorized
    /// the call against the declared `required_capability`; the
    /// provider handles argument decoding, domain-specific
    /// authorization, and the underlying service call.
    fn invoke(
        &self,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError>;
}
