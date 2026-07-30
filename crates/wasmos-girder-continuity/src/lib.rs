//! `wasmos-girder-continuity` — capability-registration + placement bridge
//! for state-preserving Girder actor mobility.
//!
//! When a `WasmOS`-hosted workload wants continuity-backed mobility for its
//! Girder-run actors, `WasmOS` advertises `continuity.girder-mobility` as an
//! available capability through the existing [`ProviderRegistry`] pipeline
//! — the same mechanism [`wasmos-cm-provider`], [`wasmos-girder-provider`],
//! and [`wasmos-continuity-provider`] use to expose their own facilities.
//!
//! # What this crate is
//!
//! Two things, kept deliberately narrow:
//!
//! 1. **A provider factory.** [`wasmos_girder_continuity_provider`] builds
//!    the [`Provider`] row that names `continuity.girder-mobility` and
//!    cross-lists every WIT interface the Girder-side continuity integration
//!    exposes ([`GIRDER_CONTINUITY_INTERFACES`]).
//! 2. **A placement wrapper.** [`MembershipPlacementPolicy`] wraps any
//!    other [`PlacementPolicy`] and consults Girder's live peer membership
//!    ([`girder_runtime::Runtime::monitor_membership`]) so a destination
//!    that has gone `Down` is dropped from the candidate list before the
//!    wrapped policy decides — and, symmetrically, so a `RouteTo(d)`
//!    coming out of a policy that ignores candidate lists (e.g.
//!    [`wasm_continuity_placement::EagerPolicy`]) is downgraded to
//!    [`PlacementDecision::NoSuitableDestination`] whenever `d`'s node is
//!    no longer live.
//!
//! # Why it cannot live in `wasmos-girder-provider`
//!
//! [`wasmos-girder-provider`] is `#![no_std]` — it deliberately cannot
//! depend on Tokio, Wasmtime, or Girder itself; it is a *catalogue* of
//! provider rows described from the outside. This crate, by contrast,
//! inherently depends on Girder (via [`girder_runtime`]) *and* on the
//! runtime substrate (via [`wasm_continuity`] +
//! [`wasm_continuity_placement`]). Splitting the two crates keeps the
//! bootstrap catalogue `no_std`-clean while letting the Girder-specific
//! integration pull in whatever runtime it needs.
//!
//! # How membership is consumed
//!
//! [`girder_runtime::Runtime::monitor_membership`] returns a
//! [`tokio::sync::broadcast::Receiver<MembershipEvent>`] — a stream of
//! *transitions*, not a snapshot. There is no synchronous "give me the
//! current set of live peers" call on [`Runtime`], so we cache a
//! [`std::collections::HashSet<NodeId>`] inside [`RuntimeMembershipSource`]
//! and keep it fresh from a background Tokio task that drains the
//! broadcast. `Up` / `Suspect` are treated as *live*; `Down` (which is
//! terminal in the v1 detector) removes the peer from the set. A snapshot
//! read is a lock-and-clone of the cached set.
//!
//! Because the runtime only reports transitions after subscription, the
//! source starts empty and populates as peers come and go. Callers who
//! need a warm snapshot at construction time should build the
//! [`RuntimeMembershipSource`] *before* any peer is heartbeated.
//!
//! # Testability seam — [`MembershipSource`]
//!
//! Unit tests can't spin up a real Girder cluster to drive the broadcast,
//! so membership is fronted by a thin [`MembershipSource`] trait. The
//! production path uses [`RuntimeMembershipSource`]; tests inject a
//! [`StaticMembershipSource`] (see the `tests` module) that returns a
//! fixed set — matching the stop-and-report criterion in the crate brief
//! for "if `monitor_membership` returns a shape you can't consume
//! synchronously without a full tokio runtime, use the `MembershipSource`
//! trait workaround."
//!
//! # Destination-id to `NodeId` convention
//!
//! [`wasm_continuity_placement::Destination::id`] is an opaque `String`;
//! [`girder_transport::NodeId`] wraps a `u128`. This crate assumes
//! `Destination.id` is the **decimal** stringification of the peer's
//! `NodeId.0` (i.e. `format!("{}", node_id.0)`); any candidate whose id
//! doesn't parse as `u128` is treated as *not* a Girder peer and is
//! dropped from consideration. The convention is documented here rather
//! than baked into a `Destination` constructor because destinations may
//! come from non-Girder sources too — this crate only enforces the format
//! for candidates it is asked to consider.
//!
//! [`Provider`]: wasmos_capability::Provider
//! [`ProviderRegistry`]: wasmos_capability::ProviderRegistry
//! [`wasmos-cm-provider`]: https://docs.rs/wasmos-cm-provider
//! [`wasmos-girder-provider`]: https://docs.rs/wasmos-girder-provider
//! [`wasmos-continuity-provider`]: https://docs.rs/wasmos-continuity-provider
//! [`Runtime`]: girder_runtime::Runtime

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use girder_runtime::{MembershipEvent, MembershipState, NodeId, Runtime};
use tokio::sync::broadcast;

use wasm_continuity_placement::{
    Destination, PlacementDecision, PlacementError, PlacementPolicy, PlacementRequest,
};
use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

// ---------------------------------------------------------------------
// Constants — capability / provider identity + advertised interfaces
// ---------------------------------------------------------------------

/// The fully-qualified [`CapabilityId`] the provider advertises.
///
/// Distinct from the `continuity` primary capability
/// (`wasmos-continuity-provider`) and the `execution.actors` capability
/// (`wasmos-girder-provider`). This row names the intersection: the
/// state-preserving mobility surface a workload gets when Girder actors
/// are the execution substrate.
pub const CONTINUITY_GIRDER_MOBILITY: &str = "continuity.girder-mobility";

/// Stable provider id — matches the naming convention set by
/// `wasmos-continuity-provider` (`"wasmos-continuity"`) and
/// `wasmos-girder-provider` (`"girder"`).
pub const PROVIDER_ID: &str = "girder-continuity";

/// Version tag stamped onto the row. Bump alongside the WIT contracts in
/// [`GIRDER_CONTINUITY_INTERFACES`].
pub const PROVIDER_VERSION: &str = "0.1.0";

/// Every WIT interface the Girder-side continuity integration ships, in
/// the order the resolver should observe them.
///
/// Each entry is a fully-qualified `package:namespace/interface@version`
/// string. The list appears in the returned [`Provider`]'s `provides`
/// field so downstream code can enumerate the full capability set with a
/// single field access.
///
/// Sourced verbatim from `wit/actor.wit` under the sibling crate
/// `../../../wasm-continuity/crates/wasm-continuity-girder/wit/`.
pub const GIRDER_CONTINUITY_INTERFACES: &[&str] = &["wasm-continuity:actor/lifecycle@0.1.0"];

// Compile-time floor: shrinking this list would silently drop an
// advertised WIT contract; require a deliberate edit here to do so.
const _: () = {
    assert!(
        !GIRDER_CONTINUITY_INTERFACES.is_empty(),
        "GIRDER_CONTINUITY_INTERFACES must advertise at least the lifecycle interface"
    );
};

// ---------------------------------------------------------------------
// Provider factories
// ---------------------------------------------------------------------

/// Construct the [`Provider`] row for `continuity.girder-mobility`.
///
/// Shape:
///
/// | Field         | Value |
/// |---------------|-------|
/// | `id`          | [`PROVIDER_ID`] |
/// | `capability`  | [`CONTINUITY_GIRDER_MOBILITY`] |
/// | `provenance`  | [`ProviderProvenance::WasmosService`] |
/// | `trust`       | [`TrustProperty::SoftwareBacked`] + [`TrustProperty::Ephemeral`] |
/// | `requires`    | `continuity`, `execution.actors` |
/// | `provides`    | primary + every entry in [`GIRDER_CONTINUITY_INTERFACES`] |
/// | `version`     | [`PROVIDER_VERSION`] |
///
/// The `requires` list names the two sibling capabilities this integration
/// composes: the standalone continuity substrate (`continuity`, from
/// `wasmos-continuity-provider`) and the Girder actor runtime
/// (`execution.actors`, from `wasmos-girder-provider`). A workload asking
/// for `continuity.girder-mobility` therefore transitively pulls both.
///
/// # Panics
///
/// Never — every id / capability string is a compile-time constant that
/// satisfies [`CapabilityId::new`] / [`ProviderId::new`] (non-empty, no
/// whitespace). The panic paths only exist to surface a bug in a future
/// edit that changed one of the constants to be invalid.
#[must_use]
pub fn wasmos_girder_continuity_provider() -> Provider {
    let id = ProviderId::new(PROVIDER_ID).expect(
        "wasmos-girder-continuity: PROVIDER_ID must be a valid ProviderId \
         (bug — do not change without updating this factory)",
    );
    let capability = CapabilityId::new(CONTINUITY_GIRDER_MOBILITY).expect(
        "wasmos-girder-continuity: CONTINUITY_GIRDER_MOBILITY must be a valid CapabilityId \
         (bug — do not change without updating this factory)",
    );

    let mut provider = Provider::new(id, capability, ProviderProvenance::WasmosService)
        .with_trust(
            ProviderTrust::only(TrustProperty::SoftwareBacked).with(TrustProperty::Ephemeral),
        )
        .with_version(PROVIDER_VERSION);

    // The integration transitively requires both the standalone continuity
    // substrate and the Girder actor runtime. Named against the primary
    // capability ids used by the sibling provider crates.
    for req in ["continuity", "execution.actors"] {
        provider = provider.with_requires(CapabilityId::new(req).expect("static cap id"));
    }

    // Advertise every WIT interface this integration ships. The primary
    // capability is already in `provides` via `Provider::new`.
    for iface in GIRDER_CONTINUITY_INTERFACES {
        let iface_cap = CapabilityId::new(*iface).expect(
            "wasmos-girder-continuity: every entry in GIRDER_CONTINUITY_INTERFACES must be a \
             valid CapabilityId (bug — check for whitespace or an empty string)",
        );
        provider = provider.with_provides(iface_cap);
    }

    provider
}

/// Every provider row this crate ships, in canonical order.
///
/// Today that's a single row — but the shape mirrors
/// `wasmos_girder_provider::girder_execution_providers` (which returns
/// four) so a future sub-capability split (e.g. splitting mobility into
/// `.freeze` / `.restore` sub-caps) can be added without touching
/// downstream callers.
#[must_use]
pub fn wasmos_girder_continuity_providers() -> Vec<Provider> {
    vec![wasmos_girder_continuity_provider()]
}

// ---------------------------------------------------------------------
// MembershipSource — testability seam
// ---------------------------------------------------------------------

/// Synchronous view of the peers Girder currently considers live.
///
/// The abstraction exists so [`MembershipPlacementPolicy`] can be unit-
/// tested without spinning up a real Girder cluster: production wires it
/// to a [`RuntimeMembershipSource`], tests inject a static set. Any
/// implementer must be cheap to poll (called on every
/// [`PlacementPolicy::decide`] invocation).
pub trait MembershipSource: Send + Sync {
    /// Snapshot of the peers considered live at this instant.
    ///
    /// Implementations should return a fresh clone each call — the
    /// returned set is treated as owned by the caller. `Up` and
    /// `Suspect` peers are typically "live"; `Down` is terminal in
    /// Girder's v1 detector and should be excluded.
    fn live_nodes(&self) -> HashSet<NodeId>;
}

/// [`MembershipSource`] backed by [`girder_runtime::Runtime::monitor_membership`].
///
/// Spawns a Tokio task that drains the runtime's `broadcast::Receiver<MembershipEvent>`
/// into an internal `HashSet<NodeId>`. Transitions to [`MembershipState::Up`]
/// and [`MembershipState::Suspect`] insert; [`MembershipState::Down`]
/// removes. The task exits when the broadcast channel closes (i.e. the
/// runtime is dropped).
pub struct RuntimeMembershipSource {
    snapshot: Arc<Mutex<HashSet<NodeId>>>,
    // Kept alive so a re-subscribe from within `RuntimeMembershipSource`
    // is not needed — the drain task holds the receiver.
    _drain: tokio::task::JoinHandle<()>,
}

impl RuntimeMembershipSource {
    /// Subscribe to `runtime`'s membership feed and start the drain task.
    ///
    /// # Panics
    ///
    /// Must be called from within a Tokio runtime — [`tokio::spawn`]
    /// panics otherwise.
    #[must_use]
    pub fn new(runtime: &Runtime) -> Self {
        let snapshot: Arc<Mutex<HashSet<NodeId>>> = Arc::new(Mutex::new(HashSet::new()));
        let sink = Arc::clone(&snapshot);
        let mut rx = runtime.monitor_membership();
        let drain = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => apply_event(&sink, event),
                    // A `Lagged` skips past N events — the snapshot may
                    // temporarily disagree with the truth until the next
                    // transition. Girder's v1 detector is coarse
                    // (interval ~500ms, few events/sec), so the practical
                    // window is small; document rather than paper over.
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Self {
            snapshot,
            _drain: drain,
        }
    }
}

fn apply_event(sink: &Arc<Mutex<HashSet<NodeId>>>, event: MembershipEvent) {
    let mut guard = sink.lock().expect("membership snapshot poisoned");
    match event.state {
        MembershipState::Up | MembershipState::Suspect => {
            guard.insert(event.node);
        }
        MembershipState::Down => {
            guard.remove(&event.node);
        }
    }
}

impl MembershipSource for RuntimeMembershipSource {
    fn live_nodes(&self) -> HashSet<NodeId> {
        self.snapshot
            .lock()
            .expect("membership snapshot poisoned")
            .clone()
    }
}

// ---------------------------------------------------------------------
// MembershipPlacementPolicy — the placement wrapper
// ---------------------------------------------------------------------

/// A [`PlacementPolicy`] wrapper that filters candidate destinations
/// against Girder's live peer set before delegating to an inner policy.
///
/// The wrapper is a two-stage guard:
///
/// 1. **Pre-filter.** Every candidate whose [`Destination::id`] parses as
///    a live [`NodeId`] survives; every other candidate (parse failure or
///    peer not in the membership snapshot) is dropped. The inner policy
///    sees the filtered request.
/// 2. **Post-validate.** If the inner policy returns
///    [`PlacementDecision::RouteTo`] with a destination whose id is not
///    live, the decision is downgraded to
///    [`PlacementDecision::NoSuitableDestination`] with a diagnostic
///    reason. This catches policies that ignore their candidate list
///    (e.g. [`wasm_continuity_placement::EagerPolicy`]) — the wrapper
///    would otherwise route to a dead peer.
///
/// The wrapper is transparent for non-routing decisions:
/// [`PlacementDecision::StayLocal`] and
/// [`PlacementDecision::NoSuitableDestination`] pass through unchanged.
pub struct MembershipPlacementPolicy<P: PlacementPolicy> {
    source: Arc<dyn MembershipSource>,
    inner: P,
}

impl<P: PlacementPolicy> MembershipPlacementPolicy<P> {
    /// Construct a wrapper backed by a live Girder runtime.
    ///
    /// Internally builds a [`RuntimeMembershipSource`] from `runtime`,
    /// which spawns a Tokio task — must be called from within a Tokio
    /// runtime. Tests that don't want to stand up a runtime should use
    /// [`Self::with_source`] and inject a mock [`MembershipSource`].
    ///
    /// # Panics
    ///
    /// See [`RuntimeMembershipSource::new`] — panics if called outside a
    /// Tokio context.
    ///
    /// The `runtime` handle is deliberately taken by value (`Arc<Runtime>`,
    /// not `&Arc<Runtime>`) to match the pinned public API for this
    /// wrapper; clippy's `needless_pass_by_value` would prefer a borrow,
    /// but the by-value shape reads better at the call site and lets
    /// the future evolution of this constructor accept ownership without
    /// a signature bump.
    #[allow(clippy::needless_pass_by_value)]
    #[must_use]
    pub fn new(runtime: Arc<Runtime>, inner: P) -> Self {
        let source: Arc<dyn MembershipSource> = Arc::new(RuntimeMembershipSource::new(&runtime));
        Self { source, inner }
    }

    /// Construct a wrapper with a caller-provided [`MembershipSource`].
    ///
    /// The escape hatch for unit tests and for embedders whose peer set
    /// is provisioned outside Girder (e.g. read from a control-plane
    /// registry rather than a live heartbeat).
    #[must_use]
    pub fn with_source(source: Arc<dyn MembershipSource>, inner: P) -> Self {
        Self { source, inner }
    }

    /// Borrow the wrapped inner policy — useful for tests and audit
    /// logs that want to name the underlying decision maker.
    pub fn inner(&self) -> &P {
        &self.inner
    }
}

impl<P: PlacementPolicy> PlacementPolicy for MembershipPlacementPolicy<P> {
    fn decide(&self, request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
        let live = self.source.live_nodes();

        // Stage 1 — pre-filter candidates against the live set.
        let filtered_candidates: Vec<Destination> = request
            .candidates
            .iter()
            .filter(|d| destination_is_live(d, &live))
            .cloned()
            .collect();

        let filtered = PlacementRequest {
            workload_id: request.workload_id,
            current_generation: request.current_generation,
            reason: request.reason.clone(),
            capability_requirements: request.capability_requirements.clone(),
            candidates: filtered_candidates,
            preference_hint: request.preference_hint.clone(),
        };

        let decision = self.inner.decide(&filtered)?;

        // Stage 2 — post-validate. Policies that ignore the candidate
        // list (EagerPolicy) can still hand back a dead destination.
        match decision {
            PlacementDecision::RouteTo(ref dest) if !destination_is_live(dest, &live) => {
                Ok(PlacementDecision::NoSuitableDestination(format!(
                    "membership filter: destination {:?} is not in the live peer set",
                    dest.id
                )))
            }
            other => Ok(other),
        }
    }

    // Trait signature is `&str`; the literal is `'static`. Same allow
    // wasm-continuity-placement uses on its reference policies.
    #[allow(clippy::unnecessary_literal_bound)]
    fn name(&self) -> &str {
        "membership-filtered"
    }
}

/// True iff `dest.id` parses as a [`NodeId`] and appears in `live`.
///
/// Non-parseable ids are treated as "not a Girder peer" and rejected —
/// the crate-level docs pin the decimal-u128 convention. A dedicated
/// helper keeps the parse rule in one place.
fn destination_is_live(dest: &Destination, live: &HashSet<NodeId>) -> bool {
    match dest.id.parse::<u128>() {
        Ok(raw) => live.contains(&NodeId(raw)),
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::{Generation, WorkloadId};
    use wasm_continuity_placement::{EagerPolicy, LocalPolicy};
    use wasmos_capability::ProviderRegistry;

    // ------ Test-only MembershipSource ------

    /// Static membership source — returns a fixed set on every call.
    struct StaticMembershipSource {
        nodes: HashSet<NodeId>,
    }

    impl StaticMembershipSource {
        fn from_raw(ids: &[u128]) -> Self {
            Self {
                nodes: ids.iter().copied().map(NodeId).collect(),
            }
        }
    }

    impl MembershipSource for StaticMembershipSource {
        fn live_nodes(&self) -> HashSet<NodeId> {
            self.nodes.clone()
        }
    }

    // ------ Helpers ------

    fn dest_for(node_raw: u128) -> Destination {
        Destination {
            id: node_raw.to_string(),
            handoff_url: format!("https://node-{node_raw}.example/handoff"),
            features: Vec::new(),
            metadata: serde_json::Value::Null,
        }
    }

    fn request_with(candidates: Vec<Destination>) -> PlacementRequest {
        PlacementRequest {
            workload_id: WorkloadId::new(),
            current_generation: Generation::new(1),
            reason: None,
            capability_requirements: Vec::new(),
            candidates,
            preference_hint: None,
        }
    }

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    // ---- Provider factory ----

    #[test]
    fn provider_row_matches_pinned_identity() {
        let p = wasmos_girder_continuity_provider();
        assert_eq!(p.id.as_str(), PROVIDER_ID);
        assert_eq!(p.capability.as_str(), CONTINUITY_GIRDER_MOBILITY);
        assert_eq!(p.provenance, ProviderProvenance::WasmosService);
        assert_eq!(p.version.as_deref(), Some(PROVIDER_VERSION));
        assert!(p.trust.contains(TrustProperty::SoftwareBacked));
        assert!(p.trust.contains(TrustProperty::Ephemeral));
    }

    #[test]
    fn provider_advertises_all_wit_interfaces() {
        let p = wasmos_girder_continuity_provider();
        let provided: Vec<&str> = p.provides.iter().map(CapabilityId::as_str).collect();

        // Primary capability + every advertised interface.
        assert_eq!(
            provided.len(),
            GIRDER_CONTINUITY_INTERFACES.len() + 1,
            "provides must include the primary capability plus every WIT interface"
        );
        assert_eq!(provided[0], CONTINUITY_GIRDER_MOBILITY);
        for iface in GIRDER_CONTINUITY_INTERFACES {
            assert!(
                provided.iter().any(|p| p == iface),
                "provider must advertise interface {iface}",
            );
        }
    }

    #[test]
    fn provider_requires_the_two_underlying_capabilities() {
        let p = wasmos_girder_continuity_provider();
        let requires: Vec<&str> = p.requires.iter().map(CapabilityId::as_str).collect();
        assert!(
            requires.contains(&"continuity"),
            "must require the standalone continuity substrate"
        );
        assert!(
            requires.contains(&"execution.actors"),
            "must require the Girder actor runtime"
        );
    }

    #[test]
    fn providers_helper_returns_canonical_row_list() {
        let rows = wasmos_girder_continuity_providers();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].capability.as_str(), CONTINUITY_GIRDER_MOBILITY);
        assert_eq!(rows[0].id.as_str(), PROVIDER_ID);
    }

    #[test]
    fn registry_round_trip_addresses_row_by_capability() {
        let mut reg = ProviderRegistry::new();
        for row in wasmos_girder_continuity_providers() {
            reg.register(row);
        }
        assert!(reg.has_provider_for(&cap(CONTINUITY_GIRDER_MOBILITY)));
        let rows = reg.providers_for(&cap(CONTINUITY_GIRDER_MOBILITY));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_str(), PROVIDER_ID);
    }

    // ---- MembershipPlacementPolicy ----

    #[test]
    fn wrapper_with_local_policy_always_stays_local() {
        // LocalPolicy ignores candidates entirely; the wrapper must not
        // break that even when the membership set is empty (i.e. no
        // candidate survives the pre-filter).
        let source = Arc::new(StaticMembershipSource::from_raw(&[]));
        let policy = MembershipPlacementPolicy::with_source(
            source as Arc<dyn MembershipSource>,
            LocalPolicy,
        );

        // Empty request — StayLocal.
        assert!(matches!(
            policy.decide(&request_with(Vec::new())).unwrap(),
            PlacementDecision::StayLocal
        ));

        // Rich request with candidates that would all be filtered out —
        // StayLocal is still the correct answer.
        let rich = request_with(vec![dest_for(1), dest_for(2)]);
        assert!(matches!(
            policy.decide(&rich).unwrap(),
            PlacementDecision::StayLocal
        ));

        assert_eq!(policy.name(), "membership-filtered");
        assert_eq!(policy.inner().name(), "local");
    }

    #[test]
    fn eager_policy_dest_not_in_membership_yields_no_suitable_destination() {
        let dest = dest_for(42);
        // Membership contains a different node — dest is stale.
        let source = Arc::new(StaticMembershipSource::from_raw(&[7, 99]));
        let policy = MembershipPlacementPolicy::with_source(
            source as Arc<dyn MembershipSource>,
            EagerPolicy::new(dest.clone()),
        );

        // Candidate list is irrelevant for EagerPolicy, but pass one to
        // prove neither the pre-filter nor the post-validate accidentally
        // resurrects the stale destination.
        let request = request_with(vec![dest.clone()]);
        let decision = policy.decide(&request).unwrap();

        let PlacementDecision::NoSuitableDestination(reason) = decision else {
            panic!("expected NoSuitableDestination, got {decision:?}");
        };
        assert!(
            reason.contains(&dest.id),
            "diagnostic reason should name the stale destination id, got: {reason}"
        );
    }

    #[test]
    fn eager_policy_dest_in_membership_routes_through() {
        let dest = dest_for(42);
        let source = Arc::new(StaticMembershipSource::from_raw(&[42]));
        let policy = MembershipPlacementPolicy::with_source(
            source as Arc<dyn MembershipSource>,
            EagerPolicy::new(dest.clone()),
        );

        let request = request_with(vec![dest.clone()]);
        let PlacementDecision::RouteTo(picked) = policy.decide(&request).unwrap() else {
            panic!("expected RouteTo when destination is live");
        };
        assert_eq!(picked, dest);
    }

    #[test]
    fn non_parseable_destination_id_is_treated_as_not_live() {
        // A destination whose id doesn't parse as u128 should be
        // filtered out — the crate documents decimal-u128 as the
        // convention.
        let dest = Destination {
            id: "not-a-number".into(),
            handoff_url: "https://x.example/handoff".into(),
            features: Vec::new(),
            metadata: serde_json::Value::Null,
        };
        let source = Arc::new(StaticMembershipSource::from_raw(&[42]));
        let policy = MembershipPlacementPolicy::with_source(
            source as Arc<dyn MembershipSource>,
            EagerPolicy::new(dest.clone()),
        );

        let decision = policy.decide(&request_with(vec![dest])).unwrap();
        assert!(matches!(
            decision,
            PlacementDecision::NoSuitableDestination(_)
        ));
    }

    // ---- RuntimeMembershipSource — snapshot semantics ----

    #[test]
    fn apply_event_up_and_suspect_insert_down_removes() {
        // Exercise the pure snapshot-update helper without needing a
        // real Runtime — proves the state machine is right, then the
        // integration only needs the broadcast plumbing to be
        // correct.
        let snap: Arc<Mutex<HashSet<NodeId>>> = Arc::new(Mutex::new(HashSet::new()));

        apply_event(
            &snap,
            MembershipEvent {
                node: NodeId(1),
                state: MembershipState::Up,
            },
        );
        apply_event(
            &snap,
            MembershipEvent {
                node: NodeId(2),
                state: MembershipState::Suspect,
            },
        );
        {
            let g = snap.lock().unwrap();
            assert!(g.contains(&NodeId(1)));
            assert!(g.contains(&NodeId(2)));
        }

        apply_event(
            &snap,
            MembershipEvent {
                node: NodeId(1),
                state: MembershipState::Down,
            },
        );
        {
            let g = snap.lock().unwrap();
            assert!(!g.contains(&NodeId(1)));
            assert!(g.contains(&NodeId(2)));
        }
    }
}
