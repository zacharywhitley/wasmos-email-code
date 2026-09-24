//! FC-0032 Phase 6+7 — capability request + human approval.
//!
//! FC-0029 already ships the pending-request infrastructure
//! (`AuthorizationRequestManager`, `RequestSnapshot`,
//! `RequestState`). This crate carries the FC-0032 §18-§24
//! *vocabulary* on top of it:
//!
//! - [`CapabilityRequest`] — the FC-0032 §18 shape a component
//!   supplies (capability + action + resource + constraints +
//!   reason + duration).
//! - [`RequestOutcome`] — the state-machine states FC-0032 §20
//!   lists (Submitted / Evaluating / WaitingForApproval /
//!   Approved / Denied / Granted / Expired / Cancelled /
//!   Failed).
//! - [`from_snapshot`] — projects an
//!   `fc_authz_request::RequestSnapshot` into a
//!   [`RequestOutcome`].
//! - [`ApprovalDelta`] — the immutable authority-delta an
//!   approval authorises, per FC-0032 §2.5 (approval is a
//!   capability transition, not a boolean).
//! - [`verify_approver_authority`] — the §24 check that the
//!   responding principal actually holds authority to approve.

#![deny(missing_docs)]

use serde::{Deserialize, Serialize};

use fc_authz_request::{RequestSnapshot, RequestState};
use security_model_authority::{
    AuthorityDelta, AuthoritySet, GrantId, ResourceSelector,
};
use security_model_core::CapabilityId;
use security_model_iam::PrincipalRef;

// ─── Request shape ─────────────────────────────────────────────

/// FC-0032 §18 capability request. The shape a component hands
/// FortuneCookie when it wants authority it doesn't already
/// possess.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityRequest {
    /// Requesting principal.
    pub requester: PrincipalRef,
    /// The capability being requested.
    pub capability: CapabilityId,
    /// Actions requested on that capability.
    pub actions: Vec<String>,
    /// Resource selector.
    pub resources: ResourceSelector,
    /// Constraints the requester proposes to accept.
    #[serde(default)]
    pub constraints: Vec<security_model_authority::Constraint>,
    /// Human-facing reason string. Surfaces to the human
    /// approver per FC-0032 §21 minimum-presentation contract.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// Duration in seconds. `None` = "no explicit bound"
    /// (policy still applies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<u64>,
}

/// FC-0032 §20 request state — the operator-facing lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RequestOutcome {
    /// The request was accepted but has not yet been evaluated.
    Submitted,
    /// The request is currently being evaluated (resolvers +
    /// verification).
    Evaluating,
    /// Evaluation determined the request needs human approval.
    WaitingForApproval,
    /// A human approved the request but capability derivation
    /// has not yet minted the resulting grant.
    Approved,
    /// The request was terminally denied.
    Denied,
    /// The resulting grant has been minted; the requester may
    /// exercise the capability.
    Granted,
    /// The request's deadline elapsed before terminal
    /// resolution.
    Expired,
    /// The requester cancelled the request.
    Cancelled,
    /// Evaluation errored out (resolver blew up, etc). Terminal.
    Failed,
}

impl RequestOutcome {
    /// True iff the request is in a terminal state.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Approved
                | Self::Denied
                | Self::Granted
                | Self::Expired
                | Self::Cancelled
                | Self::Failed
        )
    }

    /// True iff this outcome allows the caller to exercise the
    /// capability. Only `Granted` grants authority; `Approved`
    /// is one step short.
    pub fn is_grantable(&self) -> bool {
        matches!(self, Self::Granted)
    }
}

/// Project an `fc-authz-request::RequestSnapshot` to the
/// FC-0032 outcome vocabulary.
pub fn from_snapshot(snapshot: &RequestSnapshot) -> RequestOutcome {
    match snapshot.state {
        RequestState::Waiting => {
            // A waiting request with unsatisfied requirements
            // that could be settled by a human approval maps to
            // WaitingForApproval; anything else is Evaluating.
            // The current MVP doesn't distinguish, so we
            // conservatively surface Evaluating (the caller can
            // inspect requirements for the finer distinction).
            RequestOutcome::Evaluating
        }
        RequestState::Allowed => {
            // `Allowed` in the FC-0029 vocabulary means the
            // manager has minted a capability. In FC-0032 that
            // maps to `Granted` (authority may be exercised).
            RequestOutcome::Granted
        }
        RequestState::Denied => RequestOutcome::Denied,
        RequestState::Expired => RequestOutcome::Expired,
        RequestState::Cancelled => RequestOutcome::Cancelled,
    }
}

// ─── Approval delta ────────────────────────────────────────────

/// FC-0032 §2.5 approved delta — the immutable authority-change
/// an approval authorises. Changing any field invalidates the
/// approval (see [`ApprovalDelta::binds_hash`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDelta {
    /// The specific request this approval scopes to.
    pub request_id: String,
    /// The delta itself.
    pub delta: AuthorityDelta,
    /// Wall-clock (POSIX seconds) when the approval expires.
    /// `None` = no explicit expiry (policy caps still apply).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

impl ApprovalDelta {
    /// Content-addressed hash of the approval. Used by the
    /// approval store to prevent replay under a modified
    /// request (FC-0032 §2.5).
    pub fn binds_hash(&self) -> String {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(self).expect("serializable");
        let mut h = Sha256::new();
        h.update(b"security-model-request::ApprovalDelta\0");
        h.update(&bytes);
        hex::encode(h.finalize())
    }
}

/// FC-0032 §24 approver-authorization check.
///
/// The responding principal is authenticated (that's IAM's job);
/// this function asks the *authority* question: does `approver`
/// hold enough authority to authorise the delta?
///
/// The check is minimal — it requires the approver's active
/// [`AuthoritySet`] to already cover every grant the delta
/// *adds*. If the approver could not grant this authority
/// directly, they cannot approve someone else acquiring it.
/// This is a *necessary* condition — a real deployment layers
/// role checks / delegation-depth rules on top.
pub fn verify_approver_authority(
    approver_authority: &AuthoritySet,
    approval: &ApprovalDelta,
) -> Result<(), ApproverError> {
    for added in &approval.delta.added {
        if approver_authority.get(&added.id).is_none() {
            return Err(ApproverError::MissingAuthority {
                grant_id: added.id,
                approver: "approver".into(),
            });
        }
    }
    Ok(())
}

/// Errors surfaced by [`verify_approver_authority`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ApproverError {
    /// The approver doesn't hold a grant they'd have to
    /// authorise the requester to receive.
    #[error("approver `{approver}` does not hold grant {grant_id}")]
    MissingAuthority {
        /// The offending grant.
        grant_id: GrantId,
        /// The approver's principal string.
        approver: String,
    },
}

// Re-export the iam AuthorityGrant type callers routinely pair
// with our own AuthoritySet.
pub use security_model_iam::AuthorityGrant as GrantForBoundary;

#[cfg(test)]
mod tests {
    use super::*;
    use fc_authz_request::{
        AuthorizationRequest, Denial, OperationHash, RequestId,
    };
    use security_model_authority::{
        action::ActionSet, grant::GrantBuilder, provenance::Provenance,
        resource::ResourceSelector as RS, validity::ValidityInterval,
        AuthorityDelta, DelegationPolicy, PrincipalSelector, ProvenanceOrigin,
    };
    use security_model_core::ENTITY_ID_LEN;

    fn cap(seed: u8) -> CapabilityId {
        CapabilityId([seed; ENTITY_ID_LEN])
    }

    fn snapshot(state: RequestState) -> RequestSnapshot {
        AuthorizationRequest {
            id: RequestId::new("r1"),
            operation_hash: OperationHash(vec![0u8; 32]),
            state,
            outcome: match state {
                RequestState::Denied => Some(fc_authz_request::AuthorizationOutcome::Denied(
                    Denial {
                        code: "d".into(),
                        message: "m".into(),
                    },
                )),
                _ => None,
            },
            requirements: Vec::new(),
            created_at: 0,
            updated_at: 0,
            version: 0,
        }
    }

    #[test]
    fn from_snapshot_maps_waiting_to_evaluating() {
        assert_eq!(from_snapshot(&snapshot(RequestState::Waiting)), RequestOutcome::Evaluating);
    }

    #[test]
    fn from_snapshot_maps_allowed_to_granted() {
        assert_eq!(from_snapshot(&snapshot(RequestState::Allowed)), RequestOutcome::Granted);
    }

    #[test]
    fn from_snapshot_covers_terminal_states() {
        assert_eq!(from_snapshot(&snapshot(RequestState::Denied)), RequestOutcome::Denied);
        assert_eq!(from_snapshot(&snapshot(RequestState::Expired)), RequestOutcome::Expired);
        assert_eq!(from_snapshot(&snapshot(RequestState::Cancelled)), RequestOutcome::Cancelled);
    }

    #[test]
    fn is_terminal_and_is_grantable_flags() {
        assert!(!RequestOutcome::Submitted.is_terminal());
        assert!(!RequestOutcome::Evaluating.is_terminal());
        assert!(!RequestOutcome::WaitingForApproval.is_terminal());
        assert!(RequestOutcome::Granted.is_terminal());
        assert!(RequestOutcome::Granted.is_grantable());
        assert!(RequestOutcome::Approved.is_terminal());
        assert!(!RequestOutcome::Approved.is_grantable());
        assert!(RequestOutcome::Denied.is_terminal());
        assert!(!RequestOutcome::Denied.is_grantable());
    }

    fn read_grant(seed: u8) -> security_model_authority::Grant {
        GrantBuilder::new()
            .subject(PrincipalSelector::Component { name: "agent".into() })
            .capability(cap(seed))
            .actions(ActionSet::from_iter_impl(["read"]))
            .resources(RS::any())
            .delegation(DelegationPolicy::forbidden())
            .validity(ValidityInterval::open())
            .provenance(Provenance::single(
                ProvenanceOrigin::MachineRoot { machine_id: "m1".into() },
                0,
            ))
            .build()
            .unwrap()
    }

    #[test]
    fn verify_approver_authority_accepts_when_approver_holds_grant() {
        let g = read_grant(0x11);
        let approver = AuthoritySet::from_iter_canonical([g.clone()]);
        let delta = AuthorityDelta::between(&AuthoritySet::new(), &AuthoritySet::from_iter_canonical([g.clone()]));
        let approval = ApprovalDelta {
            request_id: "r1".into(),
            delta,
            expires_at: None,
        };
        verify_approver_authority(&approver, &approval).unwrap();
    }

    #[test]
    fn verify_approver_authority_rejects_when_approver_lacks_grant() {
        let g = read_grant(0x11);
        let approver = AuthoritySet::new();
        let delta = AuthorityDelta::between(&AuthoritySet::new(), &AuthoritySet::from_iter_canonical([g.clone()]));
        let approval = ApprovalDelta {
            request_id: "r1".into(),
            delta,
            expires_at: None,
        };
        let err = verify_approver_authority(&approver, &approval).unwrap_err();
        match err {
            ApproverError::MissingAuthority { grant_id, .. } => {
                assert_eq!(grant_id, g.id);
            }
        }
    }

    #[test]
    fn approval_delta_binds_hash_is_deterministic() {
        let delta = AuthorityDelta::default();
        let a = ApprovalDelta {
            request_id: "r1".into(),
            delta: delta.clone(),
            expires_at: Some(100),
        };
        let b = a.clone();
        assert_eq!(a.binds_hash(), b.binds_hash());
    }

    #[test]
    fn approval_delta_binds_hash_changes_when_content_changes() {
        let delta = AuthorityDelta::default();
        let a = ApprovalDelta {
            request_id: "r1".into(),
            delta: delta.clone(),
            expires_at: Some(100),
        };
        let mut b = a.clone();
        b.expires_at = Some(200);
        assert_ne!(a.binds_hash(), b.binds_hash());
    }
}
