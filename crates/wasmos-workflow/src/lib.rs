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
}
