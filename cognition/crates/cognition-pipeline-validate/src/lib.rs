//! Pipeline-plan validator glue.
//!
//! Given a [`cognition_typed_plan::TypedPlan`], walks every
//! binding through the compatibility engine and returns a
//! [`ValidationReport`] carrying:
//!
//! - Every binding diagnostic (Direct → none; Adaptable →
//!   warning with adapter suggestions; Incompatible → error
//!   with reasons), produced via the diagnostics crate.
//! - Component-registry cross-checks per component (does a
//!   registered component export the WIT interface the plan
//!   references?).
//!
//! This is the surface a pipeline CLI verb (`cognition pipeline
//! validate`), a VelaFlow live-check overlay, or a CI validator
//! plugs into.  Manifest parsing (TOML → TypedPlan) lives above
//! this layer in `cognition-pipeline-manifest`.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod inspect;
pub mod report;
pub mod validator;

pub use inspect::{
    shape_summary, sink_nodes, source_nodes, stateful_nodes, unused_capabilities, ShapeSummary,
};
pub use report::ValidationReport;
pub use validator::validate_typed_plan;
