//! [`prepare`] — turn an ExecutionPlan into a runnable
//! [`PreparedPipeline`].
//!
//! The prepare step:
//!
//! 1. Iterates every ResolvedNode in the plan.
//! 2. Looks up its ComponentSource in the caller-supplied
//!    source map (keyed by node id).
//! 3. Calls `runtime.compile_component()` to produce a
//!    CompiledComponent.
//! 4. Calls `runtime.instantiate()` under a fresh
//!    ExecutionContext to produce an Instance.
//! 5. Builds a Channel per ResolvedChannel with the effective
//!    queue config.
//!
//! Sample-driving is a follow-on: [`PreparedPipeline`] holds
//! the instances + channels; a downstream slice adds a
//! `drive_step()` invocation that pulls from input channels,
//! calls the export, pushes to output channels.

use crate::channel::Channel;
use cognition_pipeline_plan::ExecutionPlan;
use std::collections::HashMap;
use std::sync::Arc;
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, ExecutionContext, Instance, Runtime,
};

/// Failure modes for the prepare step.
#[derive(Debug)]
#[non_exhaustive]
pub enum PrepareError {
    /// A ResolvedNode names a component that isn't in the
    /// caller-supplied source map.
    MissingSource {
        /// Node id whose source is missing.
        node_id: String,
    },
    /// wasmos runtime rejected the component compile.
    CompileFailed {
        /// Node id.
        node_id: String,
        /// The underlying runtime error string.
        message: String,
    },
    /// wasmos runtime rejected the instantiation.
    InstantiateFailed {
        /// Node id.
        node_id: String,
        /// The underlying runtime error string.
        message: String,
    },
}

impl core::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PrepareError::MissingSource { node_id } => write!(
                f,
                "node `{node_id}` has no ComponentSource in the source map",
            ),
            PrepareError::CompileFailed { node_id, message } => write!(
                f,
                "compile of node `{node_id}` failed: {message}",
            ),
            PrepareError::InstantiateFailed { node_id, message } => write!(
                f,
                "instantiate of node `{node_id}` failed: {message}",
            ),
        }
    }
}

impl std::error::Error for PrepareError {}

/// One prepared pipeline — every node compiled + instantiated
/// via the wasmos runtime, every channel primed.
#[derive(Debug)]
pub struct PreparedPipeline {
    /// Per-node Instance handles, in the ExecutionPlan's
    /// topological order.  Index matches `plan.nodes[i]`.
    pub instances: Vec<Instance>,
    /// Per-edge Channel handles, in the ExecutionPlan's
    /// insertion order.  Index matches `plan.channels[i]`.
    pub channels: Vec<Channel>,
}

impl PreparedPipeline {
    /// How many instances the pipeline holds.
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// How many channels the pipeline holds.
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }
}

/// Prepare an ExecutionPlan against a wasmos Runtime.
///
/// `sources` maps each node's `id` to its ComponentSource
/// (Bytes / Path / Precompiled).  Missing entries surface as
/// [`PrepareError::MissingSource`].
///
/// `context_factory` produces a fresh
/// [`wasmos_runtime_api::ExecutionContext`] per node —
/// wasmos's instantiate consumes the context by value, so
/// each node needs its own.  Callers wanting a uniform
/// context per node write a factory that returns
/// `ExecutionContext::default()` (or with the same WASI +
/// host-import registrations).
pub async fn prepare<R, F>(
    runtime: &Arc<R>,
    plan: &ExecutionPlan,
    sources: &HashMap<String, ComponentSource>,
    mut context_factory: F,
) -> Result<PreparedPipeline, PrepareError>
where
    R: Runtime + ?Sized,
    F: FnMut(&str) -> ExecutionContext,
{
    let mut instances = Vec::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        let source = sources
            .get(&node.id)
            .ok_or_else(|| PrepareError::MissingSource {
                node_id: node.id.clone(),
            })?;
        let compiled = runtime
            .compile_component(source.clone(), CompileOptions::default())
            .await
            .map_err(|e| PrepareError::CompileFailed {
                node_id: node.id.clone(),
                message: e.to_string(),
            })?;
        let context = context_factory(&node.id);
        let instance = runtime
            .instantiate(&compiled, context)
            .await
            .map_err(|e| PrepareError::InstantiateFailed {
                node_id: node.id.clone(),
                message: e.to_string(),
            })?;
        instances.push(instance);
    }

    let channels: Vec<Channel> = plan
        .channels
        .iter()
        .map(|ch| Channel::from_resolved(ch.producer, ch.consumer, ch.mode, ch.queue))
        .collect();

    Ok(PreparedPipeline { instances, channels })
}

/// Convenience wrapper for tests: builds Channels from the plan
/// without touching a real wasmos runtime.  Verifies the
/// channel-wiring logic against synthetic ExecutionPlans.
///
/// The returned PreparedPipeline has an empty `instances` vec —
/// no runtime calls happen.
pub fn prepare_with_mock(plan: &ExecutionPlan) -> PreparedPipeline {
    let channels: Vec<Channel> = plan
        .channels
        .iter()
        .map(|ch| Channel::from_resolved(ch.producer, ch.consumer, ch.mode, ch.queue))
        .collect();
    PreparedPipeline {
        instances: Vec::new(),
        channels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_pipeline_plan::to_execution_plan_from_typed_plan;
    use cognition_pipeline_types::{EdgeMode, QueueConfig, QueuePolicy, TypeTag};
    use cognition_typed_plan::{BindingRef, TypedPlan};
    use wasmos_compose::plan::{
        ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, PlanV1, Policy,
        ResourceLimits,
    };

    fn make_plan() -> ExecutionPlan {
        let plan = PlanV1 {
            version: "1".into(),
            root: "a".into(),
            components: vec![
                ComponentSpec {
                    id: "a".into(),
                    digest: Vec::new(),
                    source: Some("cognition:decode".into()),
                },
                ComponentSpec {
                    id: "b".into(),
                    digest: Vec::new(),
                    source: Some("cognition:sink".into()),
                },
            ],
            bindings: vec![ImportBinding {
                consumer_id: Some("b".into()),
                import_name: "in".into(),
                provider_id: "a".into(),
                export_name: "out".into(),
                rename: None,
            }],
            secrets: Vec::new(),
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: Vec::new(),
                tenant: None,
                limits: ResourceLimits {
                    cpu_ms: None,
                    memory_bytes: None,
                    io_ops: None,
                },
            },
            linkage: LinkageMode::Static,
            explicit_exports: Vec::new(),
        };
        let mut tp = TypedPlan::from_plan(plan);
        let br = BindingRef::from_binding(&tp.plan.bindings[0]);
        tp = tp
            .with_type(br.clone(), TypeTag::new("t", "types", "x"))
            .with_mode(br.clone(), EdgeMode::Stream)
            .with_queue(
                br,
                QueueConfig {
                    capacity: 4,
                    policy: QueuePolicy::LatestOnly,
                },
            );
        to_execution_plan_from_typed_plan(&tp).unwrap()
    }

    #[test]
    fn mock_prepare_produces_channels_but_no_instances() {
        let plan = make_plan();
        let prepared = prepare_with_mock(&plan);
        assert_eq!(prepared.instance_count(), 0);
        assert_eq!(prepared.channel_count(), 1);
    }

    #[test]
    fn channels_carry_declared_queue_config() {
        let plan = make_plan();
        let prepared = prepare_with_mock(&plan);
        let ch = &prepared.channels[0];
        assert_eq!(ch.capacity, 4);
        assert_eq!(ch.policy, QueuePolicy::LatestOnly);
    }

    #[test]
    fn channels_wire_producer_to_consumer_by_index() {
        let plan = make_plan();
        let prepared = prepare_with_mock(&plan);
        assert_eq!(prepared.channels[0].key.producer, 0);
        assert_eq!(prepared.channels[0].key.consumer, 1);
    }

    #[test]
    fn error_display_carries_node_id() {
        let e = PrepareError::MissingSource {
            node_id: "camera".into(),
        };
        assert!(format!("{e}").contains("camera"));
    }
}

