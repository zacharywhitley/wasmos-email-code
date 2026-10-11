//! Pipeline-execution driver on top of `wasmos-runtime-api`.
//!
//! Consumes a cognition [`ExecutionPlan`] + a per-node
//! [`ComponentSource`] map, prepares an executable pipeline
//! (compile every source + instantiate every node via the
//! [`Runtime`] trait), and wires per-edge channels between
//! adjacent instances.  Sample-driving lands in a follow-on
//! slice — this initial spike covers the prepare + wire
//! lifecycle so downstream slices can plug a real invocation
//! loop on top.
//!
//! Respects the §60 ownership boundary: wasmos owns the
//! runtime; this crate is the cognition-side glue that turns
//! an ExecutionPlan into a runnable pipeline.
//!
//! [`ExecutionPlan`]: cognition_pipeline_plan::ExecutionPlan
//! [`Runtime`]: wasmos_runtime_api::Runtime
//! [`ComponentSource`]: wasmos_runtime_api::ComponentSource

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod channel;
pub mod drive;
pub mod prepare;

pub use channel::{Channel, ChannelKey};
pub use drive::{
    drive_node, drive_to_completion, ChannelBuffers, CompletionReport, DriveError, NodeBuffers,
    NodeStepReport,
};
pub use prepare::{prepare, prepare_with_mock, PrepareError, PreparedPipeline};
