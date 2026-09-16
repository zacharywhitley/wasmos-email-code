//! FC-0032 §26 `Provenance` — where a Grant came from.
//!
//! Every Grant MUST identify where it came from — the answer to
//! *"why can Claude Code create this pull request?"* is a chain
//! terminating at a rooted origin (TegmentumIAM policy, machine
//! root, human approval).

use serde::{Deserialize, Serialize};

/// The origin category of the topmost step in a Provenance
/// chain. Kept coarse so an audit tool can group across many
/// grants without cracking the individual `origin_id` shapes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ProvenanceOrigin {
    /// Rooted at a durable TegmentumIAM organizational policy.
    /// `policy_id` names the specific IAM policy.
    IamPolicy {
        /// Opaque policy identifier at the IAM layer.
        policy_id: String,
    },
    /// Rooted at a WasmOS machine's root authority — the
    /// provisioning-time bootstrap authority (FC-0032 §50).
    MachineRoot {
        /// The machine id.
        machine_id: String,
    },
    /// Rooted at a specific human approval (FC-0032 §21).
    HumanApproval {
        /// The FC-0029 request id that carried the approval.
        request_id: String,
    },
    /// Rooted at another grant — used for re-delegation chains.
    /// `grant_id` is the parent grant's content-addressed id.
    Delegation {
        /// The parent grant's id (hex).
        grant_id: String,
    },
    /// Fallback for imports from an external system whose
    /// provenance shape doesn't fit the above (e.g. a
    /// pre-existing SPIFFE-issued grant). Human-readable text
    /// only; NOT a substitute for one of the above when a
    /// better fit exists.
    External {
        /// Free-form origin description.
        description: String,
    },
}

/// One step in a Provenance chain. Chains are stored
/// leaf-first — position 0 is the immediate cause of THIS grant;
/// the last position is the ultimate origin.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProvenanceStep {
    /// Which layer contributed this step.
    pub origin: ProvenanceOrigin,
    /// Wall-clock (POSIX seconds) at which this step was
    /// recorded.
    pub at: i64,
    /// Optional free-form label — e.g. `"tenant admin
    /// delegation"` or `"approval FC-8912"`. Never load-bearing;
    /// documentation only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// A complete Provenance chain. The `steps` vector is ordered
/// leaf-first (the immediate cause is index 0). Every Grant MUST
/// carry at least one step — a Grant with an empty chain is a
/// schema violation and MUST be rejected before it lands in an
/// AuthoritySet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// The chain, leaf-first.
    pub steps: Vec<ProvenanceStep>,
}

impl Provenance {
    /// Convenience — a single-step provenance whose origin is
    /// `origin`.
    pub fn single(origin: ProvenanceOrigin, at: i64) -> Self {
        Self {
            steps: vec![ProvenanceStep {
                origin,
                at,
                label: None,
            }],
        }
    }

    /// Structural validity — chain MUST have at least one step.
    pub fn validate(&self) -> Result<(), ProvenanceError> {
        if self.steps.is_empty() {
            return Err(ProvenanceError::EmptyChain);
        }
        Ok(())
    }

    /// The ultimate root of this chain (last step). `None` on
    /// an invalid empty chain — callers should typically
    /// [`Provenance::validate`] first.
    pub fn root(&self) -> Option<&ProvenanceStep> {
        self.steps.last()
    }

    /// The immediate cause (first step).
    pub fn immediate(&self) -> Option<&ProvenanceStep> {
        self.steps.first()
    }

    /// Append a step at the ROOT position (the chain remains
    /// leaf-first). Used at re-delegation time when a new grant
    /// records "this was caused by grant X, which was caused by
    /// … ".
    pub fn extend_at_root(&mut self, step: ProvenanceStep) {
        self.steps.push(step);
    }
}

/// Errors produced by [`Provenance::validate`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProvenanceError {
    /// Empty chain. Every Grant needs at least one step.
    #[error("provenance chain is empty (every grant needs a rooted origin)")]
    EmptyChain,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_step_provenance_reports_root_and_immediate() {
        let p = Provenance::single(
            ProvenanceOrigin::HumanApproval {
                request_id: "FC-42".into(),
            },
            1_800_000_000,
        );
        p.validate().unwrap();
        assert_eq!(p.root(), p.immediate());
    }

    #[test]
    fn empty_chain_is_rejected() {
        let p = Provenance { steps: Vec::new() };
        assert_eq!(p.validate(), Err(ProvenanceError::EmptyChain));
    }

    #[test]
    fn extend_at_root_grows_the_tail() {
        let mut p = Provenance::single(
            ProvenanceOrigin::Delegation {
                grant_id: "child".into(),
            },
            0,
        );
        p.extend_at_root(ProvenanceStep {
            origin: ProvenanceOrigin::MachineRoot {
                machine_id: "m1".into(),
            },
            at: 0,
            label: Some("machine".into()),
        });
        assert_eq!(p.steps.len(), 2);
        // root() is now the machine step (last position).
        match &p.root().unwrap().origin {
            ProvenanceOrigin::MachineRoot { machine_id } => {
                assert_eq!(machine_id, "m1");
            }
            other => panic!("expected MachineRoot, got {other:?}"),
        }
    }
}
