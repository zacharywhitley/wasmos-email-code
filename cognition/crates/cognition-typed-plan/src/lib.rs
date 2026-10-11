//! `TypedPlan` — cognition's typed-metadata wrapper over
//! `wasmos_compose::PlanV1`.
//!
//! One underlying composition data model — the wasmos plan
//! record — plus side-tables carrying the per-edge / per-node
//! metadata cognition consumes (TypeTag, EdgeMode, QueueConfig,
//! NodeLifecycle, ExecutionHint, TrustTier, per-node
//! determinism overrides, pipeline-level execution mode).
//!
//! Design goal: ONE composition graph across the workspace.
//! `TypedPlan` IS a `Plan` plus attributes — not a parallel
//! record.  When cognition composes, `.plan` passes to
//! `wasmos-compose::compose` verbatim.  When cognition drives,
//! `cognition-pipeline-runtime` consumes both `.plan` (for
//! the composed artifact) and the metadata side-tables (for
//! lifecycle, queues, streaming, hints).
//!
//! Retires `cognition-pipeline-validate::PipelineGraph`.  See
//! `docs/framework-roadmap.md` §3.8 + §5 (Track B.0) for the
//! migration rationale.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod binding_ref;
pub mod canonical;
pub mod plan;
pub mod xyflow;

pub use binding_ref::BindingRef;
pub use canonical::{CanonicalError, SCHEMA_TAG};
pub use plan::TypedPlan;
pub use xyflow::XYFLOW_SCHEMA;
