//! FC-0032 §25 `DelegationPolicy` — the rules a Grant carries
//! about whether and how it may be re-delegated.
//!
//! Distinct from FC-0007's chain-encoding (which owns the on-wire
//! `delegation` field of a FortuneCookie envelope) and from
//! `security-model-iam::delegation` (which enforces attenuation
//! at the WIT boundary). The policy here is *declarative* —
//! authored on the granting side, consulted by verifier and
//! enforcement at re-delegation time.

use serde::{Deserialize, Serialize};

use crate::{action::ActionSet, resource::ResourceSelector};

/// A Grant's delegation policy.
///
/// Fields:
///
/// - `allowed` — the top-level toggle. `false` short-circuits
///   every other field.
/// - `depth` — maximum re-delegation depth. `Some(1)` = "may
///   delegate once, but the recipient may not further delegate."
///   `None` = "unlimited depth", still subject to attenuation.
/// - `actions` — optional restriction on which actions may be
///   re-delegated. `None` = "any action from the source grant."
/// - `resources` — optional restriction on which resource
///   patterns may be re-delegated. `None` = "any resource the
///   source grant covers."
/// - `maximum_duration_seconds` — cap on the re-delegated grant's
///   validity window. `None` = "no additional cap."
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DelegationPolicy {
    /// Whether this grant may be re-delegated at all.
    #[serde(default)]
    pub allowed: bool,
    /// Maximum re-delegation depth. `None` = unbounded (subject
    /// to attenuation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// Optional per-action restriction. `None` = every action
    /// from the source grant may be re-delegated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<ActionSet>,
    /// Optional per-resource restriction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ResourceSelector>,
    /// Optional cap on the re-delegated grant's duration
    /// (seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum_duration_seconds: Option<u64>,
}

impl DelegationPolicy {
    /// Policy that forbids delegation.
    pub fn forbidden() -> Self {
        Self::default()
    }

    /// Policy that permits any re-delegation, unbounded.
    pub fn unrestricted() -> Self {
        Self {
            allowed: true,
            depth: None,
            actions: None,
            resources: None,
            maximum_duration_seconds: None,
        }
    }

    /// Convenience — permit delegation with a specific depth.
    pub fn allowed_with_depth(depth: u32) -> Self {
        Self {
            allowed: true,
            depth: Some(depth),
            actions: None,
            resources: None,
            maximum_duration_seconds: None,
        }
    }

    /// True iff a caller may re-delegate under this policy —
    /// simply the `allowed` flag. Fine-grained checks
    /// (`depth`/`actions`/`resources`) run at the delegation
    /// engine's verification step.
    pub fn permits_delegation(&self) -> bool {
        self.allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_is_the_default_shape() {
        let p = DelegationPolicy::default();
        assert!(!p.allowed);
        assert!(p.depth.is_none());
        assert!(p.actions.is_none());
        assert!(p.resources.is_none());
        assert!(p.maximum_duration_seconds.is_none());
    }

    #[test]
    fn allowed_with_depth_short_circuit() {
        assert!(!DelegationPolicy::forbidden().permits_delegation());
        assert!(DelegationPolicy::unrestricted().permits_delegation());
        let p = DelegationPolicy::allowed_with_depth(2);
        assert!(p.permits_delegation());
        assert_eq!(p.depth, Some(2));
    }

    #[test]
    fn serde_round_trip_omits_defaults() {
        let p = DelegationPolicy::allowed_with_depth(1);
        let s = serde_json::to_string(&p).unwrap();
        // Only `allowed` + `depth` are non-default — the JSON
        // should not carry Nones as `null`.
        assert!(!s.contains("null"));
        let back: DelegationPolicy = serde_json::from_str(&s).unwrap();
        assert_eq!(back, p);
    }
}
