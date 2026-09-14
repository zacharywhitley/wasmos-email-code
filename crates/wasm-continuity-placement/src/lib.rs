//! Placement policy hooks — the consultation surface between a substrate
//! and an external scheduler such as Girder.
//!
//! Design brief §14 "Placement Policy" separates *mechanism* from *policy*:
//! the continuity substrate knows how to move a workload (freeze, transport,
//! restore); the placement layer decides *where* it should go. This crate is
//! the surface a scheduler will eventually plug into. MVP is self-contained
//! — a synchronous [`PlacementPolicy`] trait plus three reference policies —
//! with no Girder dependency.
//!
//! ## The consultation
//!
//! A caller builds a [`PlacementRequest`] describing the workload's current
//! generation, the reason placement is being consulted (browser tab
//! suspending, GPU required, memory pressure), the workload's
//! [`CapabilityRequirement`] list, and a set of candidate [`Destination`]s.
//! A [`PlacementPolicy`] returns a [`PlacementDecision`]: `RouteTo` a
//! specific destination, `StayLocal`, or `NoSuitableDestination` with a
//! diagnostic reason.
//!
//! ## Substrate integration pattern
//!
//! MVP does **not** modify `wasm-continuity-driver`. The caller pattern is:
//!
//! ```ignore
//! let decision = policy.decide(&placement_request)?;
//! match decision {
//!     PlacementDecision::RouteTo(dest) => {
//!         let (envelope, handle) = substrate.begin_freeze(request, &fence)?;
//!         let ack = http_client.post(&dest.handoff_url, envelope)?;
//!         substrate.commit_fence(handle, &fence)?;
//!     }
//!     PlacementDecision::StayLocal => { /* skip freeze */ }
//!     PlacementDecision::NoSuitableDestination(reason) => {
//!         /* fall back, escalate, or stay local */
//!     }
//! }
//! ```
//!
//! A future integration could give [`Substrate`](../wasm_continuity_driver/struct.Substrate.html)
//! an optional `PlacementPolicy` dependency for driver-mediated placement,
//! but the trait shape here is designed to compose either way. The freeze
//! path itself remains unchanged — placement is additive.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use thiserror::Error;
use wasm_continuity::{CapabilityRequirement, Generation, WorkloadId};

/// A destination the placement layer can route a workload to.
///
/// Opaque identifier plus capability manifest describing what the
/// destination substrate supports. Real Girder integration would populate
/// this from a live registry; MVP populates it from configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Destination {
    /// Stable, unique identifier for this destination (e.g. hostname,
    /// UUID, or Girder-assigned id).
    pub id: String,
    /// The URL a caller uses to hand off a workload to this destination
    /// (e.g. HTTP endpoint the HTTP transport `POST`s to). Opaque to
    /// placement; the caller uses it for actual routing.
    pub handoff_url: String,
    /// Features / capabilities the destination advertises. A workload's
    /// [`CapabilityRequirement`]s are checked against these by
    /// feature-matching policies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// Free-form metadata (region, cost class, availability zone). Not
    /// consumed by MVP policies; reserved for future policy inputs.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub metadata: serde_json::Value,
}

/// The workload's ask.
///
/// Rich enough that a policy can reason about fitness without needing to
/// inspect the envelope itself. `capability_requirements` is expected to be
/// copied verbatim from `EnvelopeBody::capability_requirements` at freeze
/// time — this is the placement layer's view of what the workload needs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlacementRequest {
    /// The workload whose placement is being decided.
    pub workload_id: WorkloadId,
    /// Generation the workload currently holds. Policies that maintain
    /// per-workload state (rate limiting, sticky placement) key on this.
    pub current_generation: Generation,
    /// Human-readable reason the workload is asking for placement (e.g.
    /// `"browser-tab-closing"`, `"gpu-required"`, `"memory-pressure"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Capability requirements the workload declared for its destination.
    #[serde(default)]
    pub capability_requirements: Vec<CapabilityRequirement>,
    /// The candidate destinations the policy is allowed to consider. Real
    /// Girder would populate this from its own registry; MVP tests pass
    /// the list explicitly.
    pub candidates: Vec<Destination>,
    /// Optional hint from the workload about placement preferences (e.g.
    /// `"prefer-local"`, `"must-be-server"`, `"prefer-us-east"`).
    /// Policies interpret or ignore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preference_hint: Option<String>,
}

/// The policy's answer. Either names a destination or refuses to place.
///
/// Serializes with serde's default external tagging so every variant
/// round-trips cleanly regardless of payload shape (`RouteTo` carries a
/// struct, `NoSuitableDestination` carries a bare string,
/// `StayLocal` carries nothing).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum PlacementDecision {
    /// Route the workload to this destination. Caller uses
    /// `destination.handoff_url` to route the envelope.
    RouteTo(Destination),
    /// Stay on the current substrate. Analogous to "no migration needed"
    /// — the workload continues running locally.
    StayLocal,
    /// No suitable destination. Caller should either retry, escalate, or
    /// stay local. Carries a reason for diagnostics.
    NoSuitableDestination(String),
}

/// Errors a [`PlacementPolicy`] may return.
///
/// A policy that simply cannot pick a destination should prefer the
/// [`PlacementDecision::NoSuitableDestination`] variant — errors are
/// reserved for genuine policy failures (declined-to-decide, internal
/// bugs) rather than empty result sets.
#[derive(Debug, Error)]
pub enum PlacementError {
    /// The policy refuses to decide for this request (e.g. an admission
    /// controller that has no opinion, or a policy waiting on an
    /// external signal). Callers typically fall back to a default
    /// policy or stay local.
    #[error("policy declined to decide: {0}")]
    Declined(String),
    /// The policy failed for an implementation-internal reason
    /// (misconfiguration, RPC failure inside a real Girder integration).
    /// A well-formed empty result should prefer
    /// [`PlacementDecision::NoSuitableDestination`] over this.
    #[error("policy internal error: {0}")]
    Internal(String),
}

/// A placement policy.
///
/// Implementations synthesize a [`PlacementDecision`] from a
/// [`PlacementRequest`]. Policies are synchronous: MVP models decisions as
/// pure functions of the request. If a real integration needs asynchronous
/// consultation (a Girder RPC), it should wrap the call at the caller
/// boundary rather than making this trait `async`.
pub trait PlacementPolicy: Send + Sync {
    /// Decide where the workload described by `request` should run.
    /// Returns a [`PlacementDecision`] on any well-formed answer
    /// (including "no destination fits" and "stay put") and reserves
    /// [`PlacementError`] for genuine policy failures. Implementations
    /// must be pure functions of `request` and any internal state the
    /// policy carries — the substrate calls this method around freeze
    /// decisions and expects it to be side-effect-free.
    fn decide(&self, request: &PlacementRequest) -> Result<PlacementDecision, PlacementError>;

    /// Short human-readable name for audit and diagnostics. Default is the
    /// Rust type name of the implementer.
    fn name(&self) -> &str {
        std::any::type_name::<Self>()
    }
}

/// Reference policy: always stay local.
///
/// Useful as the default when no external scheduler is configured —
/// placement becomes a no-op and every workload continues on the current
/// substrate.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalPolicy;

impl PlacementPolicy for LocalPolicy {
    fn decide(&self, _request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
        Ok(PlacementDecision::StayLocal)
    }

    // The trait signature returns `&str`; the literal happens to be
    // `'static`. Clippy would prefer `-> &'static str`, but the trait's
    // signature is the API surface.
    #[allow(clippy::unnecessary_literal_bound)]
    fn name(&self) -> &str {
        "local"
    }
}

/// Reference policy: always route to a specific pre-configured destination.
///
/// The simplest possible active placement — useful for browser→server
/// offload where "the server" is one address. `EagerPolicy` does not
/// validate its configured destination against
/// [`PlacementRequest::candidates`]; it trusts the configuration it was
/// constructed with.
#[derive(Debug, Clone)]
pub struct EagerPolicy {
    destination: Destination,
}

impl EagerPolicy {
    /// Configure the policy with a single fixed destination that every
    /// [`decide`](PlacementPolicy::decide) call will route to.
    #[must_use]
    pub fn new(destination: Destination) -> Self {
        Self { destination }
    }

    /// Borrow the destination this policy is configured to route to.
    #[must_use]
    pub fn destination(&self) -> &Destination {
        &self.destination
    }
}

impl PlacementPolicy for EagerPolicy {
    fn decide(&self, _request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
        Ok(PlacementDecision::RouteTo(self.destination.clone()))
    }

    #[allow(clippy::unnecessary_literal_bound)]
    fn name(&self) -> &str {
        "eager"
    }
}

/// Reference policy: route by feature match.
///
/// Iterates candidates in order and picks the first whose `features` cover
/// every [`CapabilityRequirement`] the workload declared. If no candidate
/// covers, returns [`PlacementDecision::NoSuitableDestination`] with a
/// diagnostic reason.
///
/// Capability match is name-based: for each requirement `req` in the
/// workload's list, at least one `destination.features` entry must equal
/// `req.name`. This is intentionally simplistic — real Girder would parse
/// capability names into semantic checks; MVP treats them as opaque
/// strings.
#[derive(Debug, Default, Clone, Copy)]
pub struct FeatureFilterPolicy;

impl PlacementPolicy for FeatureFilterPolicy {
    fn decide(&self, request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
        if request.candidates.is_empty() {
            return Ok(PlacementDecision::NoSuitableDestination(
                "no candidate destinations were offered".into(),
            ));
        }

        for candidate in &request.candidates {
            if request
                .capability_requirements
                .iter()
                .all(|req| candidate.features.iter().any(|f| f == &req.name))
            {
                return Ok(PlacementDecision::RouteTo(candidate.clone()));
            }
        }

        let needed: Vec<&str> = request
            .capability_requirements
            .iter()
            .map(|r| r.name.as_str())
            .collect();
        Ok(PlacementDecision::NoSuitableDestination(format!(
            "no candidate covers the required capabilities: {needed:?}"
        )))
    }

    #[allow(clippy::unnecessary_literal_bound)]
    fn name(&self) -> &str {
        "feature-filter"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::{Generation, WorkloadId};

    fn dest(id: &str, features: &[&str]) -> Destination {
        Destination {
            id: id.into(),
            handoff_url: format!("https://{id}.example/handoff"),
            features: features.iter().map(|s| (*s).into()).collect(),
            metadata: serde_json::Value::Null,
        }
    }

    fn require(name: &str) -> CapabilityRequirement {
        CapabilityRequirement {
            name: name.into(),
            scope: None,
            claims: serde_json::Value::Null,
        }
    }

    fn request_with(
        candidates: Vec<Destination>,
        requirements: Vec<CapabilityRequirement>,
    ) -> PlacementRequest {
        PlacementRequest {
            workload_id: WorkloadId::new(),
            current_generation: Generation::new(1),
            reason: None,
            capability_requirements: requirements,
            candidates,
            preference_hint: None,
        }
    }

    #[test]
    fn local_policy_always_says_stay_local() {
        let policy = LocalPolicy;
        // Empty request.
        let bare = request_with(vec![], vec![]);
        assert!(matches!(
            policy.decide(&bare).unwrap(),
            PlacementDecision::StayLocal
        ));

        // Request with candidates and requirements — still stay local.
        let rich = request_with(
            vec![dest("gpu-1", &["gpu"]), dest("cpu-1", &[])],
            vec![require("gpu"), require("bignum")],
        );
        assert!(matches!(
            policy.decide(&rich).unwrap(),
            PlacementDecision::StayLocal
        ));

        assert_eq!(policy.name(), "local");
    }

    #[test]
    fn eager_policy_routes_to_configured_destination_even_when_absent_from_candidates() {
        // EagerPolicy trusts its configuration — it does not validate the
        // destination against the request's candidate list.
        let configured = dest("server-a", &["cpu", "memory"]);
        let policy = EagerPolicy::new(configured.clone());

        let request = request_with(
            vec![dest("other-1", &[]), dest("other-2", &["gpu"])],
            vec![require("gpu")],
        );

        let PlacementDecision::RouteTo(picked) = policy.decide(&request).unwrap() else {
            panic!("expected RouteTo");
        };
        assert_eq!(picked, configured);
        assert_eq!(policy.destination(), &configured);
        assert_eq!(policy.name(), "eager");
    }

    #[test]
    fn feature_filter_picks_first_candidate_that_covers_every_requirement() {
        let a = dest("a", &["gpu"]);
        let b = dest("b", &["gpu", "high-mem"]);
        let c = dest("c", &["gpu", "high-mem", "extra"]);
        let request = request_with(
            vec![a, b.clone(), c],
            vec![require("gpu"), require("high-mem")],
        );

        let decision = FeatureFilterPolicy.decide(&request).unwrap();
        let PlacementDecision::RouteTo(picked) = decision else {
            panic!("expected RouteTo, got {decision:?}");
        };
        assert_eq!(picked, b);
    }

    #[test]
    fn feature_filter_returns_no_suitable_when_no_candidate_covers() {
        let request = request_with(
            vec![dest("a", &["gpu"]), dest("b", &["high-mem"])],
            vec![require("gpu"), require("high-mem")],
        );

        let decision = FeatureFilterPolicy.decide(&request).unwrap();
        let PlacementDecision::NoSuitableDestination(reason) = decision else {
            panic!("expected NoSuitableDestination, got {decision:?}");
        };
        assert!(reason.contains("gpu"));
        assert!(reason.contains("high-mem"));
    }

    #[test]
    fn feature_filter_with_empty_requirements_picks_the_first_candidate() {
        let first = dest("first", &[]);
        let request = request_with(vec![first.clone(), dest("second", &["gpu"])], vec![]);

        let decision = FeatureFilterPolicy.decide(&request).unwrap();
        let PlacementDecision::RouteTo(picked) = decision else {
            panic!("expected RouteTo, got {decision:?}");
        };
        assert_eq!(picked, first);
    }

    #[test]
    fn feature_filter_with_empty_candidates_returns_no_suitable() {
        let request = request_with(vec![], vec![require("gpu")]);
        let decision = FeatureFilterPolicy.decide(&request).unwrap();
        assert!(matches!(
            decision,
            PlacementDecision::NoSuitableDestination(_)
        ));

        // Also holds with no requirements — nothing to route *to*.
        let empty = request_with(vec![], vec![]);
        assert!(matches!(
            FeatureFilterPolicy.decide(&empty).unwrap(),
            PlacementDecision::NoSuitableDestination(_)
        ));
    }

    #[test]
    fn placement_decision_round_trips_through_json() {
        let route = PlacementDecision::RouteTo(dest("d-1", &["gpu"]));
        let stay = PlacementDecision::StayLocal;
        let none = PlacementDecision::NoSuitableDestination("nothing fit".into());

        for decision in [route, stay, none] {
            let json = serde_json::to_string(&decision).unwrap();
            let back: PlacementDecision = serde_json::from_str(&json).unwrap();
            // Compare via re-serialization: the enum has no PartialEq
            // because Destination.metadata is serde_json::Value.
            assert_eq!(serde_json::to_string(&back).unwrap(), json);
        }
    }

    /// A test-local policy that overrides `name()` and returns a specific
    /// decision — proves trait dispatch works for out-of-crate impls.
    struct AlwaysDeclinePolicy;
    impl PlacementPolicy for AlwaysDeclinePolicy {
        fn decide(&self, _request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
            Err(PlacementError::Declined(
                "test policy always declines".into(),
            ))
        }
        #[allow(clippy::unnecessary_literal_bound)]
        fn name(&self) -> &str {
            "always-decline"
        }
    }

    #[test]
    fn custom_policy_dispatches_through_trait_object() {
        let policies: Vec<Box<dyn PlacementPolicy>> = vec![
            Box::new(LocalPolicy),
            Box::new(AlwaysDeclinePolicy),
            Box::new(FeatureFilterPolicy),
        ];
        let request = request_with(vec![dest("a", &[])], vec![]);

        let outcomes: Vec<(String, Result<PlacementDecision, PlacementError>)> = policies
            .iter()
            .map(|p| (p.name().to_string(), p.decide(&request)))
            .collect();

        assert_eq!(outcomes[0].0, "local");
        assert!(matches!(outcomes[0].1, Ok(PlacementDecision::StayLocal)));

        assert_eq!(outcomes[1].0, "always-decline");
        assert!(matches!(outcomes[1].1, Err(PlacementError::Declined(_))));

        assert_eq!(outcomes[2].0, "feature-filter");
        assert!(matches!(outcomes[2].1, Ok(PlacementDecision::RouteTo(_))));
    }
}
