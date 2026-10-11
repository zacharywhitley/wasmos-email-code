//! Sample-driving loop.
//!
//! Given a [`PreparedPipeline`] + a per-node export-name map,
//! [`drive_step`] pulls one sample-worth of input from every
//! source node's outbound channel, calls each node's export
//! via `wasmos_runtime_api::Instance::call_export`, and pushes
//! outputs to downstream channels.
//!
//! Concurrency shape: samples flow through a tokio mpsc-backed
//! [`ChannelBuffers`] built from the PreparedPipeline's
//! Channels.  A `drive_step` is one topological pass — enough
//! to unblock a Value-mode pipeline end-to-end.  Continuous
//! stream-mode driving lives in [`drive_to_completion`] which
//! loops until every source is drained.
//!
//! This slice is deliberately synchronous per-node (no
//! parallelism across independent branches yet) — parallel
//! dispatch lands with the §26 scheduler.

use crate::prepare::PreparedPipeline;
use cognition_pipeline_plan::ExecutionPlan;
use std::collections::HashMap;
use tokio::sync::mpsc;
use wasmos_runtime_api::Value;

/// Per-edge buffer between two Instances.  A one-slot Value-
/// mode edge is capacity-1; stream-mode with an explicit
/// QueueConfig honors the declared capacity.
pub struct ChannelBuffers {
    /// `channel_index` → (sender, receiver) pair.  Producer's
    /// output pushes onto sender; consumer's next-step pull
    /// pops from receiver.  Both halves are `Option<..>` so
    /// the driver can `take()` them per-node.
    slots: Vec<(Option<mpsc::Sender<Vec<Value>>>, Option<mpsc::Receiver<Vec<Value>>>)>,
}

impl ChannelBuffers {
    /// Build a fresh set of buffers from a PreparedPipeline.
    /// Each Channel becomes one tokio mpsc pair with capacity
    /// matching the channel's declared depth.
    pub fn from_prepared(prepared: &PreparedPipeline) -> Self {
        let slots = prepared
            .channels
            .iter()
            .map(|ch| {
                let (tx, rx) = mpsc::channel(ch.capacity as usize);
                (Some(tx), Some(rx))
            })
            .collect();
        Self { slots }
    }

    /// Take the sender half for `channel_index`.  Called once
    /// per channel — subsequent calls return `None`.
    pub fn take_sender(&mut self, channel_index: usize) -> Option<mpsc::Sender<Vec<Value>>> {
        self.slots.get_mut(channel_index).and_then(|(tx, _)| tx.take())
    }

    /// Take the receiver half for `channel_index`.  Called
    /// once per channel — subsequent calls return `None`.
    pub fn take_receiver(&mut self, channel_index: usize) -> Option<mpsc::Receiver<Vec<Value>>> {
        self.slots.get_mut(channel_index).and_then(|(_, rx)| rx.take())
    }

    /// How many channels this buffer set carries.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Is the buffer set empty?
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// Failure modes for sample driving.
#[derive(Debug)]
#[non_exhaustive]
pub enum DriveError {
    /// Node index doesn't map to an Instance in the
    /// PreparedPipeline.  Shouldn't happen unless the plan +
    /// prepared pipeline are out of sync.
    MissingInstance {
        /// Which node index.
        node_index: usize,
    },
    /// The export-name map doesn't have an entry for this
    /// node id.
    MissingExport {
        /// Which node id.
        node_id: String,
    },
    /// Instance::call_export returned an error.
    ExportFailed {
        /// Which node id.
        node_id: String,
        /// The wasmos runtime error string.
        message: String,
    },
    /// A source channel was closed unexpectedly during
    /// driving.
    ChannelClosed {
        /// Which channel index.
        channel_index: usize,
    },
}

impl core::fmt::Display for DriveError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DriveError::MissingInstance { node_index } => write!(
                f,
                "no Instance for node index {node_index} — prepared pipeline out of sync",
            ),
            DriveError::MissingExport { node_id } => write!(
                f,
                "no export-name mapping for node `{node_id}`",
            ),
            DriveError::ExportFailed { node_id, message } => write!(
                f,
                "export invocation on node `{node_id}` failed: {message}",
            ),
            DriveError::ChannelClosed { channel_index } => write!(
                f,
                "channel {channel_index} closed unexpectedly during drive",
            ),
        }
    }
}

impl std::error::Error for DriveError {}

/// Result of one [`drive_step`] invocation on one node.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeStepReport {
    /// Which node ran.
    pub node_id: String,
    /// Wasm export invoked on this node.
    pub export_name: String,
    /// Number of inputs pulled from incoming channels.
    pub inputs_consumed: usize,
    /// Number of outputs pushed onto outgoing channels.
    pub outputs_pushed: usize,
}

/// Drive one sample through a single node's invocation.
///
/// Pulls one sample from each of the node's input channels (or
/// uses an empty Vec<Value> when the node has no incoming
/// channels), calls its export, pushes the result onto every
/// outgoing channel.
///
/// The `initial_args` closure supplies args for source nodes
/// (no incoming channels) — typically returns whatever the
/// driver has queued for the source.
pub async fn drive_node<F>(
    plan: &ExecutionPlan,
    prepared: &mut PreparedPipeline,
    buffers: &mut NodeBuffers,
    node_index: usize,
    export_name: &str,
    initial_args: F,
) -> Result<NodeStepReport, DriveError>
where
    F: FnOnce() -> Vec<Value>,
{
    let instance = prepared
        .instances
        .get_mut(node_index)
        .ok_or(DriveError::MissingInstance { node_index })?;
    let node = &plan.nodes[node_index];

    // Gather inputs.  Convention for this initial slice: every
    // input channel contributes ONE Value onto the export
    // argument list, in the order the channels appear on the
    // node.  A follow-on slice replaces this with a formal
    // WIT-typed arg-list decoder.
    let mut args: Vec<Value> = Vec::new();
    let mut inputs_consumed = 0;
    if node.input_channels.is_empty() {
        args = initial_args();
    } else {
        for &ch_idx in &node.input_channels {
            let sample = buffers
                .recv(ch_idx)
                .await
                .ok_or(DriveError::ChannelClosed { channel_index: ch_idx })?;
            for v in sample {
                args.push(v);
            }
            inputs_consumed += 1;
        }
    }

    // Invoke the export.
    let outputs = instance
        .call_export(export_name, &args)
        .await
        .map_err(|e| DriveError::ExportFailed {
            node_id: node.id.clone(),
            message: e.to_string(),
        })?;

    // Push outputs onto every outgoing channel.  Each outgoing
    // channel receives the SAME output tuple — fan-out is
    // per-edge, not per-value.  A follow-on slice adds a
    // per-edge output-selector when nodes have multiple
    // distinct output ports.
    let outputs_pushed = node.output_channels.len();
    for &ch_idx in &node.output_channels {
        if buffers.send(ch_idx, outputs.clone()).await.is_err() {
            return Err(DriveError::ChannelClosed { channel_index: ch_idx });
        }
    }

    Ok(NodeStepReport {
        node_id: node.id.clone(),
        export_name: export_name.to_string(),
        inputs_consumed,
        outputs_pushed,
    })
}

/// Bidirectional per-channel handles the driver holds during
/// drive_node calls.  Wraps the sender + receiver halves
/// [`ChannelBuffers`] hands out.
pub struct NodeBuffers {
    /// Per-channel sender halves.
    pub senders: HashMap<usize, mpsc::Sender<Vec<Value>>>,
    /// Per-channel receiver halves.
    pub receivers: HashMap<usize, mpsc::Receiver<Vec<Value>>>,
}

impl NodeBuffers {
    /// Move every sender + receiver out of the ChannelBuffers
    /// into a driver-friendly bidirectional handle set.
    pub fn from_channel_buffers(buffers: &mut ChannelBuffers) -> Self {
        let mut senders = HashMap::new();
        let mut receivers = HashMap::new();
        for i in 0..buffers.len() {
            if let Some(tx) = buffers.take_sender(i) {
                senders.insert(i, tx);
            }
            if let Some(rx) = buffers.take_receiver(i) {
                receivers.insert(i, rx);
            }
        }
        Self { senders, receivers }
    }

    async fn recv(&mut self, ch_idx: usize) -> Option<Vec<Value>> {
        self.receivers.get_mut(&ch_idx)?.recv().await
    }

    async fn send(&self, ch_idx: usize, values: Vec<Value>) -> Result<(), ()> {
        match self.senders.get(&ch_idx) {
            Some(tx) => tx.send(values).await.map_err(|_| ()),
            None => Err(()),
        }
    }
}

/// Result of a full [`drive_to_completion`] run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompletionReport {
    /// Per-invocation [`NodeStepReport`]s in the order they were
    /// executed.
    pub steps: Vec<NodeStepReport>,
    /// Rounds executed.  One round = one topo-order pass over
    /// every node.  Useful for callers that want to spot loops
    /// / early terminations.
    pub rounds: usize,
}

/// Drive a whole [`ExecutionPlan`] to completion.
///
/// This is the §26 scheduler entry point on top of
/// [`drive_node`].  Rounds proceed in topological order; each
/// round:
///
/// 1. For every source node (no input channels), calls
///    `source_supplier(node_id)` — if it returns `Some(args)`,
///    drives the node with those args.  When every source
///    returns `None` on a full round, the driver stops feeding
///    the graph.
/// 2. For every non-source node, if the node's *first* input
///    channel has a value waiting, drives that node.  Non-source
///    nodes with no incoming sample sit out the round.
///
/// The loop stops when a whole round completes with zero progress
/// AND every source has been retired.  Returns a
/// [`CompletionReport`] listing every step in execution order.
///
/// This slice deliberately keeps concurrency single-threaded and
/// per-node — parallel dispatch across independent branches
/// lands with the §26 scheduler's follow-on.
pub async fn drive_to_completion<F>(
    plan: &ExecutionPlan,
    prepared: &mut PreparedPipeline,
    buffers: &mut NodeBuffers,
    export_names: &HashMap<String, String>,
    mut source_supplier: F,
) -> Result<CompletionReport, DriveError>
where
    F: FnMut(&str) -> Option<Vec<Value>>,
{
    let mut steps = Vec::new();
    let mut rounds = 0usize;
    let mut retired_sources: std::collections::HashSet<String> = Default::default();

    loop {
        let mut progressed = false;
        rounds += 1;

        for (node_index, node) in plan.nodes.iter().enumerate() {
            let export = export_names.get(&node.id).ok_or_else(|| DriveError::MissingExport {
                node_id: node.id.clone(),
            })?;

            if node.input_channels.is_empty() {
                if retired_sources.contains(&node.id) {
                    continue;
                }
                let Some(args) = source_supplier(&node.id) else {
                    retired_sources.insert(node.id.clone());
                    continue;
                };
                let report =
                    drive_node(plan, prepared, buffers, node_index, export, || args).await?;
                steps.push(report);
                progressed = true;
            } else {
                // Non-source: only drive when the first input
                // channel actually has something buffered.  This
                // is the fair-share scheduling invariant that
                // keeps the driver from awaiting an empty
                // channel indefinitely.
                let first = node.input_channels[0];
                let ready = buffers
                    .receivers
                    .get(&first)
                    .map(|rx| !rx.is_empty())
                    .unwrap_or(false);
                if !ready {
                    continue;
                }
                let report = drive_node(plan, prepared, buffers, node_index, export, Vec::new).await?;
                steps.push(report);
                progressed = true;
            }
        }

        // Every source retired AND no non-source made progress →
        // the pipeline is done.
        let sources_done = plan
            .nodes
            .iter()
            .filter(|n| n.input_channels.is_empty())
            .all(|n| retired_sources.contains(&n.id));
        if sources_done && !progressed {
            break;
        }
    }

    Ok(CompletionReport { steps, rounds })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prepare::prepare_with_mock;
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
                    capacity: 2,
                    policy: QueuePolicy::Backpressure,
                },
            );
        to_execution_plan_from_typed_plan(&tp).unwrap()
    }

    #[test]
    fn channel_buffers_pair_len_matches_plan_channels() {
        let plan = make_plan();
        let prepared = prepare_with_mock(&plan);
        let buffers = ChannelBuffers::from_prepared(&prepared);
        assert_eq!(buffers.len(), 1);
    }

    #[test]
    fn take_sender_is_idempotent() {
        let plan = make_plan();
        let prepared = prepare_with_mock(&plan);
        let mut buffers = ChannelBuffers::from_prepared(&prepared);
        assert!(buffers.take_sender(0).is_some());
        assert!(buffers.take_sender(0).is_none());
    }

    #[tokio::test]
    async fn node_buffers_thread_send_and_recv() {
        let plan = make_plan();
        let prepared = prepare_with_mock(&plan);
        let mut buffers = ChannelBuffers::from_prepared(&prepared);
        let mut node_buffers = NodeBuffers::from_channel_buffers(&mut buffers);
        node_buffers
            .send(0, vec![Value::U32(42)])
            .await
            .expect("send");
        let received = node_buffers.recv(0).await.expect("recv");
        assert_eq!(received, vec![Value::U32(42)]);
    }

    #[test]
    fn drive_error_display_carries_context() {
        let e = DriveError::ExportFailed {
            node_id: "detector".into(),
            message: "trap: unreachable".into(),
        };
        let s = format!("{e}");
        assert!(s.contains("detector"));
        assert!(s.contains("trap: unreachable"));
    }

    #[test]
    fn node_step_report_captures_input_output_counts() {
        let report = NodeStepReport {
            node_id: "n1".into(),
            export_name: "run".into(),
            inputs_consumed: 2,
            outputs_pushed: 3,
        };
        assert_eq!(report.inputs_consumed, 2);
        assert_eq!(report.outputs_pushed, 3);
    }

    #[tokio::test]
    async fn drive_to_completion_missing_export_surfaces_missing_export_error() {
        // Missing-export path — no Instance needed because the
        // driver rejects before touching prepared.instances.
        let plan = make_plan();
        let prepared = &mut prepare_with_mock(&plan);
        let mut buffers = ChannelBuffers::from_prepared(prepared);
        let mut node_buffers = NodeBuffers::from_channel_buffers(&mut buffers);
        let export_names: HashMap<String, String> = HashMap::new();
        let result = drive_to_completion(
            &plan,
            prepared,
            &mut node_buffers,
            &export_names,
            |_id| None,
        )
        .await;
        match result {
            Err(DriveError::MissingExport { node_id }) => {
                // Either node's export could be missing; both are valid.
                assert!(node_id == "a" || node_id == "b");
            }
            other => panic!("expected MissingExport, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn drive_to_completion_empty_supplier_terminates_immediately() {
        // Two-node plan (source `a` → sink `b`); source_supplier
        // always returns None so `a` retires without invocation
        // and `b` sits out every round with no input.  The
        // pipeline stops after one round with no steps.
        let plan = make_plan();
        let prepared = &mut prepare_with_mock(&plan);
        let mut buffers = ChannelBuffers::from_prepared(prepared);
        let mut node_buffers = NodeBuffers::from_channel_buffers(&mut buffers);
        let export_names: HashMap<String, String> = [
            ("a".to_string(), "run".to_string()),
            ("b".to_string(), "run".to_string()),
        ]
        .into_iter()
        .collect();
        let report = drive_to_completion(
            &plan,
            prepared,
            &mut node_buffers,
            &export_names,
            |_id| None,
        )
        .await
        .expect("no steps should mean no error");
        assert!(report.steps.is_empty());
        assert!(report.rounds >= 1);
    }
}
