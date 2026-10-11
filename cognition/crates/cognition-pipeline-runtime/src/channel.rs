//! Per-edge channel abstraction.
//!
//! Every [`ResolvedChannel`] in the plan gets a Rust-side
//! Channel that holds the pipeline runtime's sample buffer.
//! For a Value-mode edge the channel is a one-slot mailbox; a
//! Stream-mode edge with an explicit QueueConfig honors the
//! declared capacity + policy.  For this initial slice the
//! Channel is a placeholder that carries the mode + capacity;
//! the actual buffer implementation lands with sample-driving.
//!
//! [`ResolvedChannel`]: cognition_pipeline_plan::ResolvedChannel

use cognition_pipeline_types::{EdgeMode, QueueConfig, QueuePolicy};

/// A key uniquely identifying one channel — the (producer,
/// consumer) index pair from the source ExecutionPlan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChannelKey {
    /// Producer's index in ExecutionPlan.nodes.
    pub producer: usize,
    /// Consumer's index in ExecutionPlan.nodes.
    pub consumer: usize,
}

/// One prepared channel.  The `capacity` + `policy` fields
/// carry the effective values (defaults filled in for edges
/// without an explicit QueueConfig).
#[derive(Debug, Clone)]
pub struct Channel {
    /// Which nodes this channel connects.
    pub key: ChannelKey,
    /// Edge mode from the source plan.
    pub mode: EdgeMode,
    /// Effective queue depth.  `1` for Value-mode edges +
    /// stream-mode edges without an explicit config.
    pub capacity: u32,
    /// Effective queue policy.  [`QueuePolicy::Backpressure`]
    /// for edges without an explicit config.
    pub policy: QueuePolicy,
}

impl Channel {
    /// Build a Channel from a ResolvedChannel — fills in
    /// default queue config for edges that didn't declare one.
    pub fn from_resolved(
        producer: usize,
        consumer: usize,
        mode: EdgeMode,
        queue: Option<QueueConfig>,
    ) -> Self {
        let (capacity, policy) = match queue {
            Some(q) => (q.capacity, q.policy),
            // Every mode without an explicit queue config
            // falls back to the spec §25 default: capacity 1,
            // backpressure.  Non-exhaustive match handles
            // future EdgeMode variants uniformly.
            None => (1, QueuePolicy::Backpressure),
        };
        Self {
            key: ChannelKey { producer, consumer },
            mode,
            capacity,
            policy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_edge_with_no_queue_defaults_to_capacity_1_backpressure() {
        let ch = Channel::from_resolved(0, 1, EdgeMode::Value, None);
        assert_eq!(ch.capacity, 1);
        assert_eq!(ch.policy, QueuePolicy::Backpressure);
    }

    #[test]
    fn stream_edge_with_explicit_queue_honors_config() {
        let cfg = QueueConfig {
            capacity: 4,
            policy: QueuePolicy::LatestOnly,
        };
        let ch = Channel::from_resolved(0, 1, EdgeMode::Stream, Some(cfg));
        assert_eq!(ch.capacity, 4);
        assert_eq!(ch.policy, QueuePolicy::LatestOnly);
    }

    #[test]
    fn key_carries_producer_and_consumer() {
        let ch = Channel::from_resolved(3, 5, EdgeMode::Value, None);
        assert_eq!(ch.key, ChannelKey { producer: 3, consumer: 5 });
    }
}
