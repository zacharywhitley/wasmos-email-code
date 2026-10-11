//! Component-source resolver.
//!
//! Bridges the cognition-side ExecutionPlan (which references
//! components by string id) into the wasmos-side ComponentSource
//! set that `cognition-pipeline-runtime::prepare` consumes.
//!
//! A caller supplies:
//!
//! 1. A [`SourceStore`] impl — how component ids map to bytes.
//!    [`LocalCacheStore`] reads from a directory of `.wasm`
//!    files named by component id or digest.
//! 2. An [`ExecutionPlan`] — the plan whose nodes need source.
//! 3. Optionally, a [`cognition_component_registry::ComponentRegistry`]
//!    for digest verification against the pinned descriptors.
//!
//! [`resolve_plan`] returns the
//! `HashMap<node_id, ComponentSource>` shape `prepare` expects.
//!
//! [`ExecutionPlan`]: cognition_pipeline_plan::ExecutionPlan

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod local_cache;
pub mod resolver;
pub mod store;

pub use local_cache::LocalCacheStore;
pub use resolver::{resolve_plan, ResolverError};
pub use store::SourceStore;
