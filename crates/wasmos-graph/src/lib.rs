//! `wasmos-graph` — Phase 6 of the `WasmOS` bootstrap subsystem.
//!
//! ADR-0006 §12-§14 name four graphs that together describe the boot:
//!
//! * [`DesiredGraph`]  — what the operator/config asked for (§13.1).
//! * `MachineGraph`    — what `FeatureCreature` reported the machine
//!   can do. Re-exported from `wasmos-machine` because this crate is
//!   the natural home for the whole graph vocabulary.
//! * [`ResolvedGraph`] — what the resolver decided at pick time (§12).
//!   Moved here from `crates/resolver/src/system.rs` per the Phase 6
//!   move-note; resolver re-exports for backward compat.
//! * [`RunningGraph`]  — what is currently instantiated (§13.4).
//!
//! The union of the four is [`GraphSet`], the operator-inspection handle.
//! [`GraphSet::divergence`] compares resolved vs. running and returns
//! the mismatches — divergence-from-resolved is a first-class concept
//! per §13.
//!
//! Every non-trivial resolution decision is captured in a
//! [`ResolutionExplanation`] attached to its [`ResolvedNode`] at pick
//! time (§14). Recovery-after-the-fact is not a supported mode.
//!
//! ## What Phase 6 owns and does not own
//!
//! Phase 6 owns the *shape* of these graphs and the derivations that are
//! statically knowable (a running-graph stub mirroring the resolved
//! graph, divergence math over what we do know). Populating runtime
//! lifecycle info — real `NodeState`, dynamic loading counters, health
//! signals — lives with Phase 9 (control-plane handoff) and Phase 10
//! (introspection over CM). Every field that Phase 6 could not yet fill
//! originally carried a `TODO(Phase-6.N)` note against its Phase-9/10
//! populator. The `RunningGraph` populator API shipped in commit
//! `303c0f7`, wired through the reference orchestrator in `3d35e92`.
//!
//! This crate is `no_std` + `alloc`; it stays usable in the bootstrap
//! floor before the CM provider is selected.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;
use core::fmt::Write as _;

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, Requirement,
    RequirementClass,
};

// Re-export MachineGraph so downstream consumers (wasmos-init, wasmos-
// handoff, operator tooling) can pull the whole graph vocabulary from
// one crate.
pub use wasmos_machine::MachineGraph;

// ---------------------------------------------------------------------
// DesiredGraph — design §13.1
// ---------------------------------------------------------------------

/// The operator/config request as a first-class graph — "what did we
/// ask for" — per design §13.1.
///
/// Symmetric with the other three graphs (`Machine`, `Resolved`,
/// `Running`) so introspection and diffing surfaces treat every stage
/// uniformly. The resolver reads `requirements` verbatim; `policy` is a
/// free-form key/value bag carried through to the policy hook.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesiredGraph {
    /// The capability requirements the operator declared.
    pub requirements: Vec<Requirement>,
    /// Free-form policy bag (from `InitConfig.security_policy`,
    /// deployment overrides, etc.). Vocabulary is caller-defined.
    pub policy: BTreeMap<String, String>,
}

impl DesiredGraph {
    /// Empty desired graph. Useful as a builder starting point and for
    /// tests.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a `DesiredGraph` from `InitConfig` slices — the shapes are
    /// the ones `wasmos-init` (Phase 1) already emits, so this crate
    /// stays honest about its input without depending on `wasmos-init`
    /// directly (which would create a cycle).
    ///
    /// `desired_system` is consumed. `security_policy` is a slice of
    /// `(key, value)` pairs matching `InitConfig.security_policy`; it
    /// is cloned into the internal `BTreeMap`.
    #[must_use]
    pub fn from_init(
        desired_system: Vec<Requirement>,
        security_policy: &[(String, String)],
    ) -> Self {
        let mut policy = BTreeMap::new();
        for (k, v) in security_policy {
            policy.insert(k.clone(), v.clone());
        }
        Self {
            requirements: desired_system,
            policy,
        }
    }

    /// True iff no requirements were declared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.requirements.is_empty()
    }

    /// Render a shallow indented view for `wasmos graph --desired`.
    #[must_use]
    pub fn render_dmesg(&self) -> String {
        let mut out = String::new();
        out.push_str("desired-graph\n");
        if self.requirements.is_empty() {
            out.push_str("  (no requirements)\n");
        } else {
            for r in &self.requirements {
                let _ = writeln!(out, "  {} [{:?}]", r.capability, r.class);
            }
        }
        if !self.policy.is_empty() {
            out.push_str("policy\n");
            for (k, v) in &self.policy {
                let _ = writeln!(out, "  {k} = {v}");
            }
        }
        out
    }
}

// ---------------------------------------------------------------------
// ResolutionExplanation — design §14
// ---------------------------------------------------------------------

/// A structured record of *why* the resolver landed on a specific
/// provider — captured at pick time, not recovered after the fact
/// (design §14).
///
/// Every [`ResolvedNode`] carries one. `selection_reason` on the node
/// is the free-form prose summary; this struct is the machine-readable
/// counterpart that operator tooling and audit consumers cross-check.
///
/// `selected_provider` is `None` for explanations attached to nodes
/// where selection concluded but no provider was bound — Phase 6 does
/// not currently emit those (bound nodes always have a provider), but
/// the field is `Option` so a future policy that "records a null
/// decision" (e.g. `Forbidden` outcomes carrying explanations) can slot
/// in without a shape change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionExplanation {
    /// The capability under consideration.
    pub capability: CapabilityId,
    /// The class the requester used (`Required` / `Preferred` /
    /// `Optional` / `Forbidden`).
    pub requested_class: RequirementClass,
    /// The provider ultimately selected, if any.
    pub selected_provider: Option<ProviderId>,
    /// Free-form prose explanation — the same string as
    /// [`ResolvedNode::selection_reason`], denormalized here so an
    /// explanation is self-contained.
    pub reason: String,
    /// Providers that were considered and rejected, each with the
    /// reason (unmet prerequisites, policy denial, etc.).
    pub rejected_candidates: Vec<(ProviderId, String)>,
}

impl ResolutionExplanation {
    /// Convenience constructor.
    #[must_use]
    pub fn new(
        capability: CapabilityId,
        requested_class: RequirementClass,
        selected_provider: Option<ProviderId>,
        reason: impl Into<String>,
        rejected_candidates: Vec<(ProviderId, String)>,
    ) -> Self {
        Self {
            capability,
            requested_class,
            selected_provider,
            reason: reason.into(),
            rejected_candidates,
        }
    }
}

// ---------------------------------------------------------------------
// ResolvedGraph — design §12 (moved from crates/resolver/src/system.rs)
// ---------------------------------------------------------------------

/// A resolved binding — one capability, one chosen provider, plus the
/// diagnostics the boot subsystem records for operator introspection.
///
/// Moved here from `crates/resolver` per ADR-0006 §31 Phase 6; the
/// resolver re-exports the type from `system` for backward compat.
///
/// The `explanation` field is Phase-6 new: every resolved node carries
/// a structured [`ResolutionExplanation`] captured at pick time
/// (design §14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedNode {
    /// The capability this node satisfies.
    pub capability: CapabilityId,
    /// The provider selected.
    pub provider: Provider,
    /// Human-readable explanation of why this provider won. Denormalized
    /// into [`ResolutionExplanation::reason`] as well.
    pub selection_reason: String,
    /// Provenance of the selected provider (hoisted for quick access).
    pub provenance: ProviderProvenance,
    /// Trust set claimed by the provider (hoisted for quick access).
    pub trust_properties: ProviderTrust,
    /// Structured explanation of the pick — see [`ResolutionExplanation`].
    pub explanation: ResolutionExplanation,
}

/// A `Preferred` requirement that resolution could not satisfy. Recorded
/// so operator UX (design §24) can explain what got skipped and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveWarning {
    /// The capability the operator preferred.
    pub capability: CapabilityId,
    /// The class of the requirement that triggered the warning.
    pub class: RequirementClass,
    /// Human-readable diagnostic.
    pub message: String,
}

/// A requirement that was silently skipped (`Optional` unsatisfied, or
/// `Forbidden` with no matching provider). Kept in the graph purely for
/// introspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedRequirement {
    /// The capability that was not bound.
    pub capability: CapabilityId,
    /// The class that produced the skip.
    pub class: RequirementClass,
    /// Human-readable diagnostic.
    pub reason: String,
}

/// Full resolver output — the resolved node list plus non-fatal
/// diagnostics.
///
/// `nodes` is ordered by first-appearance in the input requirement list;
/// callers who need alphabetic ordering can `.sort_by`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedGraph {
    /// Bound capability → provider decisions.
    pub nodes: Vec<ResolvedNode>,
    /// Preferred requirements that could not be satisfied.
    pub warnings: Vec<ResolveWarning>,
    /// Optional / Forbidden requirements that produced no binding.
    pub skipped: Vec<SkippedRequirement>,
}

impl ResolvedGraph {
    /// Empty graph. Useful in tests and as a builder starting point.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// True iff a resolved node exists for `capability`.
    #[must_use]
    pub fn has(&self, capability: &CapabilityId) -> bool {
        self.nodes.iter().any(|n| &n.capability == capability)
    }

    /// The resolved provider for `capability`, if any.
    #[must_use]
    pub fn provider_for(&self, capability: &CapabilityId) -> Option<&Provider> {
        self.nodes
            .iter()
            .find(|n| &n.capability == capability)
            .map(|n| &n.provider)
    }

    /// The structured explanation for `capability`, if a node exists.
    #[must_use]
    pub fn explanation_for(
        &self,
        capability: &CapabilityId,
    ) -> Option<&ResolutionExplanation> {
        self.nodes
            .iter()
            .find(|n| &n.capability == capability)
            .map(|n| &n.explanation)
    }
}

/// Dump a resolved graph as a stable, human-legible string. Insertion
/// order preserved so operator-facing tools can diff two runs cleanly.
#[must_use]
pub fn render_graph(graph: &ResolvedGraph) -> String {
    let mut out = String::new();
    out.push_str("resolved-graph\n");
    if graph.nodes.is_empty() {
        out.push_str("  (no bindings)\n");
    } else {
        for n in &graph.nodes {
            let _ = writeln!(
                out,
                "  {} -> {} [{}]\n    why: {}",
                n.capability, n.provider.id, n.provenance, n.selection_reason
            );
        }
    }
    if !graph.warnings.is_empty() {
        out.push_str("warnings\n");
        for w in &graph.warnings {
            let _ = writeln!(out, "  {}: {}", w.capability, w.message);
        }
    }
    if !graph.skipped.is_empty() {
        out.push_str("skipped\n");
        for s in &graph.skipped {
            let _ = writeln!(out, "  {} ({:?}): {}", s.capability, s.class, s.reason);
        }
    }
    out
}

// ---------------------------------------------------------------------
// RunningGraph — design §13.4
// ---------------------------------------------------------------------

/// Stable identifier for a running node.
///
/// Phase 6 mints IDs deterministically from the capability id (see
/// [`RunningGraph::from_resolved_stub`]). Phase 9/10 will assign richer
/// ids that survive across re-resolutions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(String);

impl NodeId {
    /// Construct a node id. Restrictions match [`CapabilityId`] —
    /// non-empty, no whitespace — because ids show up in operator
    /// output.
    ///
    /// # Errors
    ///
    /// Returns [`NodeIdError`] if the id is empty or contains any
    /// whitespace.
    pub fn new(id: impl Into<String>) -> Result<Self, NodeIdError> {
        let id = id.into();
        if id.is_empty() {
            return Err(NodeIdError::Empty);
        }
        if id.chars().any(char::is_whitespace) {
            return Err(NodeIdError::Whitespace);
        }
        Ok(Self(id))
    }

    /// Borrow as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Errors from [`NodeId::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeIdError {
    /// The identifier was empty.
    Empty,
    /// The identifier contained a whitespace character.
    Whitespace,
}

impl fmt::Display for NodeIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("node id must not be empty"),
            Self::Whitespace => f.write_str("node id must not contain whitespace"),
        }
    }
}

/// Lifecycle state of a running node, per design §13.4.
///
/// Phase 6 populates `Absent` on every node (the resolver's plan has
/// not been executed yet); Phase 9/10 promotes nodes to `Healthy`,
/// `Degraded`, `Failed`, or `Replaced` as the control-plane learns
/// about them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeState {
    /// Node is running and self-reports healthy.
    Healthy,
    /// Node is running but degraded — reduced functionality.
    Degraded,
    /// Node was expected to be running and is not.
    Failed,
    /// A different provider is currently backing this capability than
    /// the one the resolver picked (design §13 divergence-from-resolved).
    Replaced,
    /// Not yet instantiated. Phase 6's default until Phase 9 populates
    /// real states.
    Absent,
}

impl fmt::Display for NodeState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
            Self::Replaced => "replaced",
            Self::Absent => "absent",
        })
    }
}

/// One currently-instantiated (or expected-instantiated) node.
///
/// Note the shape divergence from [`ResolvedNode`]: this carries a
/// [`ProviderId`] rather than the full [`Provider`] value. The provider
/// itself lives in the registry and in the [`ResolvedGraph`]; the
/// running graph only needs the id to name what is actually there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningNode {
    /// Stable node id (deterministic per Phase 6; richer in Phase 9+).
    pub id: NodeId,
    /// The capability this node satisfies.
    pub capability: CapabilityId,
    /// The provider currently backing it (may differ from what the
    /// resolver picked — see [`NodeState::Replaced`] and
    /// [`Divergence`]).
    pub provider: ProviderId,
    /// Lifecycle state.
    pub state: NodeState,
    /// Human-readable selection reason, denormalized from the
    /// resolver's decision for offline inspection.
    pub selection_reason: String,
    /// Provenance of the running provider.
    pub provenance: ProviderProvenance,
    /// Trust set the running provider claims.
    pub trust: ProviderTrust,
    /// Provider configuration in force.
    pub configuration: BTreeMap<String, String>,
}

/// The design §13.4 running graph: what is currently instantiated.
///
/// Phase 6 lands the shape. Phase-6.9 adds a real derivation from
/// [`ResolvedGraph`] at handoff time (every node starts
/// [`NodeState::Healthy`], `started_at_seq` stamped from the bootstrap
/// log) plus write-side mutators the control-plane orchestrator uses to
/// record subsequent lifecycle transitions. Phase-6.10 adds the
/// `system_nodes` / `system_edges` companion side, populated by
/// `record_component_*` / `record_capability_grant` for dynamic loading
/// events post-handoff.
///
/// The `from_resolved_stub` constructor is retained for callers that
/// build a pre-handoff `RunningGraph` (every node [`NodeState::Absent`]);
/// with Phase-6.9's semantics change, an Absent node whose capability
/// appears in the resolved graph now produces a [`DivergenceKind::Missing`]
/// entry — the stub therefore reads as "resolver planned N bindings,
/// none are up yet."
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunningGraph {
    /// One entry per running (or expected-running) node.
    pub nodes: Vec<RunningNode>,
    /// Bootstrap-log seq at which control-plane handoff completed.
    /// Zero on Phase-6 stubs — see the type-level docs.
    pub started_at_seq: u64,
    /// Companion "arbitrary system graph" nodes populated by Phase-6.10
    /// `record_component_*` mutators. Empty until an orchestrator starts
    /// recording dynamic loading events. Phase 10 projects these into
    /// the WIT introspection surface.
    pub system_nodes: Vec<SystemNode>,
    /// Companion edges populated by `record_component_replaced` and
    /// `record_capability_grant`. Empty until recording begins.
    pub system_edges: Vec<SystemEdge>,
}

impl RunningGraph {
    /// Empty running graph.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a pre-handoff stub `RunningGraph` mirroring `resolved`,
    /// with every node marked [`NodeState::Absent`] and
    /// `started_at_seq = 0`. The node id is deterministic — the
    /// capability id string — until Phase 9 mints richer ids.
    ///
    /// With Phase-6.9's divergence semantics, an Absent node whose
    /// capability appears in the resolved graph is reported as a
    /// [`DivergenceKind::Missing`] — the stub therefore reads as
    /// "resolver planned N bindings, none are up yet." Callers that
    /// want the "handed a running system, all healthy at t0" snapshot
    /// use [`Self::from_resolved_at_handoff`] instead.
    #[must_use]
    pub fn from_resolved_stub(resolved: &ResolvedGraph) -> Self {
        Self::mirror_resolved(resolved, NodeState::Absent, 0)
    }

    /// Phase-6.9: build the handoff-time `RunningGraph` from `resolved`.
    /// Every node starts [`NodeState::Healthy`] because the whole point
    /// of the handoff is "the boot floor is up and every foundational
    /// capability is currently satisfied by the provider the resolver
    /// picked." The orchestrator uses [`Self::mark_node`] /
    /// [`Self::mark_by_capability`] to record subsequent transitions.
    ///
    /// `started_at_seq` is stamped from the bootstrap log's next seq at
    /// the moment `perform_handoff` transitions — see
    /// `wasmos_handoff::perform_handoff` for the wire.
    #[must_use]
    pub fn from_resolved_at_handoff(
        resolved: &ResolvedGraph,
        started_at_seq: u64,
    ) -> Self {
        Self::mirror_resolved(resolved, NodeState::Healthy, started_at_seq)
    }

    // Shared node population for the two constructors. Private — the
    // asymmetry between "stub" and "handoff" is at the type-level, not
    // a knob callers should tune.
    fn mirror_resolved(
        resolved: &ResolvedGraph,
        state: NodeState,
        started_at_seq: u64,
    ) -> Self {
        let mut nodes = Vec::with_capacity(resolved.nodes.len());
        for n in &resolved.nodes {
            // capability ids are non-empty + whitespace-free by
            // construction, so this cannot fail. Keep the graceful
            // fallback so a future capability-id relaxation does not
            // panic here.
            let id = NodeId::new(n.capability.as_str())
                .unwrap_or_else(|_| NodeId(n.capability.to_string()));
            nodes.push(RunningNode {
                id,
                capability: n.capability.clone(),
                provider: n.provider.id.clone(),
                state,
                selection_reason: n.selection_reason.clone(),
                provenance: n.provenance,
                trust: n.trust_properties,
                configuration: n.provider.configuration.clone(),
            });
        }
        Self {
            nodes,
            started_at_seq,
            system_nodes: Vec::new(),
            system_edges: Vec::new(),
        }
    }

    /// Look up a running node by id.
    #[must_use]
    pub fn get(&self, id: &NodeId) -> Option<&RunningNode> {
        self.nodes.iter().find(|n| &n.id == id)
    }

    /// Phase-6.9: overwrite the lifecycle state of the node with `id`.
    /// Returns `true` iff a node was found and updated.
    ///
    /// Used by the control-plane orchestrator to record post-handoff
    /// transitions (`Healthy` → `Degraded`/`Failed`/`Replaced` etc).
    /// State transitions are unconstrained on purpose — the orchestrator
    /// is the authority on lifecycle; Phase 6 is the recording tape.
    pub fn mark_node(&mut self, id: &NodeId, state: NodeState) -> bool {
        for n in &mut self.nodes {
            if &n.id == id {
                n.state = state;
                return true;
            }
        }
        false
    }

    /// Phase-6.9: overwrite the lifecycle state of the node backing
    /// `cap`. Returns `true` iff a node was found and updated. When
    /// several nodes back the same capability (Phase 9+ multi-node
    /// scenarios), only the first is touched.
    pub fn mark_by_capability(&mut self, cap: &CapabilityId, state: NodeState) -> bool {
        for n in &mut self.nodes {
            if &n.capability == cap {
                n.state = state;
                return true;
            }
        }
        false
    }

    /// Read-only view of the companion system-node list. Empty until
    /// [`Self::record_component_loaded`] or the replaced variants have
    /// been called.
    #[must_use]
    pub fn system_nodes(&self) -> &[SystemNode] {
        &self.system_nodes
    }

    /// Read-only view of the companion system-edge list. Empty until
    /// [`Self::record_component_replaced`] or
    /// [`Self::record_capability_grant`] have been called.
    #[must_use]
    pub fn system_edges(&self) -> &[SystemEdge] {
        &self.system_edges
    }

    /// Phase-6.10: record a component load event. Appends `node` to the
    /// companion system-node list; if the id collides with an existing
    /// system node the old entry is replaced in-place so ordering is
    /// stable across load/reload cycles.
    ///
    /// This does NOT synthesize a [`RunningNode`] — the caller keeps
    /// capability-oriented lifecycle (which triggers divergence math)
    /// separate from the arbitrary-graph annotation this method feeds.
    /// A caller that wants both writes to both surfaces explicitly.
    pub fn record_component_loaded(&mut self, node: SystemNode) {
        if let Some(existing) = self.system_nodes.iter_mut().find(|n| n.id == node.id) {
            *existing = node;
        } else {
            self.system_nodes.push(node);
        }
    }

    /// Phase-6.10: record a component replacement. The `old` entry (if
    /// present) is removed from the system-node list, `new` is appended,
    /// and a [`SystemEdgeKind::Replaces`] edge is recorded from
    /// `new.id` → `old`. Idempotent: repeated calls with the same
    /// arguments produce the same graph state.
    pub fn record_component_replaced(&mut self, old: &NodeId, new: SystemNode) {
        // Drop the old node if we know it — a replacement whose "old"
        // was never loaded is still recorded (edge + new node) so
        // out-of-order event streams don't lose data.
        self.system_nodes.retain(|n| &n.id != old);
        let new_id = new.id.clone();
        self.record_component_loaded(new);
        let edge = SystemEdge {
            from: new_id,
            to: old.clone(),
            kind: SystemEdgeKind::Replaces,
            label: alloc::format!("replaces {old}"),
            attributes: Vec::new(),
        };
        if !self.system_edges.contains(&edge) {
            self.system_edges.push(edge);
        }
    }

    /// Phase-6.10: record a component failure. If a matching
    /// [`RunningNode`] exists, its state transitions to
    /// [`NodeState::Failed`] (so [`GraphSet::divergence`] flags it). A
    /// companion system-node entry is upserted with the failure reason
    /// stashed in `attributes` under the `failure.reason` key.
    ///
    /// Returns `true` iff a running node was found and its state
    /// transitioned. The system-node upsert always happens.
    pub fn record_component_failed(&mut self, node: &NodeId, reason: &str) -> bool {
        let transitioned = self.mark_node(node, NodeState::Failed);
        let sys_node = SystemNode {
            id: node.clone(),
            kind: SystemNodeKind::RunningInstance,
            label: alloc::format!("failed: {reason}"),
            attributes: alloc::vec![(String::from("failure.reason"), reason.to_string())],
        };
        self.record_component_loaded(sys_node);
        transitioned
    }

    /// Phase-6.10: record a runtime capability grant from `from` to
    /// `to` for `cap`. Idempotent — a duplicate grant is deduped so the
    /// system-edge list stays operator-legible.
    pub fn record_capability_grant(
        &mut self,
        from: &NodeId,
        to: &NodeId,
        cap: &CapabilityId,
    ) {
        let edge = SystemEdge {
            from: from.clone(),
            to: to.clone(),
            kind: SystemEdgeKind::CapabilityGrant,
            label: alloc::format!("grants {cap}"),
            attributes: alloc::vec![(
                String::from("capability"),
                cap.as_str().to_string(),
            )],
        };
        if !self.system_edges.contains(&edge) {
            self.system_edges.push(edge);
        }
    }

    /// Render a shallow indented view for `wasmos graph --running`.
    #[must_use]
    pub fn render_dmesg(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "running-graph (started_at_seq = {})",
            self.started_at_seq
        );
        if self.nodes.is_empty() {
            out.push_str("  (no nodes)\n");
        } else {
            for n in &self.nodes {
                let _ = writeln!(
                    out,
                    "  {} : {} -> {} [{}] ({})",
                    n.id, n.capability, n.provider, n.state, n.provenance
                );
            }
        }
        out
    }
}

// ---------------------------------------------------------------------
// SystemNode / SystemEdge — design §12 schema shells
// ---------------------------------------------------------------------

/// A node in the arbitrary system graph the design's §12 introspection
/// surface talks about.
///
/// Phase-6.10 promotes the Phase-6 shell into a concrete shape:
/// stable id, categorical [`SystemNodeKind`], free-form label, and a
/// key/value `attributes` bag for callers that want to stash
/// dynamic-loading metadata (component URL, failure reason, etc.)
/// without extending the enum every time. Phase 10 projects this into
/// the WIT introspection surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemNode {
    /// Stable id for this node inside the system graph.
    pub id: NodeId,
    /// What this node represents — a capability, a provider, a
    /// machine-feature axis, a dynamically loaded component, etc.
    pub kind: SystemNodeKind,
    /// Free-form label used by operator UX. Not consumed by the
    /// introspection API.
    pub label: String,
    /// Key/value bag for annotation the enum shouldn't grow to carry —
    /// component URLs, failure reasons, replacement rationale. Ordering
    /// is caller-controlled; render surfaces sort on demand.
    pub attributes: Vec<(String, String)>,
}

impl SystemNode {
    /// Convenience constructor with an empty attribute bag.
    #[must_use]
    pub fn new(id: NodeId, kind: SystemNodeKind, label: impl Into<String>) -> Self {
        Self {
            id,
            kind,
            label: label.into(),
            attributes: Vec::new(),
        }
    }

    /// Append one attribute pair (chainable).
    #[must_use]
    pub fn with_attribute(
        mut self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.attributes.push((key.into(), value.into()));
        self
    }
}

/// The categorical shape of a [`SystemNode`]. Phase-6.10 lists the axes
/// the design names plus the two Phase-9-onwards additions
/// ([`Self::Component`], [`Self::ReplacedInstance`]) needed to record
/// dynamic loading events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemNodeKind {
    /// A machine-graph axis (feature, host interface, constraint).
    MachineAxis,
    /// A declared capability.
    Capability,
    /// A registered provider.
    Provider,
    /// A running node from the [`RunningGraph`].
    RunningInstance,
    /// A component loaded dynamically post-handoff. Distinct from
    /// [`Self::RunningInstance`] because the resolver's plan does not
    /// mention it and divergence math treats it as unexpected.
    Component,
    /// The successor node after a component was replaced. Emitted by
    /// [`RunningGraph::record_component_replaced`] alongside the
    /// [`SystemEdgeKind::Replaces`] edge.
    ReplacedInstance,
}

/// An edge in the arbitrary system graph.
///
/// Phase-6.10 promotes the Phase-6 shell with a categorical
/// [`SystemEdgeKind`] and an attribute bag; the free-form `label`
/// remains for operator UX.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemEdge {
    /// Source node id.
    pub from: NodeId,
    /// Target node id.
    pub to: NodeId,
    /// Categorical kind — `Provides`, `Requires`, `Replaces`,
    /// `CapabilityGrant`, etc.
    pub kind: SystemEdgeKind,
    /// Human-readable label for the relation. Written by the recorder;
    /// operator UX consumes it verbatim.
    pub label: String,
    /// Key/value annotation bag — mirrors [`SystemNode::attributes`].
    pub attributes: Vec<(String, String)>,
}

impl SystemEdge {
    /// Convenience constructor with an empty attribute bag.
    #[must_use]
    pub fn new(
        from: NodeId,
        to: NodeId,
        kind: SystemEdgeKind,
        label: impl Into<String>,
    ) -> Self {
        Self {
            from,
            to,
            kind,
            label: label.into(),
            attributes: Vec::new(),
        }
    }
}

/// Categorical kinds of edges in the system graph. Phase-6.10 names
/// the axes the design's §12 introspection surface talks about plus the
/// two Phase-9-onwards additions ([`Self::Replaces`],
/// [`Self::CapabilityGrant`]) needed to record dynamic loading events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEdgeKind {
    /// `from` provides `to` — provider → capability.
    Provides,
    /// `from` requires `to` — provider → capability dependency.
    Requires,
    /// `from` instantiates `to` — parent-component → child-component.
    Instantiates,
    /// `from` diverges from `to` — post-handoff running node → the
    /// resolver's original binding.
    DivergesFrom,
    /// `from` replaces `to` — successor → predecessor after a
    /// component swap. Emitted by
    /// [`RunningGraph::record_component_replaced`].
    Replaces,
    /// `from` granted capability at `to` — granter → grantee. Emitted
    /// by [`RunningGraph::record_capability_grant`]; the capability id
    /// is stored on `attributes["capability"]`.
    CapabilityGrant,
}

// ---------------------------------------------------------------------
// GraphSet — the unified handle
// ---------------------------------------------------------------------

/// The four graphs together, per the design's §13 lifecycle.
///
/// Operator inspection surfaces (design §23-§24) consume `GraphSet`
/// rather than pulling the four graphs individually — the whole point
/// of naming them uniformly is so tooling has one handle for
/// diff / audit / rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphSet {
    /// What was asked for.
    pub desired: DesiredGraph,
    /// What the machine can do.
    pub machine: MachineGraph,
    /// What the resolver decided.
    pub resolved: ResolvedGraph,
    /// What is currently instantiated.
    pub running: RunningGraph,
}

impl GraphSet {
    /// Assemble a `GraphSet` from the four component graphs.
    #[must_use]
    pub fn new(
        desired: DesiredGraph,
        machine: MachineGraph,
        resolved: ResolvedGraph,
        running: RunningGraph,
    ) -> Self {
        Self {
            desired,
            machine,
            resolved,
            running,
        }
    }

    /// Look up a [`ResolutionExplanation`] for a running node. Returns
    /// `None` if `node_id` is unknown, or if the underlying capability
    /// has no corresponding resolved node (which means the running
    /// node is truly divergent — Phase 9 territory).
    ///
    /// Returns a clone so downstream callers do not have to hold onto
    /// a borrow of the `GraphSet`.
    #[must_use]
    pub fn explain(&self, node_id: &NodeId) -> Option<ResolutionExplanation> {
        let running = self.running.get(node_id)?;
        self.resolved
            .explanation_for(&running.capability)
            .cloned()
    }

    /// List every mismatch between the resolved and running graphs.
    ///
    /// Divergence-from-resolved is a first-class concept in design §13:
    /// operators need to see that a Replaced provider is running, that
    /// a resolved capability is Absent, or that a running node was not
    /// in the resolver's plan at all. Phase 6 computes the shape of
    /// this comparison; Phase 9 populates the running graph with the
    /// real states that make the comparison meaningful.
    #[must_use]
    pub fn divergence(&self) -> Vec<Divergence> {
        let mut out = Vec::new();

        // Resolved-but-missing / provider-mismatch / unhealthy.
        for r in &self.resolved.nodes {
            match self
                .running
                .nodes
                .iter()
                .find(|rn| rn.capability == r.capability)
            {
                None => out.push(Divergence {
                    capability: r.capability.clone(),
                    kind: DivergenceKind::Missing,
                    detail: alloc::format!(
                        "resolved to `{}` but no running node bound",
                        r.provider.id
                    ),
                }),
                Some(rn) => {
                    if rn.provider != r.provider.id {
                        out.push(Divergence {
                            capability: r.capability.clone(),
                            kind: DivergenceKind::ProviderMismatch,
                            detail: alloc::format!(
                                "resolver picked `{}`, running `{}`",
                                r.provider.id, rn.provider
                            ),
                        });
                    }
                    match rn.state {
                        NodeState::Degraded | NodeState::Failed => {
                            out.push(Divergence {
                                capability: r.capability.clone(),
                                kind: DivergenceKind::Unhealthy,
                                detail: alloc::format!(
                                    "running node `{}` in state {}",
                                    rn.id, rn.state
                                ),
                            });
                        }
                        NodeState::Replaced => {
                            // A `Replaced` node is already covered by
                            // the ProviderMismatch branch above when
                            // the provider ids disagree; if they
                            // agree it is still divergent because the
                            // node self-reports as replaced.
                            if rn.provider == r.provider.id {
                                out.push(Divergence {
                                    capability: r.capability.clone(),
                                    kind: DivergenceKind::Unhealthy,
                                    detail: alloc::format!(
                                        "running node `{}` self-reports Replaced",
                                        rn.id
                                    ),
                                });
                            }
                        }
                        NodeState::Absent => {
                            // Phase-6.9: with `from_resolved_at_handoff`
                            // starting every node Healthy, an Absent
                            // node against a resolved plan means
                            // "expected running, isn't" — a Missing
                            // divergence. Callers that specifically
                            // want the pre-handoff Absent baseline get
                            // this flagged, which is accurate: nothing
                            // has been handed off yet.
                            out.push(Divergence {
                                capability: r.capability.clone(),
                                kind: DivergenceKind::Missing,
                                detail: alloc::format!(
                                    "running node `{}` is Absent (expected running)",
                                    rn.id
                                ),
                            });
                        }
                        NodeState::Healthy => {}
                    }
                }
            }
        }

        // Running-but-not-resolved.
        for rn in &self.running.nodes {
            if !self.resolved.has(&rn.capability) {
                out.push(Divergence {
                    capability: rn.capability.clone(),
                    kind: DivergenceKind::Unexpected,
                    detail: alloc::format!(
                        "running node `{}` (provider `{}`) has no resolved binding",
                        rn.id, rn.provider
                    ),
                });
            }
        }

        out
    }

    /// Dump all four graphs plus divergence as a single `dmesg`-style
    /// string. Ordering is stable so diffs across runs are meaningful.
    #[must_use]
    pub fn render_dmesg(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.desired.render_dmesg());
        out.push('\n');
        out.push_str(&self.machine.render());
        out.push('\n');
        out.push_str(&render_graph(&self.resolved));
        out.push('\n');
        out.push_str(&self.running.render_dmesg());
        let d = self.divergence();
        if !d.is_empty() {
            out.push_str("divergence\n");
            for entry in d {
                let _ = writeln!(
                    out,
                    "  {} ({:?}): {}",
                    entry.capability, entry.kind, entry.detail
                );
            }
        }
        out
    }
}

/// One mismatch between the [`ResolvedGraph`] and [`RunningGraph`].
///
/// See [`GraphSet::divergence`] for the categories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divergence {
    /// The capability the mismatch attaches to.
    pub capability: CapabilityId,
    /// Categorical kind.
    pub kind: DivergenceKind,
    /// Human-readable detail.
    pub detail: String,
}

/// The categorical kinds of divergence-from-resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DivergenceKind {
    /// Resolver bound a provider but the running graph has no node for
    /// this capability.
    Missing,
    /// The running graph has a node for this capability that the
    /// resolver did not plan for.
    Unexpected,
    /// The running provider is not the one the resolver picked.
    ProviderMismatch,
    /// The running node is Degraded / Failed / self-reports Replaced.
    Unhealthy,
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use wasmos_capability::{
        Capability, Provider, ProviderId, ProviderProvenance, ProviderTrust, Requirement,
        TrustProperty,
    };
    use wasmos_machine::{BootstrapCapabilities, WasmFeature};

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    fn pid(id: &str) -> ProviderId {
        ProviderId::new(id).unwrap()
    }

    fn mock_provider(id: &str, cap_id: &str, prov: ProviderProvenance) -> Provider {
        Provider::new(pid(id), cap(cap_id), prov)
    }

    fn mock_resolved(bindings: &[(&str, &str, ProviderProvenance)]) -> ResolvedGraph {
        let mut g = ResolvedGraph::new();
        for (cap_id, prov_id, prov) in bindings {
            let provider = mock_provider(prov_id, cap_id, *prov);
            let explanation = ResolutionExplanation::new(
                cap(cap_id),
                RequirementClass::Required,
                Some(pid(prov_id)),
                alloc::format!("test pick {prov_id} for {cap_id}"),
                Vec::new(),
            );
            g.nodes.push(ResolvedNode {
                capability: cap(cap_id),
                provider: provider.clone(),
                selection_reason: explanation.reason.clone(),
                provenance: provider.provenance,
                trust_properties: provider.trust,
                explanation,
            });
        }
        g
    }

    // -----------------------------------------------------------------
    // DesiredGraph
    // -----------------------------------------------------------------

    #[test]
    fn desired_graph_from_init_config_shape() {
        let requirements = vec![
            Requirement::required(cap("component-model")),
            Requirement::preferred(cap("telemetry")),
        ];
        let policy = vec![
            (String::from("audit"), String::from("strict")),
            (String::from("boot.rollback"), String::from("off")),
        ];
        let d = DesiredGraph::from_init(requirements, &policy);
        assert_eq!(d.requirements.len(), 2);
        assert_eq!(d.policy.get("audit").map(String::as_str), Some("strict"));
        assert_eq!(
            d.policy.get("boot.rollback").map(String::as_str),
            Some("off")
        );
        assert!(!d.is_empty());
    }

    #[test]
    fn desired_graph_dmesg_contains_requirements() {
        let d = DesiredGraph::from_init(
            vec![Requirement::required(cap("component-model"))],
            &[(String::from("mode"), String::from("strict"))],
        );
        let out = d.render_dmesg();
        assert!(out.contains("desired-graph"));
        assert!(out.contains("component-model"));
        assert!(out.contains("Required"));
        assert!(out.contains("mode = strict"));
    }

    // -----------------------------------------------------------------
    // RunningGraph
    // -----------------------------------------------------------------

    #[test]
    fn running_graph_stub_mirrors_resolved_with_absent_state() {
        let resolved = mock_resolved(&[
            ("component-model", "wasmtime-native-cm", ProviderProvenance::RuntimeNative),
            ("audit-log", "wasmos-audit-log", ProviderProvenance::WasmosService),
        ]);
        let running = RunningGraph::from_resolved_stub(&resolved);
        assert_eq!(running.started_at_seq, 0);
        assert_eq!(running.nodes.len(), 2);
        assert!(running.nodes.iter().all(|n| n.state == NodeState::Absent));
        assert_eq!(running.nodes[0].id.as_str(), "component-model");
        assert_eq!(running.nodes[0].provider.as_str(), "wasmtime-native-cm");
        assert_eq!(
            running.nodes[1].provenance,
            ProviderProvenance::WasmosService
        );
    }

    #[test]
    fn running_graph_get_by_id() {
        let resolved = mock_resolved(&[(
            "component-model",
            "wasmtime-native-cm",
            ProviderProvenance::RuntimeNative,
        )]);
        let running = RunningGraph::from_resolved_stub(&resolved);
        let id = NodeId::new("component-model").unwrap();
        assert!(running.get(&id).is_some());
        let missing = NodeId::new("unknown").unwrap();
        assert!(running.get(&missing).is_none());
    }

    #[test]
    fn node_id_validation() {
        assert_eq!(NodeId::new(""), Err(NodeIdError::Empty));
        assert_eq!(NodeId::new("a b"), Err(NodeIdError::Whitespace));
        assert!(NodeId::new("component-model").is_ok());
    }

    // -----------------------------------------------------------------
    // ResolutionExplanation
    // -----------------------------------------------------------------

    #[test]
    fn resolution_explanation_carries_rejected_candidates() {
        let ex = ResolutionExplanation::new(
            cap("component-model"),
            RequirementClass::Required,
            Some(pid("wasmcm-runtime-guest")),
            "picked wasmcm; native-cm rejected",
            vec![
                (
                    pid("wasmtime-native-cm"),
                    String::from("needs [wasm.native-component-model]"),
                ),
            ],
        );
        assert_eq!(ex.requested_class, RequirementClass::Required);
        assert_eq!(
            ex.selected_provider.as_ref().map(ProviderId::as_str),
            Some("wasmcm-runtime-guest")
        );
        assert_eq!(ex.rejected_candidates.len(), 1);
        assert!(ex.rejected_candidates[0]
            .1
            .contains("wasm.native-component-model"));
    }

    #[test]
    fn resolved_graph_exposes_explanation_via_lookup() {
        let g = mock_resolved(&[(
            "audit-log",
            "wasmos-audit-log",
            ProviderProvenance::WasmosService,
        )]);
        let ex = g.explanation_for(&cap("audit-log")).unwrap();
        assert_eq!(ex.capability, cap("audit-log"));
        assert_eq!(
            ex.selected_provider.as_ref().map(ProviderId::as_str),
            Some("wasmos-audit-log")
        );
        assert!(g.explanation_for(&cap("unknown")).is_none());
    }

    // -----------------------------------------------------------------
    // GraphSet
    // -----------------------------------------------------------------

    fn mock_machine() -> MachineGraph {
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        MachineGraph::from_capabilities("test-runtime", None, &caps)
    }

    #[test]
    fn graph_set_new_and_explain_round_trip() {
        let resolved = mock_resolved(&[(
            "component-model",
            "wasmtime-native-cm",
            ProviderProvenance::RuntimeNative,
        )]);
        let running = RunningGraph::from_resolved_stub(&resolved);
        let set = GraphSet::new(
            DesiredGraph::new(),
            mock_machine(),
            resolved,
            running,
        );

        let id = NodeId::new("component-model").unwrap();
        let ex = set.explain(&id).expect("running node has an explanation");
        assert_eq!(ex.capability, cap("component-model"));
    }

    #[test]
    fn graph_set_divergence_empty_when_running_mirrors_resolved_and_all_healthy() {
        let resolved = mock_resolved(&[(
            "component-model",
            "wasmtime-native-cm",
            ProviderProvenance::RuntimeNative,
        )]);
        let mut running = RunningGraph::from_resolved_stub(&resolved);
        // Promote to Healthy for this test — Phase 6's Absent baseline
        // is intentionally silent (see divergence() body).
        for n in &mut running.nodes {
            n.state = NodeState::Healthy;
        }
        let set = GraphSet::new(DesiredGraph::new(), mock_machine(), resolved, running);
        assert!(set.divergence().is_empty());
    }

    #[test]
    fn graph_set_divergence_flags_missing_and_unexpected() {
        let resolved = mock_resolved(&[
            ("component-model", "wasmtime-native-cm", ProviderProvenance::RuntimeNative),
            ("audit-log", "wasmos-audit-log", ProviderProvenance::WasmosService),
        ]);
        // Running: audit-log missing, plus an unexpected extra node.
        let running = RunningGraph {
            nodes: vec![
                RunningNode {
                    id: NodeId::new("component-model").unwrap(),
                    capability: cap("component-model"),
                    provider: pid("wasmtime-native-cm"),
                    state: NodeState::Healthy,
                    selection_reason: String::from("test"),
                    provenance: ProviderProvenance::RuntimeNative,
                    trust: ProviderTrust::empty(),
                    configuration: BTreeMap::new(),
                },
                RunningNode {
                    id: NodeId::new("telemetry").unwrap(),
                    capability: cap("telemetry"),
                    provider: pid("collector"),
                    state: NodeState::Healthy,
                    selection_reason: String::from("out-of-band injection"),
                    provenance: ProviderProvenance::HostNative,
                    trust: ProviderTrust::empty(),
                    configuration: BTreeMap::new(),
                },
            ],
            started_at_seq: 42,
            system_nodes: Vec::new(),
            system_edges: Vec::new(),
        };
        let set = GraphSet::new(DesiredGraph::new(), mock_machine(), resolved, running);
        let d = set.divergence();

        // audit-log Missing, telemetry Unexpected.
        assert_eq!(d.len(), 2);
        let kinds: Vec<DivergenceKind> = d.iter().map(|x| x.kind).collect();
        assert!(kinds.contains(&DivergenceKind::Missing));
        assert!(kinds.contains(&DivergenceKind::Unexpected));
    }

    #[test]
    fn graph_set_divergence_flags_provider_mismatch_and_unhealthy() {
        let resolved = mock_resolved(&[(
            "component-model",
            "wasmtime-native-cm",
            ProviderProvenance::RuntimeNative,
        )]);
        let running = RunningGraph {
            nodes: vec![RunningNode {
                id: NodeId::new("component-model").unwrap(),
                capability: cap("component-model"),
                // Provider mismatch.
                provider: pid("wasmcm-runtime-guest"),
                // Also unhealthy.
                state: NodeState::Degraded,
                selection_reason: String::from("test"),
                provenance: ProviderProvenance::Synthesized,
                trust: ProviderTrust::only(TrustProperty::SoftwareBacked),
                configuration: BTreeMap::new(),
            }],
            started_at_seq: 7,
            system_nodes: Vec::new(),
            system_edges: Vec::new(),
        };
        let set = GraphSet::new(DesiredGraph::new(), mock_machine(), resolved, running);
        let d = set.divergence();
        assert_eq!(d.len(), 2);
        assert!(d.iter().any(|x| x.kind == DivergenceKind::ProviderMismatch));
        assert!(d.iter().any(|x| x.kind == DivergenceKind::Unhealthy));
    }

    #[test]
    fn graph_set_render_dmesg_includes_all_four_graphs() {
        let resolved = mock_resolved(&[(
            "component-model",
            "wasmtime-native-cm",
            ProviderProvenance::RuntimeNative,
        )]);
        let running = RunningGraph::from_resolved_stub(&resolved);
        let set = GraphSet::new(
            DesiredGraph::from_init(
                vec![Requirement::required(cap("component-model"))],
                &[],
            ),
            mock_machine(),
            resolved,
            running,
        );
        let out = set.render_dmesg();
        assert!(out.contains("desired-graph"));
        assert!(out.contains("machine"));
        assert!(out.contains("resolved-graph"));
        assert!(out.contains("running-graph"));
    }

    // -----------------------------------------------------------------
    // System schema shells
    // -----------------------------------------------------------------

    #[test]
    fn system_node_and_edge_shells_construct() {
        let a = SystemNode::new(
            NodeId::new("cap:component-model").unwrap(),
            SystemNodeKind::Capability,
            "component-model",
        );
        let b = SystemNode::new(
            NodeId::new("prov:wasmtime-native-cm").unwrap(),
            SystemNodeKind::Provider,
            "wasmtime-native-cm",
        )
        .with_attribute("provenance", "runtime-native");
        let e = SystemEdge::new(
            b.id.clone(),
            a.id.clone(),
            SystemEdgeKind::Provides,
            "provides",
        );
        assert_eq!(a.kind, SystemNodeKind::Capability);
        assert_eq!(b.kind, SystemNodeKind::Provider);
        assert_eq!(e.kind, SystemEdgeKind::Provides);
        assert_eq!(e.label, "provides");
        assert_eq!(
            b.attributes,
            vec![(String::from("provenance"), String::from("runtime-native"))],
        );
    }

    // -----------------------------------------------------------------
    // render_graph (moved from resolver)
    // -----------------------------------------------------------------

    #[test]
    fn render_graph_produces_stable_output() {
        let g = mock_resolved(&[(
            "component-model",
            "wasmtime-native-cm",
            ProviderProvenance::RuntimeNative,
        )]);
        let out = render_graph(&g);
        assert!(out.contains("resolved-graph"));
        assert!(out.contains("component-model"));
        assert!(out.contains("wasmtime-native-cm"));
        assert!(out.contains("runtime-native"));
    }

    // -----------------------------------------------------------------
    // Phase-6.9 — from_resolved_at_handoff, mark_node, mark_by_capability,
    // divergence-per-NodeState.
    // -----------------------------------------------------------------

    #[test]
    fn from_resolved_at_handoff_starts_every_node_healthy_with_stamped_seq() {
        let resolved = mock_resolved(&[
            (
                "component-model",
                "wasmtime-native-cm",
                ProviderProvenance::RuntimeNative,
            ),
            ("audit-log", "wasmos-audit-log", ProviderProvenance::WasmosService),
        ]);
        let running = RunningGraph::from_resolved_at_handoff(&resolved, 123);
        assert_eq!(running.started_at_seq, 123);
        assert_eq!(running.nodes.len(), 2);
        assert!(running.nodes.iter().all(|n| n.state == NodeState::Healthy));
        // System-side companion is empty until dynamic loading events fire.
        assert!(running.system_nodes().is_empty());
        assert!(running.system_edges().is_empty());
    }

    #[test]
    fn mark_node_transitions_state_and_reports_hit() {
        let resolved = mock_resolved(&[(
            "component-model",
            "wasmtime-native-cm",
            ProviderProvenance::RuntimeNative,
        )]);
        let mut running = RunningGraph::from_resolved_at_handoff(&resolved, 1);
        let id = NodeId::new("component-model").unwrap();
        assert!(running.mark_node(&id, NodeState::Degraded));
        assert_eq!(running.get(&id).unwrap().state, NodeState::Degraded);
        // Unknown id returns false without mutating.
        let unknown = NodeId::new("nonesuch").unwrap();
        assert!(!running.mark_node(&unknown, NodeState::Failed));
        assert_eq!(running.get(&id).unwrap().state, NodeState::Degraded);
    }

    #[test]
    fn mark_by_capability_targets_first_matching_node() {
        let resolved = mock_resolved(&[(
            "audit-log",
            "wasmos-audit-log",
            ProviderProvenance::WasmosService,
        )]);
        let mut running = RunningGraph::from_resolved_at_handoff(&resolved, 5);
        assert!(running.mark_by_capability(&cap("audit-log"), NodeState::Failed));
        assert_eq!(running.nodes[0].state, NodeState::Failed);
        assert!(!running.mark_by_capability(&cap("missing-cap"), NodeState::Healthy));
    }

    // One test per `NodeState` → divergence-or-not axis. Post-Phase-6.9,
    // `Healthy` is silent, everything else lights up (Absent → Missing,
    // Degraded/Failed → Unhealthy, Replaced with matching provider →
    // Unhealthy).
    #[test]
    fn divergence_reports_one_entry_per_node_state_axis() {
        let resolved = mock_resolved(&[(
            "cap-a",
            "prov-a",
            ProviderProvenance::HostNative,
        )]);
        let id = NodeId::new("cap-a").unwrap();

        // Healthy — silent.
        let mut running = RunningGraph::from_resolved_at_handoff(&resolved, 1);
        running.mark_node(&id, NodeState::Healthy);
        let set = GraphSet::new(
            DesiredGraph::new(),
            mock_machine(),
            resolved.clone(),
            running,
        );
        assert!(set.divergence().is_empty(), "Healthy must not diverge");

        // Absent — Missing.
        let mut running = RunningGraph::from_resolved_at_handoff(&resolved, 1);
        running.mark_node(&id, NodeState::Absent);
        let set = GraphSet::new(
            DesiredGraph::new(),
            mock_machine(),
            resolved.clone(),
            running,
        );
        let d = set.divergence();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, DivergenceKind::Missing);

        // Degraded — Unhealthy.
        let mut running = RunningGraph::from_resolved_at_handoff(&resolved, 1);
        running.mark_node(&id, NodeState::Degraded);
        let set = GraphSet::new(
            DesiredGraph::new(),
            mock_machine(),
            resolved.clone(),
            running,
        );
        let d = set.divergence();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, DivergenceKind::Unhealthy);

        // Failed — Unhealthy.
        let mut running = RunningGraph::from_resolved_at_handoff(&resolved, 1);
        running.mark_node(&id, NodeState::Failed);
        let set = GraphSet::new(
            DesiredGraph::new(),
            mock_machine(),
            resolved.clone(),
            running,
        );
        let d = set.divergence();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, DivergenceKind::Unhealthy);

        // Replaced (with matching provider) — Unhealthy (self-report).
        let mut running = RunningGraph::from_resolved_at_handoff(&resolved, 1);
        running.mark_node(&id, NodeState::Replaced);
        let set = GraphSet::new(
            DesiredGraph::new(),
            mock_machine(),
            resolved,
            running,
        );
        let d = set.divergence();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, DivergenceKind::Unhealthy);
    }

    #[test]
    fn from_resolved_stub_reads_as_all_missing_post_phase_6_9() {
        // The pre-handoff stub says "nothing has been handed off yet".
        // Post-Phase-6.9, that shows up as one Missing entry per
        // resolved capability — which is the honest reading.
        let resolved = mock_resolved(&[
            (
                "component-model",
                "wasmtime-native-cm",
                ProviderProvenance::RuntimeNative,
            ),
            ("audit-log", "wasmos-audit-log", ProviderProvenance::WasmosService),
        ]);
        let running = RunningGraph::from_resolved_stub(&resolved);
        let set = GraphSet::new(
            DesiredGraph::new(),
            mock_machine(),
            resolved,
            running,
        );
        let d = set.divergence();
        assert_eq!(d.len(), 2);
        assert!(d.iter().all(|x| x.kind == DivergenceKind::Missing));
    }

    // -----------------------------------------------------------------
    // Phase-6.10 — record_component_loaded / replaced / failed +
    // record_capability_grant.
    // -----------------------------------------------------------------

    #[test]
    fn record_component_loaded_appends_and_upserts() {
        let mut running = RunningGraph::new();
        let a = SystemNode::new(
            NodeId::new("cmp-a").unwrap(),
            SystemNodeKind::Component,
            "component a",
        )
        .with_attribute("url", "wasm://a");
        let b = SystemNode::new(
            NodeId::new("cmp-b").unwrap(),
            SystemNodeKind::Component,
            "component b",
        );
        running.record_component_loaded(a.clone());
        running.record_component_loaded(b);
        assert_eq!(running.system_nodes().len(), 2);
        // Re-loading the same id upserts, ordering stable.
        let a2 = SystemNode::new(
            NodeId::new("cmp-a").unwrap(),
            SystemNodeKind::Component,
            "component a v2",
        );
        running.record_component_loaded(a2);
        assert_eq!(running.system_nodes().len(), 2);
        assert_eq!(running.system_nodes()[0].label, "component a v2");
    }

    #[test]
    fn record_component_replaced_drops_old_and_records_edge() {
        let mut running = RunningGraph::new();
        let old_id = NodeId::new("cmp-old").unwrap();
        let old = SystemNode::new(
            old_id.clone(),
            SystemNodeKind::Component,
            "old",
        );
        let new_id = NodeId::new("cmp-new").unwrap();
        let new = SystemNode::new(
            new_id.clone(),
            SystemNodeKind::ReplacedInstance,
            "new",
        );
        running.record_component_loaded(old);
        running.record_component_replaced(&old_id, new);
        assert_eq!(running.system_nodes().len(), 1);
        assert_eq!(running.system_nodes()[0].id, new_id);
        assert_eq!(running.system_edges().len(), 1);
        assert_eq!(running.system_edges()[0].kind, SystemEdgeKind::Replaces);
        // Idempotent: repeating the same replace yields no new edge.
        let new_again = SystemNode::new(
            new_id.clone(),
            SystemNodeKind::ReplacedInstance,
            "new",
        );
        running.record_component_replaced(&old_id, new_again);
        assert_eq!(running.system_edges().len(), 1);
    }

    #[test]
    fn record_component_failed_transitions_running_state_and_annotates() {
        let resolved = mock_resolved(&[(
            "audit-log",
            "wasmos-audit-log",
            ProviderProvenance::WasmosService,
        )]);
        let mut running = RunningGraph::from_resolved_at_handoff(&resolved, 10);
        let id = NodeId::new("audit-log").unwrap();
        assert!(running.record_component_failed(&id, "disk full"));
        assert_eq!(running.get(&id).unwrap().state, NodeState::Failed);
        // System-node annotation captured the reason.
        let annotated = running
            .system_nodes()
            .iter()
            .find(|n| n.id == id)
            .expect("failure recorded on system-node side");
        assert!(annotated
            .attributes
            .iter()
            .any(|(k, v)| k == "failure.reason" && v == "disk full"));

        // Divergence math flags the failed node.
        let set = GraphSet::new(
            DesiredGraph::new(),
            mock_machine(),
            resolved,
            running,
        );
        let d = set.divergence();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, DivergenceKind::Unhealthy);
    }

    #[test]
    fn record_component_failed_reports_false_when_no_running_node() {
        let mut running = RunningGraph::new();
        let id = NodeId::new("orphan").unwrap();
        // No RunningNode exists — transition returns false; system-node
        // side still records the failure.
        assert!(!running.record_component_failed(&id, "oom"));
        assert_eq!(running.system_nodes().len(), 1);
    }

    #[test]
    fn record_capability_grant_dedupes_and_stashes_capability_attribute() {
        let mut running = RunningGraph::new();
        let from = NodeId::new("cmp-a").unwrap();
        let to = NodeId::new("cmp-b").unwrap();
        running.record_capability_grant(&from, &to, &cap("wasi.filesystem"));
        running.record_capability_grant(&from, &to, &cap("wasi.filesystem"));
        // Duplicate deduped.
        assert_eq!(running.system_edges().len(), 1);
        let e = &running.system_edges()[0];
        assert_eq!(e.kind, SystemEdgeKind::CapabilityGrant);
        assert!(e
            .attributes
            .iter()
            .any(|(k, v)| k == "capability" && v == "wasi.filesystem"));
    }

    // Silence unused import warnings from the alloc + capability
    // helpers when tests are compiled in isolation.
    fn _keep_used() -> Capability {
        Capability::new(cap("x"))
    }
}
