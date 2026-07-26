//! `wasmos-control-plane-ref` — reference control-plane orchestrator.
//!
//! ## Purpose
//!
//! Phase 9 (`wasmos-handoff`) landed the [`ControlPlaneOrchestrator`]
//! trait and a `StubOrchestrator` reference impl that accepts every
//! handoff but does nothing afterwards. Phase-6.10 (Task 90) landed the
//! write-side populator API on [`RunningGraph`] —
//! `record_component_loaded`, `record_component_replaced`,
//! `record_component_failed`, `record_capability_grant` — but no host
//! call site actually exercises them yet.
//!
//! This crate closes that loop. [`ReferenceOrchestrator`] is a concrete
//! `ControlPlaneOrchestrator` that:
//!
//!  1. Declares an operator-legible set of required capabilities
//!     (`component-model`, `log`, `audit-log` by default; extend
//!     chainably).
//!  2. Verifies the required set inside
//!     [`ControlPlaneOrchestrator::accept_handoff`] (belt-and-suspenders
//!     — [`perform_handoff_populating`] already did the same check;
//!     the second pass exists so an orchestrator constructed with a
//!     later-added requirement still refuses stale contexts) and
//!     records `handoff-accepted` into the audit log when one's
//!     attached.
//!  3. Exposes post-handoff methods that dispatch to the Phase-6.10
//!     populators: [`ReferenceOrchestrator::load_component`],
//!     [`ReferenceOrchestrator::replace_component`],
//!     [`ReferenceOrchestrator::fail_component`],
//!     [`ReferenceOrchestrator::grant_capability`].
//!  4. Carries a small in-process component registry
//!     (`node-id → SystemNodeKind + labels`) so operator UX has a shape
//!     to render before Phase 11 lands a real WIT introspection.
//!
//! ## Why the `Rc<RefCell<GraphSet>>` shape
//!
//! [`ControlPlaneOrchestrator::accept_handoff`] is generic on
//! `G: BootstrapGraphs` and *consumes* the context. That is the correct
//! shape for the handoff — the orchestrator inherits the graphs and
//! nobody else can mutate them. But this crate's post-handoff methods
//! need mutable access after `accept_handoff` returns, and the trait
//! bound on `G` erases the concrete graph type.
//!
//! The fix: the orchestrator holds `Rc<RefCell<GraphSet>>` internally,
//! and [`GraphSetBridge`] wraps a clone of that `Rc` and implements
//! [`BootstrapGraphs`] + [`PopulatableGraphs`]. Callers put a
//! `GraphSetBridge` on the [`HandoffContext`] before invoking
//! [`perform_handoff_populating`]; both the context and the orchestrator
//! see the same underlying [`GraphSet`], and when the context drops
//! its bridge inside `accept_handoff` the orchestrator's `Rc` keeps
//! the graphs alive. Single-threaded — same invariant Phase 9 declares.
//!
//! ## Non-goals
//!
//! * Hot replacement of foundational providers (design §33). The
//!   orchestrator can `replace_component` arbitrary dynamically-loaded
//!   nodes but never touches the resolver's resolved graph. Callers
//!   who want that behavior get a hard `ControlPlaneErrorCause::PolicyForbidden`.
//! * Any WIT dispatch. The orchestrator is host-side Rust; Phase 11
//!   layers the CM binding on top and forwards calls into these
//!   methods.
//! * Persistence. The internal component registry lives on the heap
//!   and is dropped when the orchestrator drops.
//!
//! `no_std + alloc` — matches the sibling crates so an embedder that
//! runs the whole boot floor in a `no_std` shell can use the reference
//! orchestrator as-is.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
// `ControlPlaneError` is the crate's structured-error vehicle — the
// design §26 field shape (phase / subsystem / requirement / provider
// / cause / explanation) is inherently a few dozen bytes, and boxing
// every Result to shave the cold-path Err-variant size would add
// architectural noise without addressing an actual perf concern. The
// sibling `wasmos_handoff::HandoffError` makes the same trade-off.
#![allow(clippy::result_large_err)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt;

use wasmos_bootstrap_log::BootstrapLog;
use wasmos_capability::CapabilityId;
use wasmos_graph::{GraphSet, NodeId, SystemNode, SystemNodeKind};
use wasmos_handoff::{
    AuditLog, BootstrapGraphs, ControlPlaneOrchestrator, HandoffContext, HandoffError,
    PopulatableGraphs,
};
use wasmos_machine::BootstrapCapabilities;

// ---------------------------------------------------------------------
// GraphSetBridge — the PopulatableGraphs seam over a shared GraphSet
// ---------------------------------------------------------------------

/// Shared-ownership adapter that exposes a [`GraphSet`] as the pair of
/// seams [`perform_handoff_populating`](wasmos_handoff::perform_handoff_populating)
/// requires: [`BootstrapGraphs`] and [`PopulatableGraphs`].
///
/// Constructed once per handoff by [`ReferenceOrchestrator::bridge`]
/// and installed on the [`HandoffContext`]. Both sides — context and
/// orchestrator — see the same underlying [`GraphSet`] through the
/// shared `Rc<RefCell<_>>`. When the context drops inside
/// `accept_handoff`, its bridge drops with it and the orchestrator's
/// remaining `Rc` keeps the graphs alive for the post-handoff surface.
///
/// See the module-level "Why the `Rc<RefCell<GraphSet>>` shape" note
/// for the design rationale.
///
/// Single-threaded — Phase 9 documents boot as single-threaded per
/// ADR-0006 §2, so `Rc` + `RefCell` are the right primitives.
#[derive(Debug, Clone)]
pub struct GraphSetBridge {
    graphs: Rc<RefCell<GraphSet>>,
}

impl GraphSetBridge {
    /// Wrap a shared `GraphSet` handle. Prefer
    /// [`ReferenceOrchestrator::bridge`] over calling this directly —
    /// the orchestrator side needs the same `Rc` clone.
    #[must_use]
    pub const fn new(graphs: Rc<RefCell<GraphSet>>) -> Self {
        Self { graphs }
    }

    /// Cheap `Rc`-clone of the underlying handle. Useful for tests that
    /// want to inspect the graph without going through the orchestrator.
    #[must_use]
    pub fn share(&self) -> Rc<RefCell<GraphSet>> {
        self.graphs.clone()
    }
}

impl BootstrapGraphs for GraphSetBridge {
    fn resolved_capabilities(&self) -> Vec<CapabilityId> {
        self.graphs
            .borrow()
            .resolved
            .nodes
            .iter()
            .map(|n| n.capability.clone())
            .collect()
    }

    // Borrow-lifetime mismatch: `Provider` lives inside the `RefCell`
    // and would need a `Ref<'_, Provider>` guard to hand out safely.
    // The trait signature is `-> Option<&Provider>`, which cannot
    // outlive a `Ref` borrow. Returning `None` for the shared-graphs
    // shape is the honest read; callers who need a real provider row
    // consult the [`HandoffContext::providers`] registry directly (which
    // `perform_handoff_populating` also uses for its requirement check).
    //
    // This is the ONE seam-mismatch surfaced by wiring the reference
    // orchestrator. Fixing it means either widening `BootstrapGraphs`
    // to a lending-iterator shape or exposing a `Provider`-by-value
    // read. Both are Phase-9 API changes and out of scope here. See
    // the crate README + the module doc for the specific gap.
    fn provider_for(&self, _cap: &CapabilityId) -> Option<&wasmos_capability::Provider> {
        None
    }
}

impl PopulatableGraphs for GraphSetBridge {
    fn populate_running_at_handoff(&mut self, started_at_seq: u64) {
        let mut g = self.graphs.borrow_mut();
        // Rebuild the RunningGraph from the resolved plan with every
        // node Healthy at t0. Preserve any system_nodes / system_edges
        // that may have been pre-populated (test scaffolding); real
        // handoffs start with both empty.
        let sys_nodes = core::mem::take(&mut g.running.system_nodes);
        let sys_edges = core::mem::take(&mut g.running.system_edges);
        g.running =
            wasmos_graph::RunningGraph::from_resolved_at_handoff(&g.resolved, started_at_seq);
        g.running.system_nodes = sys_nodes;
        g.running.system_edges = sys_edges;
    }
}

// ---------------------------------------------------------------------
// ControlPlaneError — design §26 field shape
// ---------------------------------------------------------------------

/// Structured post-handoff orchestrator failure. Mirrors the design §26
/// shape (`phase`, `subsystem`, `requirement`, `provider`, `cause`,
/// `explanation`) so operator UX renders errors from every subsystem
/// through the same fields.
///
/// Distinct from `wasmos_handoff::HandoffError`: `HandoffError` covers
/// the handoff *itself* (missing capabilities, context integrity,
/// declined delegation); `ControlPlaneError` covers everything the
/// orchestrator does *after* the handoff succeeds (loading, replacing,
/// failing, granting).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlPlaneError {
    /// Which orchestrator phase produced the error. Free-form string
    /// so subsystems name their own phases (`"load"`, `"replace"`,
    /// `"grant"`) without an enum bottleneck.
    pub phase: String,
    /// Optional narrower subsystem tag. Same slot as `InitError.subsystem`.
    pub subsystem: Option<String>,
    /// Optional requirement that could not be satisfied.
    pub requirement: Option<String>,
    /// Optional provider identifier the failure attaches to.
    pub provider: Option<String>,
    /// Categorical cause.
    pub cause: ControlPlaneErrorCause,
    /// Human-readable explanation. Never omitted.
    pub explanation: String,
}

/// Categorical cause of a `ControlPlaneError`. Kept small — every
/// specific failure carries its detail in `explanation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlPlaneErrorCause {
    /// The orchestrator was asked to act on a node id that isn't in the
    /// component registry.
    UnknownNode,
    /// The orchestrator was asked to load a component whose id would
    /// clash with an existing capability-oriented node.
    IdClash,
    /// The orchestrator was asked to do something design §33 forbids
    /// (hot replace of a foundational provider, etc.).
    PolicyForbidden,
    /// A required capability wasn't satisfied at act time. Distinct
    /// from the handoff-time check — a Phase-9 handoff might succeed
    /// on `component-model` alone and a subsequent `load_component`
    /// might need more.
    MissingRequirement,
    /// The orchestrator's internal state was inconsistent (bug on this
    /// side, not the caller's).
    Internal,
}

impl ControlPlaneErrorCause {
    /// Suggested subsystem label for operator dashboards.
    #[must_use]
    pub const fn default_subsystem(self) -> &'static str {
        match self {
            Self::UnknownNode | Self::IdClash => "control-plane.registry",
            Self::PolicyForbidden => "control-plane.policy",
            Self::MissingRequirement => "control-plane.requirements",
            Self::Internal => "control-plane.internal",
        }
    }
}

impl ControlPlaneError {
    /// Minimal constructor.
    #[must_use]
    pub fn new(
        phase: impl Into<String>,
        cause: ControlPlaneErrorCause,
        explanation: impl Into<String>,
    ) -> Self {
        Self {
            phase: phase.into(),
            subsystem: Some(cause.default_subsystem().to_string()),
            requirement: None,
            provider: None,
            cause,
            explanation: explanation.into(),
        }
    }

    /// Override the subsystem (chainable).
    #[must_use]
    pub fn with_subsystem(mut self, subsystem: impl Into<String>) -> Self {
        self.subsystem = Some(subsystem.into());
        self
    }

    /// Set the requirement (chainable).
    #[must_use]
    pub fn with_requirement(mut self, requirement: impl Into<String>) -> Self {
        self.requirement = Some(requirement.into());
        self
    }

    /// Set the provider (chainable).
    #[must_use]
    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = Some(provider.into());
        self
    }
}

impl fmt::Display for ControlPlaneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "control-plane {} failed ({:?}): {}",
            self.phase, self.cause, self.explanation
        )?;
        if let Some(sub) = &self.subsystem {
            write!(f, " [subsystem={sub}]")?;
        }
        if let Some(req) = &self.requirement {
            write!(f, " [requirement={req}]")?;
        }
        if let Some(prov) = &self.provider {
            write!(f, " [provider={prov}]")?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// ComponentRecord — internal registry row
// ---------------------------------------------------------------------

/// One row in the orchestrator's in-process component registry.
///
/// Kept intentionally small — the authoritative record is on the
/// [`RunningGraph`] system-node list; this row is the orchestrator's
/// mirror for operator UX (labels, load order) that the graph shape
/// doesn't carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentRecord {
    /// The node this record describes.
    pub id: NodeId,
    /// The system-node kind (`Component` for freshly loaded,
    /// `ReplacedInstance` for the successor of a replace).
    pub kind: SystemNodeKind,
    /// Human-readable label. Denormalized from [`SystemNode::label`].
    pub label: String,
    /// Order in which the component was loaded. Monotonic per
    /// orchestrator instance; useful for stable rendering.
    pub load_seq: u64,
}

// ---------------------------------------------------------------------
// ReferenceOrchestrator — the concrete ControlPlaneOrchestrator
// ---------------------------------------------------------------------

/// Default set of required capabilities. Documented in one place so a
/// caller who wants "the operator-legible baseline" can start from
/// [`ReferenceOrchestrator::with_defaults`]; a caller who wants a
/// custom set builds via `new` + `with_required`.
///
/// * `component-model` — the orchestrator's whole reason for existing
///   (design §5, §21) is to run components. Missing it is a hard stop.
/// * `log` — post-handoff diagnostics without a logger are silently
///   lost; the orchestrator refuses to run in that shape.
/// * `audit-log` — every load / replace / fail is an audit event per
///   design §17. A boot without audit is legitimate (Phase 7 concession)
///   BUT the orchestrator specifically declines the handoff so operator
///   UX surfaces the gap loudly instead of silently.
pub const DEFAULT_REQUIRED_CAPABILITIES: &[&str] = &["component-model", "log", "audit-log"];

/// A concrete [`ControlPlaneOrchestrator`] that exercises the
/// Phase-6.10 [`RunningGraph`] populators.
///
/// See the crate-level docs for the design shape. Typical use:
///
/// ```ignore
/// use wasmos_control_plane_ref::ReferenceOrchestrator;
/// use wasmos_handoff::{HandoffContext, perform_handoff_populating};
///
/// let mut orch = ReferenceOrchestrator::with_defaults("ops-ctrl");
/// orch.attach_graphs(graph_set);
/// let bridge = orch.bridge();
/// let ctx = HandoffContext::new(machine, providers, bridge, log);
/// perform_handoff_populating(&mut orch, ctx)?;
/// // Post-handoff:
/// let node_a = orch.load_component(SystemNode::new(...))?;
/// orch.grant_capability(&node_a, &node_b, &cap)?;
/// ```
pub struct ReferenceOrchestrator {
    /// Stable name — surfaces in bootstrap log + WIT introspection.
    name: String,
    /// Declared required capabilities. Checked by
    /// [`perform_handoff_populating`] and re-checked inside
    /// [`ControlPlaneOrchestrator::accept_handoff`].
    required: Vec<CapabilityId>,
    /// Shared graphs handle. Held as `Rc<RefCell<_>>` so
    /// [`GraphSetBridge`] on the context and this orchestrator see the
    /// same underlying [`GraphSet`].
    graphs: Rc<RefCell<GraphSet>>,
    /// True iff `accept_handoff` has been called at least once. Every
    /// post-handoff method rejects with
    /// `ControlPlaneErrorCause::Internal` before this flips.
    accepted: bool,
    /// Monotonic load sequence for [`ComponentRecord::load_seq`].
    next_load_seq: u64,
    /// In-process component registry — `node-id → ComponentRecord`.
    /// Mirrored from the [`RunningGraph`] system-node list for the
    /// operator UX bits the graph doesn't carry (labels, load order).
    registry: BTreeMap<NodeId, ComponentRecord>,
    /// Audit-log handle captured off the context at handoff time.
    /// Kept behind `RefCell` so the mutating post-handoff methods can
    /// record without needing `&mut self` to reach the box mutably.
    audit_log: RefCell<Option<Box<dyn AuditLog>>>,
    /// Bootstrap log captured off the context at handoff time. Same
    /// `RefCell` rationale as `audit_log`.
    log: RefCell<Option<BootstrapLog>>,
}

impl ReferenceOrchestrator {
    /// Construct an orchestrator with an empty required-capabilities
    /// set. Callers chain [`Self::with_required`] to add each one.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required: Vec::new(),
            graphs: Rc::new(RefCell::new(GraphSet::new(
                wasmos_graph::DesiredGraph::new(),
                wasmos_graph::MachineGraph::from_capabilities(
                    "unknown",
                    None,
                    &BootstrapCapabilities::empty(),
                ),
                wasmos_graph::ResolvedGraph::new(),
                wasmos_graph::RunningGraph::new(),
            ))),
            accepted: false,
            next_load_seq: 0,
            registry: BTreeMap::new(),
            audit_log: RefCell::new(None),
            log: RefCell::new(None),
        }
    }

    /// Construct an orchestrator with [`DEFAULT_REQUIRED_CAPABILITIES`]
    /// pre-declared. Panics only if one of the constant strings is
    /// invalid — which the associated const-test rules out.
    #[must_use]
    pub fn with_defaults(name: impl Into<String>) -> Self {
        let mut orch = Self::new(name);
        for id in DEFAULT_REQUIRED_CAPABILITIES {
            let cap = CapabilityId::new(*id).unwrap_or_else(|_| {
                // Const strings are validated; a failure here is a bug
                // in this crate, not in the caller.
                unreachable!("built-in required capability id must be valid")
            });
            orch.required.push(cap);
        }
        orch
    }

    /// Append a required capability (chainable).
    #[must_use]
    pub fn with_required(mut self, cap: CapabilityId) -> Self {
        self.required.push(cap);
        self
    }

    /// Install the resolver's [`GraphSet`] into the shared handle.
    /// Overwrites whatever `new` seeded (empty graphs). Call once
    /// before [`Self::bridge`] + `perform_handoff_populating`.
    pub fn attach_graphs(&mut self, graphs: GraphSet) {
        *self.graphs.borrow_mut() = graphs;
    }

    /// Cheap `Rc`-clone of the shared graphs handle. Callers that want
    /// to inspect the graphs without going through the bridge use this.
    #[must_use]
    pub fn graphs(&self) -> Rc<RefCell<GraphSet>> {
        self.graphs.clone()
    }

    /// Build a [`GraphSetBridge`] over the shared graphs. Install this
    /// on the [`HandoffContext`] and hand the context to
    /// [`perform_handoff_populating`].
    #[must_use]
    pub fn bridge(&self) -> GraphSetBridge {
        GraphSetBridge::new(self.graphs.clone())
    }

    /// Consume the captured bootstrap log, if any. Post-handoff callers
    /// use this to drain events into the normal logger.
    pub fn take_log(&self) -> Option<BootstrapLog> {
        self.log.borrow_mut().take()
    }

    /// True iff `accept_handoff` has been called at least once. Used by
    /// the post-handoff methods to reject premature calls.
    #[must_use]
    pub const fn accepted(&self) -> bool {
        self.accepted
    }

    /// Read-only view of the internal component registry.
    #[must_use]
    pub fn component_registry(&self) -> &BTreeMap<NodeId, ComponentRecord> {
        &self.registry
    }

    // ----- post-handoff surface -----

    /// Load a component. Records via [`RunningGraph::record_component_loaded`]
    /// and updates the internal registry.
    ///
    /// # Errors
    ///
    /// * [`ControlPlaneErrorCause::Internal`] if called before the
    ///   handoff has completed.
    /// * [`ControlPlaneErrorCause::IdClash`] if `node.id` collides with
    ///   the id of a capability-oriented [`RunningNode`] on the running
    ///   graph. (Reloading a component with the same id under
    ///   `SystemNodeKind::Component` is allowed and upserts — that's a
    ///   reload, not a clash.)
    pub fn load_component(
        &mut self,
        node: SystemNode,
    ) -> Result<NodeId, ControlPlaneError> {
        self.require_accepted("load")?;
        {
            let graphs = self.graphs.borrow();
            if graphs.running.nodes.iter().any(|n| n.id == node.id) {
                return Err(ControlPlaneError::new(
                    "load",
                    ControlPlaneErrorCause::IdClash,
                    format!(
                        "cannot load component under node id '{}' — collides with a resolved-graph running node",
                        node.id
                    ),
                )
                .with_provider(node.id.as_str()));
            }
        }

        let id = node.id.clone();
        let label = node.label.clone();
        let kind = node.kind;
        {
            let mut graphs = self.graphs.borrow_mut();
            graphs.running.record_component_loaded(node);
        }

        let load_seq = self.next_load_seq;
        self.next_load_seq += 1;
        self.registry.insert(
            id.clone(),
            ComponentRecord {
                id: id.clone(),
                kind,
                label: label.clone(),
                load_seq,
            },
        );

        self.audit(
            "load.complete",
            &format!("loaded component '{id}' ({label})"),
        );
        Ok(id)
    }

    /// Replace `old` with `new`. Records via
    /// [`RunningGraph::record_component_replaced`], which appends a
    /// `Replaces` edge (`new → old`) to the system-edge list and
    /// upserts the successor on the system-node list.
    ///
    /// The resolved graph is **not** touched — this is design §33's
    /// "no hot replacement of foundational providers" line. A caller
    /// who tries to replace a resolved-graph capability node gets a
    /// hard [`ControlPlaneErrorCause::PolicyForbidden`].
    ///
    /// # Errors
    ///
    /// * `Internal` before handoff.
    /// * `PolicyForbidden` if `old` names a capability-oriented running
    ///   node (a resolver plan binding).
    pub fn replace_component(
        &mut self,
        old: &NodeId,
        new: SystemNode,
    ) -> Result<(), ControlPlaneError> {
        self.require_accepted("replace")?;
        {
            let graphs = self.graphs.borrow();
            if graphs.running.nodes.iter().any(|n| &n.id == old) {
                return Err(ControlPlaneError::new(
                    "replace",
                    ControlPlaneErrorCause::PolicyForbidden,
                    format!(
                        "refusing to hot-replace foundational running node '{old}' — design §33 defers this"
                    ),
                )
                .with_requirement(old.as_str()));
            }
        }

        let new_id = new.id.clone();
        let new_label = new.label.clone();
        let new_kind = new.kind;
        {
            let mut graphs = self.graphs.borrow_mut();
            graphs.running.record_component_replaced(old, new);
        }

        let load_seq = self.next_load_seq;
        self.next_load_seq += 1;
        self.registry.remove(old);
        self.registry.insert(
            new_id.clone(),
            ComponentRecord {
                id: new_id.clone(),
                kind: new_kind,
                label: new_label,
                load_seq,
            },
        );

        self.audit(
            "replace.complete",
            &format!("replaced '{old}' with '{new_id}'"),
        );
        Ok(())
    }

    /// Fail `node`. Records via [`RunningGraph::record_component_failed`]:
    /// if `node` matches a capability-oriented running node its
    /// lifecycle state transitions to `Failed` (so `GraphSet::divergence`
    /// flags it as `Unhealthy`); a companion system-node row is upserted
    /// with the reason on `attributes["failure.reason"]`.
    ///
    /// # Errors
    ///
    /// * `Internal` before handoff.
    pub fn fail_component(
        &mut self,
        node: &NodeId,
        reason: impl Into<String>,
    ) -> Result<(), ControlPlaneError> {
        self.require_accepted("fail")?;
        let reason = reason.into();
        {
            let mut graphs = self.graphs.borrow_mut();
            graphs.running.record_component_failed(node, &reason);
        }

        // Registry mirror: if the component was in our dynamically
        // loaded set, drop it — a failed component is no longer a
        // reload target. Foundational (capability-oriented) failures
        // never had a registry row, so `remove` is a no-op for them.
        self.registry.remove(node);

        self.audit(
            "fail.complete",
            &format!("failed '{node}': {reason}"),
        );
        Ok(())
    }

    /// Record a capability grant from `from` to `to` for `cap`.
    /// Idempotent — duplicate grants are deduped by
    /// [`RunningGraph::record_capability_grant`].
    ///
    /// # Errors
    ///
    /// * `Internal` before handoff.
    pub fn grant_capability(
        &mut self,
        from: &NodeId,
        to: &NodeId,
        cap: &CapabilityId,
    ) -> Result<(), ControlPlaneError> {
        self.require_accepted("grant")?;
        {
            let mut graphs = self.graphs.borrow_mut();
            graphs.running.record_capability_grant(from, to, cap);
        }
        self.audit(
            "grant.complete",
            &format!("granted '{cap}' from '{from}' to '{to}'"),
        );
        Ok(())
    }

    // ----- internals -----

    fn require_accepted(&self, phase: &str) -> Result<(), ControlPlaneError> {
        if self.accepted {
            Ok(())
        } else {
            Err(ControlPlaneError::new(
                phase,
                ControlPlaneErrorCause::Internal,
                "orchestrator has not accepted a handoff yet",
            ))
        }
    }

    fn audit(&self, kind: &str, message: &str) {
        if let Some(a) = self.audit_log.borrow_mut().as_mut() {
            a.record(kind, message);
        }
    }
}

impl fmt::Debug for ReferenceOrchestrator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `graphs`, `audit_log`, `log` deliberately omitted — none of
        // them are Debug (Rc<RefCell<GraphSet>> would print through,
        // but the internals of the shared graphs are surfaced via
        // Inspect, not through this Debug impl) and we call
        // `finish_non_exhaustive` to make the intent explicit.
        f.debug_struct("ReferenceOrchestrator")
            .field("name", &self.name)
            .field("required.len", &self.required.len())
            .field("accepted", &self.accepted)
            .field("registry.len", &self.registry.len())
            .field("next_load_seq", &self.next_load_seq)
            .finish_non_exhaustive()
    }
}

// Silence "field `graphs` is never read directly" — the compiler can't
// see through the Rc-clone-into-bridge pattern.
const _: fn() = || {
    let _ = |orch: &ReferenceOrchestrator| orch.graphs.clone();
};

impl ControlPlaneOrchestrator for ReferenceOrchestrator {
    fn name(&self) -> &str {
        &self.name
    }

    fn required_capabilities(&self) -> &[CapabilityId] {
        &self.required
    }

    fn accept_handoff<G: BootstrapGraphs>(
        &mut self,
        mut context: HandoffContext<G>,
    ) -> Result<(), HandoffError> {
        // Belt-and-suspenders — perform_handoff_populating already did
        // the requirement check, but running it again catches the case
        // where the orchestrator's required set grew between context
        // construction and the handoff driver call.
        for cap in &self.required {
            if !context.providers.has_provider_for(cap) {
                return Err(HandoffError::MissingCapability {
                    capability: cap.clone(),
                });
            }
        }

        // Capture the foundational service handles. We don't need `G`
        // itself — the shared `Rc<RefCell<GraphSet>>` already links us
        // to whatever graphs the bridge points at.
        *self.audit_log.borrow_mut() = context.audit_log.take();
        *self.log.borrow_mut() = Some(context.log);
        // context.machine / context.providers / context.graphs / context.secure_logger
        // drop with `context`. The orchestrator holds what it needs
        // through its own state.

        self.accepted = true;
        self.audit(
            "handoff.accepted",
            &format!("reference orchestrator '{}' accepted handoff", self.name),
        );
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Tests — orchestrator surface + bridge round-trip.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_bootstrap_log::BootstrapLog as ConcreteBootstrapLog;
    use wasmos_capability::{Provider, ProviderId, ProviderProvenance, ProviderRegistry};
    use wasmos_graph::{
        DesiredGraph, MachineGraph, ResolutionExplanation, ResolvedGraph, ResolvedNode,
        RunningGraph, SystemNode, SystemNodeKind,
    };
    use wasmos_handoff::{perform_handoff_populating, AuditLog};

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    fn pid(id: &str) -> ProviderId {
        ProviderId::new(id).unwrap()
    }

    fn seed_registry() -> ProviderRegistry {
        let mut reg = ProviderRegistry::new();
        for c in DEFAULT_REQUIRED_CAPABILITIES {
            reg.register(Provider::new(
                pid(&format!("prov-{c}")),
                cap(c),
                ProviderProvenance::HostNative,
            ));
        }
        reg
    }

    fn seed_graphs() -> GraphSet {
        let mut resolved = ResolvedGraph::new();
        for c in DEFAULT_REQUIRED_CAPABILITIES {
            let provider = Provider::new(
                pid(&format!("prov-{c}")),
                cap(c),
                ProviderProvenance::HostNative,
            );
            let explanation = ResolutionExplanation::new(
                cap(c),
                wasmos_capability::RequirementClass::Required,
                Some(pid(&format!("prov-{c}"))),
                format!("test pick prov-{c} for {c}"),
                Vec::new(),
            );
            resolved.nodes.push(ResolvedNode {
                capability: cap(c),
                provider: provider.clone(),
                selection_reason: explanation.reason.clone(),
                provenance: provider.provenance,
                trust_properties: provider.trust,
                explanation,
            });
        }
        GraphSet::new(
            DesiredGraph::new(),
            MachineGraph::from_capabilities(
                "test",
                None,
                &BootstrapCapabilities::empty(),
            ),
            resolved,
            RunningGraph::new(),
        )
    }

    type AuditSink = Rc<RefCell<Vec<(String, String)>>>;

    struct CapturingAudit {
        records: AuditSink,
    }
    impl AuditLog for CapturingAudit {
        fn record(&mut self, kind: &str, message: &str) {
            self.records
                .borrow_mut()
                .push((kind.to_string(), message.to_string()));
        }
    }

    fn make_ctx(
        graphs_bridge: GraphSetBridge,
        registry: ProviderRegistry,
        audit_sink: Option<AuditSink>,
    ) -> HandoffContext<GraphSetBridge> {
        let mut log = ConcreteBootstrapLog::new();
        log.info("boot", "test");
        let ctx = HandoffContext::new(
            BootstrapCapabilities::empty(),
            registry,
            graphs_bridge,
            log,
        );
        if let Some(records) = audit_sink {
            let audit: Box<dyn AuditLog> = Box::new(CapturingAudit { records });
            ctx.with_audit_log(audit)
        } else {
            ctx
        }
    }

    #[test]
    fn default_required_capabilities_are_documented_set() {
        let orch = ReferenceOrchestrator::with_defaults("ops");
        let required: Vec<&str> = orch
            .required_capabilities()
            .iter()
            .map(CapabilityId::as_str)
            .collect();
        assert_eq!(required, ["component-model", "log", "audit-log"]);
    }

    #[test]
    fn accept_handoff_flips_accepted_and_captures_audit_records() {
        let audit_records = Rc::new(RefCell::new(Vec::new()));
        let mut orch = ReferenceOrchestrator::with_defaults("ops");
        orch.attach_graphs(seed_graphs());
        let ctx = make_ctx(orch.bridge(), seed_registry(), Some(audit_records.clone()));
        assert!(perform_handoff_populating(&mut orch, ctx).is_ok());
        assert!(orch.accepted());
        // The driver records handoff.start, the orchestrator records
        // handoff.accepted — both should be present.
        let kinds: Vec<String> = audit_records
            .borrow()
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        assert!(kinds.iter().any(|k| k == "handoff.start"));
        assert!(kinds.iter().any(|k| k == "handoff.accepted"));
    }

    #[test]
    fn accept_handoff_rejects_when_required_capability_missing() {
        let mut orch = ReferenceOrchestrator::with_defaults("ops");
        orch.attach_graphs(seed_graphs());
        // Empty registry — every required capability is missing.
        let mut reg = ProviderRegistry::new();
        // Keep at least one row so the "context integrity" check
        // doesn't intercept before the requirement check.
        reg.register(Provider::new(
            pid("prov-extra"),
            cap("extra"),
            ProviderProvenance::HostNative,
        ));
        let ctx = make_ctx(orch.bridge(), reg, None);
        let err = perform_handoff_populating(&mut orch, ctx).unwrap_err();
        assert!(matches!(err, HandoffError::MissingCapability { .. }));
        assert!(!orch.accepted());
    }

    #[test]
    fn load_component_before_handoff_returns_internal_error() {
        let mut orch = ReferenceOrchestrator::with_defaults("ops");
        orch.attach_graphs(seed_graphs());
        let node = SystemNode::new(
            NodeId::new("dyn-cmp").unwrap(),
            SystemNodeKind::Component,
            "dyn",
        );
        let err = orch.load_component(node).unwrap_err();
        assert_eq!(err.cause, ControlPlaneErrorCause::Internal);
    }

    #[test]
    fn load_component_writes_system_node_and_registry_row() {
        let mut orch = ReferenceOrchestrator::with_defaults("ops");
        orch.attach_graphs(seed_graphs());
        let ctx = make_ctx(orch.bridge(), seed_registry(), None);
        perform_handoff_populating(&mut orch, ctx).unwrap();

        let node = SystemNode::new(
            NodeId::new("dyn-cmp").unwrap(),
            SystemNodeKind::Component,
            "dynamic component",
        )
        .with_attribute("url", "wasm://dyn");
        let id = orch.load_component(node).unwrap();
        assert_eq!(id.as_str(), "dyn-cmp");
        assert!(orch.component_registry().contains_key(&id));

        let graphs = orch.graphs();
        let g = graphs.borrow();
        assert!(g.running.system_nodes().iter().any(|n| n.id == id));
    }

    #[test]
    fn replace_component_appends_replaces_edge_and_rejects_foundational() {
        let mut orch = ReferenceOrchestrator::with_defaults("ops");
        orch.attach_graphs(seed_graphs());
        let ctx = make_ctx(orch.bridge(), seed_registry(), None);
        perform_handoff_populating(&mut orch, ctx).unwrap();

        // Load A + replace with B — should succeed.
        let a = SystemNode::new(
            NodeId::new("cmp-a").unwrap(),
            SystemNodeKind::Component,
            "a",
        );
        let a_id = orch.load_component(a).unwrap();
        let b = SystemNode::new(
            NodeId::new("cmp-b").unwrap(),
            SystemNodeKind::ReplacedInstance,
            "b",
        );
        orch.replace_component(&a_id, b).unwrap();

        let graphs = orch.graphs();
        let g = graphs.borrow();
        // Replaces edge: from=new(cmp-b) to=old(cmp-a).
        let edge = g
            .running
            .system_edges()
            .iter()
            .find(|e| matches!(e.kind, wasmos_graph::SystemEdgeKind::Replaces))
            .expect("replaces edge recorded");
        assert_eq!(edge.from.as_str(), "cmp-b");
        assert_eq!(edge.to.as_str(), "cmp-a");
        drop(g);

        // Replacing a foundational running node (`component-model`)
        // must be refused with PolicyForbidden.
        let bad = SystemNode::new(
            NodeId::new("cmp-x").unwrap(),
            SystemNodeKind::ReplacedInstance,
            "x",
        );
        let err = orch
            .replace_component(&NodeId::new("component-model").unwrap(), bad)
            .unwrap_err();
        assert_eq!(err.cause, ControlPlaneErrorCause::PolicyForbidden);
    }

    #[test]
    fn fail_component_flips_running_state_and_stashes_reason() {
        let mut orch = ReferenceOrchestrator::with_defaults("ops");
        orch.attach_graphs(seed_graphs());
        let ctx = make_ctx(orch.bridge(), seed_registry(), None);
        perform_handoff_populating(&mut orch, ctx).unwrap();

        // Fail the resolved `audit-log` running node — post-handoff
        // it starts Healthy; we want to see it transition to Failed.
        let target = NodeId::new("audit-log").unwrap();
        orch.fail_component(&target, "sink unreachable").unwrap();

        let graphs = orch.graphs();
        let g = graphs.borrow();
        let rn = g.running.get(&target).expect("running node exists");
        assert_eq!(rn.state, wasmos_graph::NodeState::Failed);
        let sys = g
            .running
            .system_nodes()
            .iter()
            .find(|n| n.id == target)
            .expect("system-node annotation");
        assert!(sys
            .attributes
            .iter()
            .any(|(k, v)| k == "failure.reason" && v == "sink unreachable"));
        // Divergence math reads this as Unhealthy.
        let div = g.divergence();
        assert!(div
            .iter()
            .any(|d| d.kind == wasmos_graph::DivergenceKind::Unhealthy));
    }

    #[test]
    fn grant_capability_records_edge_with_attribute() {
        let mut orch = ReferenceOrchestrator::with_defaults("ops");
        orch.attach_graphs(seed_graphs());
        let ctx = make_ctx(orch.bridge(), seed_registry(), None);
        perform_handoff_populating(&mut orch, ctx).unwrap();

        let a = SystemNode::new(
            NodeId::new("cmp-a").unwrap(),
            SystemNodeKind::Component,
            "a",
        );
        let a_id = orch.load_component(a).unwrap();
        let b = SystemNode::new(
            NodeId::new("cmp-b").unwrap(),
            SystemNodeKind::Component,
            "b",
        );
        let b_id = orch.load_component(b).unwrap();
        let c = cap("wasi.filesystem");
        orch.grant_capability(&a_id, &b_id, &c).unwrap();

        let graphs = orch.graphs();
        let g = graphs.borrow();
        let edge = g
            .running
            .system_edges()
            .iter()
            .find(|e| matches!(e.kind, wasmos_graph::SystemEdgeKind::CapabilityGrant))
            .expect("grant edge recorded");
        assert_eq!(edge.from, a_id);
        assert_eq!(edge.to, b_id);
        assert!(edge
            .attributes
            .iter()
            .any(|(k, v)| k == "capability" && v == "wasi.filesystem"));
    }

    #[test]
    fn bridge_populates_running_graph_at_handoff_time() {
        // The bridge's populate_running_at_handoff replaces the running
        // graph with from_resolved_at_handoff. Verify the running graph
        // reads as Healthy for every resolved capability after handoff.
        let mut orch = ReferenceOrchestrator::with_defaults("ops");
        orch.attach_graphs(seed_graphs());
        let ctx = make_ctx(orch.bridge(), seed_registry(), None);
        perform_handoff_populating(&mut orch, ctx).unwrap();

        let graphs = orch.graphs();
        let g = graphs.borrow();
        assert_eq!(
            g.running.nodes.len(),
            DEFAULT_REQUIRED_CAPABILITIES.len()
        );
        assert!(g
            .running
            .nodes
            .iter()
            .all(|n| n.state == wasmos_graph::NodeState::Healthy));
        assert!(g.running.started_at_seq > 0);
    }
}
