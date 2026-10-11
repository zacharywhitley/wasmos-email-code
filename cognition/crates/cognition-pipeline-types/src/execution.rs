//! §26/§27 execution hints — the "prefer / affinity / colocate"
//! metadata a graph author attaches to a node so the scheduler
//! can make optimization decisions without changing semantics.
//!
//! Hints are advisory: a graph that parses without hints runs
//! identically to one with them — the semantics come from
//! §22 execution mode + §21 lifecycle + §11 compatibility.
//! Hints only affect ordering + placement.

use core::fmt;

/// Execution-hint metadata attached to a node.
///
/// Semantically null: two graphs identical except for hints
/// produce identical results.  Runtimes may honor them or
/// ignore them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum ExecutionHint {
    /// No hint — the runtime picks freely.  Default.
    None,
    /// Prefer CPU execution for this node.
    PreferCpu,
    /// Prefer GPU execution for this node (WebGPU / CUDA /
    /// Metal — runtime-dependent).
    PreferGpu,
    /// Run this node on the same device as another node by id.
    /// Useful when two nodes share a resource handle and
    /// crossing devices would incur transfer cost.
    Affinity {
        /// The node id whose device this node should follow.
        follows: String,
    },
    /// Colocate this node with every other node carrying the
    /// same group tag.  The scheduler tries to place them in
    /// the same worker / process / device so they can share
    /// caches + memory maps.
    Colocate {
        /// Group identifier — any node with the same string
        /// value forms a colocation set.
        group: String,
    },
}

impl Default for ExecutionHint {
    fn default() -> Self {
        ExecutionHint::None
    }
}

impl fmt::Display for ExecutionHint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecutionHint::None => f.write_str("none"),
            ExecutionHint::PreferCpu => f.write_str("prefer-cpu"),
            ExecutionHint::PreferGpu => f.write_str("prefer-gpu"),
            ExecutionHint::Affinity { follows } => write!(f, "affinity:{follows}"),
            ExecutionHint::Colocate { group } => write!(f, "colocate:{group}"),
        }
    }
}

impl ExecutionHint {
    /// The colocation group when this hint is
    /// [`Colocate`](Self::Colocate); `None` otherwise.  Used by
    /// `hint_aware_ordering` in cognition-pipeline-plan to
    /// group co-locatable nodes together in the schedule.
    pub fn colocate_group(&self) -> Option<&str> {
        if let ExecutionHint::Colocate { group } = self {
            Some(group.as_str())
        } else {
            None
        }
    }

    /// The follow-target when this hint is
    /// [`Affinity`](Self::Affinity); `None` otherwise.
    pub fn affinity_target(&self) -> Option<&str> {
        if let ExecutionHint::Affinity { follows } = self {
            Some(follows.as_str())
        } else {
            None
        }
    }

    /// Does this hint suggest CPU execution?
    pub fn prefers_cpu(&self) -> bool {
        matches!(self, ExecutionHint::PreferCpu)
    }

    /// Does this hint suggest GPU execution?
    pub fn prefers_gpu(&self) -> bool {
        matches!(self, ExecutionHint::PreferGpu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_none() {
        assert_eq!(ExecutionHint::default(), ExecutionHint::None);
    }

    #[test]
    fn display_shapes() {
        assert_eq!(format!("{}", ExecutionHint::None), "none");
        assert_eq!(format!("{}", ExecutionHint::PreferCpu), "prefer-cpu");
        assert_eq!(format!("{}", ExecutionHint::PreferGpu), "prefer-gpu");
        assert_eq!(
            format!(
                "{}",
                ExecutionHint::Affinity { follows: "encoder".into() }
            ),
            "affinity:encoder",
        );
        assert_eq!(
            format!("{}", ExecutionHint::Colocate { group: "hot".into() }),
            "colocate:hot",
        );
    }

    #[test]
    fn colocate_group_extracts_id() {
        let h = ExecutionHint::Colocate { group: "gpu-pool".into() };
        assert_eq!(h.colocate_group(), Some("gpu-pool"));
        assert!(ExecutionHint::None.colocate_group().is_none());
    }

    #[test]
    fn affinity_target_extracts_follow_id() {
        let h = ExecutionHint::Affinity { follows: "encoder".into() };
        assert_eq!(h.affinity_target(), Some("encoder"));
        assert!(ExecutionHint::PreferCpu.affinity_target().is_none());
    }

    #[test]
    fn prefers_cpu_and_gpu_are_mutually_exclusive() {
        assert!(ExecutionHint::PreferCpu.prefers_cpu());
        assert!(!ExecutionHint::PreferCpu.prefers_gpu());
        assert!(ExecutionHint::PreferGpu.prefers_gpu());
        assert!(!ExecutionHint::PreferGpu.prefers_cpu());
        assert!(!ExecutionHint::None.prefers_cpu());
        assert!(!ExecutionHint::None.prefers_gpu());
    }
}
