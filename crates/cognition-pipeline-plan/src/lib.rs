//! §55 ExecutionPlan derivation.
//!
//! Consumes a validated [`cognition_typed_plan::TypedPlan`]
//! and produces a runtime-ready [`ExecutionPlan`]:
//!
//! - Nodes topologically sorted so a scheduler drains upstream
//!   before running downstream.
//! - Per-node [`ResolvedNode`] carrying the plan component id,
//!   the component ref, and the incoming + outgoing edge
//!   indices the scheduler wires channels against.
//! - Per-edge [`ResolvedChannel`] carrying the producer node
//!   index + port + consumer node index + port + mode/queue.
//! - Optional [`PipelineIdentity`] pin — a plan derived from a
//!   TypedPlan inherits that plan's canonical identity, so
//!   downstream observability + reproducibility checks can
//!   trace a running plan back to its content-addressed
//!   pipeline id.
//!
//! [`PipelineIdentity`]: cognition_pipeline_canonical::PipelineIdentity

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod hints;
pub mod plan;

pub use hints::hint_aware_ordering;
pub use plan::{
    to_execution_plan_from_typed_plan, ExecutionPlan, PlanError, ResolvedChannel, ResolvedNode,
};
