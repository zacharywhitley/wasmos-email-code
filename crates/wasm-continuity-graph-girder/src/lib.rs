//! Compose whole-graph continuity with Girder actor relocation.
//!
//! `wasm-continuity-graph` moves N workloads across a substrate boundary
//! as a single migratable unit. `wasm-continuity-girder` moves ONE Girder
//! actor's logical state across a runtime boundary. This crate composes
//! the two: relocate a **set** of Girder actors together as one graph.
//!
//! ## What it does
//!
//! * Constructs a [`GirderActorGraph`] from N `(ActorName, SpawnSpec)`
//!   members and a single graph-level [`FenceGuard`].
//! * On [`GirderGraphContinuity::relocate_graph_with_continuity`]:
//!   1. **Placement** — consults the caller's
//!      [`PlacementPolicy`](wasm_continuity_placement::PlacementPolicy)
//!      **once** with the union of every member's capability
//!      requirements. All members go to the same destination in this MVP.
//!   2. **Safe-point poll** — walks every member and polls its
//!      `at-safe-point` export.
//!   3. **Per-member freeze** — asks each source actor for its bytes via
//!      the [`LIFECYCLE_FREEZE_VERB`](wasm_continuity_girder::LIFECYCLE_FREEZE_VERB)
//!      export. Bytes are held locally; the graph-level fence is still
//!      `Active`.
//!   4. **Envelope construction** — builds a single
//!      [`GraphContinuity`](wasm_continuity_graph::GraphContinuity) whose
//!      per-member `logical_state` carries that member's bytes verbatim,
//!      then drives it through
//!      [`GraphSubstrate::freeze`](wasm_continuity_graph::GraphSubstrate::freeze).
//!      The freeze transitions the graph fence `Active → Quiescing`,
//!      seals one envelope with `graph_id` populated, and emits the
//!      substrate's audit trail.
//!   5. **Atomic destination spawn** — iterates members and spawns each
//!      on the destination runtime with the member's per-actor
//!      `spawn_spec` template plus the frozen bytes wired into
//!      `init_args`.
//!   6. **Source teardown + commit** — stops each source incarnation
//!      (cooperative), then commits the graph fence `Quiescing → Fenced`.
//!
//! ## Atomic-vs-partial semantics
//!
//! On any per-member failure (freeze, spawn, or otherwise) the whole
//! relocation aborts:
//! * Any source-side freeze failure returns immediately — no fence
//!   transition has happened yet, so source actors just keep running.
//! * A freeze failure inside `GraphSubstrate::freeze` (e.g. envelope
//!   sealing) rolls the graph fence back to `Active` internally.
//! * A destination-spawn failure on member N+1, after members `[0..N]`
//!   already spawned, walks back and cooperatively stops the newly
//!   spawned destination incarnations, then `abort_freeze`s the graph
//!   fence (`Quiescing → Active`). The source actors were **never
//!   stopped** — they resume authority automatically.
//!
//! There is deliberately no "some members moved, some didn't" outcome:
//! the whole point of "graph" is that the members coexist as one unit.
//!
//! ## Envelope encoding
//!
//! Each member becomes a
//! [`GraphMember`](wasm_continuity_graph::GraphMember) with:
//! * `workload_id` — deterministic blake3 derivation of the actor name
//!   (matches the sibling single-actor `wasm-continuity-girder`);
//! * `logical_state` — the raw bytes returned by the actor's
//!   `wasm-continuity:actor/lifecycle.freeze` export;
//! * `resource_handles: vec![]` — the actor **is** the resource; a
//!   `GirderActorProfile` is available for
//!   [`Substrate::restore`](wasm_continuity_driver::Substrate) pipelines
//!   but this crate's freeze path builds the envelope directly (mirrors
//!   the design deviation documented in `wasm-continuity-girder`);
//! * `effects: vec![]` — actor-level effects belong to the actor's own
//!   sub-profiles (KV, HTTP, timers, …); this crate is only responsible
//!   for actor identity + state.
//!
//! ## Non-goals
//!
//! * No cross-process transport — peers are `Arc<Runtime>` handles the
//!   caller registers via [`GirderGraphContinuity::register_peer`], same
//!   shape as the sibling single-actor crate.
//! * No topological restore ordering — members restore in insertion
//!   order (the graph MVP does not yet compute dependencies).
//! * No partial-success outcome — see "atomic-vs-partial semantics" above.

#![forbid(unsafe_code)]

pub mod preempt;

pub use preempt::{
    GraphEnvelope, GraphMemberHandle, GraphMemberSnapshot, GraphPreemptionError,
    GraphPreemptionOutcome, PreemptibleGraphCoordinator, ResumePolicy, TerminalStage,
};

use std::collections::HashMap;
use std::sync::Arc;

use girder_core::{ActorName, SpawnSpec};
use girder_runtime::{NodeId, Runtime};
use thiserror::Error;
use tokio::runtime::Handle;

use wasm_continuity::{
    CapabilityRequirement, ComponentDigest, ComponentIdentity, LogicalEncoding, LogicalState,
    WorkloadId,
};
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::{FenceError, FenceGuard, FenceState};
use wasm_continuity_girder::{
    GirderContinuityError, LIFECYCLE_AT_SAFE_POINT_VERB, LIFECYCLE_FREEZE_VERB,
};
use wasm_continuity_graph::{GraphContinuity, GraphError, GraphMember, GraphSubstrate};
use wasm_continuity_placement::{
    Destination, PlacementDecision, PlacementPolicy, PlacementRequest,
};

// -----------------------------------------------------------------------------
// Constants — safe-point poll (mirrors wasm-continuity-girder's private
// tuning). Kept crate-private; the source of truth for the verb strings
// themselves is `wasm-continuity-girder`.
// -----------------------------------------------------------------------------

/// Number of `at-safe-point` polls per actor before giving up.
const SAFE_POINT_MAX_POLLS: usize = 3;

/// Wall-clock sleep between safe-point polls.
const SAFE_POINT_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

// -----------------------------------------------------------------------------
// Public data types
// -----------------------------------------------------------------------------

/// One actor in a [`GirderActorGraph`].
///
/// `actor` names the live source incarnation; `spawn_spec` is the
/// template used to recreate the actor on the destination runtime with
/// the frozen bytes wired into
/// [`SpawnSpec::init_args`](girder_core::SpawnSpec::init_args).
#[derive(Debug, Clone)]
pub struct GirderActorMember {
    /// Name of the live source incarnation to relocate.
    pub actor: ActorName,
    /// Spawn template used to re-instantiate the actor on the
    /// destination runtime with frozen bytes wired into `init_args`.
    pub spawn_spec: SpawnSpec,
}

/// A graph of Girder actors that must migrate together.
///
/// Constructed with a stable `graph_id` and a graph-level
/// [`FenceGuard`]; members are appended via [`Self::add_actor`]. The
/// fence is quiesced once for the whole graph during relocation — every
/// member shares the same fence semantically, even though each member
/// still has its own runtime authority via its own actor identity.
pub struct GirderActorGraph {
    graph_id: String,
    members: Vec<GirderActorMember>,
    fence: FenceGuard,
}

impl GirderActorGraph {
    /// Construct an empty graph with a stable `graph_id` and a
    /// graph-level [`FenceGuard`]. Append members with
    /// [`Self::add_actor`].
    #[must_use]
    pub fn new(graph_id: impl Into<String>, fence: FenceGuard) -> Self {
        Self {
            graph_id: graph_id.into(),
            members: Vec::new(),
            fence,
        }
    }

    /// Append a `(actor, spawn_spec)` member. Insertion order is the
    /// freeze / restore / spawn order — matches
    /// [`wasm_continuity_graph::GraphContinuity::add_member`].
    pub fn add_actor(&mut self, actor: ActorName, spawn_spec: SpawnSpec) {
        self.members.push(GirderActorMember { actor, spawn_spec });
    }

    /// Registered members in insertion order (also the freeze /
    /// restore / spawn order).
    #[must_use]
    pub fn members(&self) -> &[GirderActorMember] {
        &self.members
    }

    /// Graph identifier as passed to [`Self::new`]; travels with the
    /// sealed envelope.
    #[must_use]
    pub fn graph_id(&self) -> &str {
        &self.graph_id
    }

    /// Borrow the graph-level [`FenceGuard`] this graph will quiesce
    /// during relocation.
    #[must_use]
    pub fn fence(&self) -> &FenceGuard {
        &self.fence
    }
}

/// Result of a successful
/// [`GirderGraphContinuity::relocate_graph_with_continuity`].
#[derive(Debug, Clone)]
pub struct GirderActorGraphOutcome {
    /// Graph identifier as passed to [`GirderActorGraph::new`].
    pub graph_id: String,
    /// Per-member destination bindings in the order the graph's
    /// members were registered.
    pub relocated_members: Vec<RelocatedMember>,
}

/// One member's relocated destination binding. In this MVP every member
/// of a graph shares the same `destination_node` (single placement
/// consultation for the whole graph), but the shape is per-member so
/// future policies can route members independently without breaking
/// callers.
#[derive(Debug, Clone)]
pub struct RelocatedMember {
    /// The actor that was relocated.
    pub actor: ActorName,
    /// The destination [`NodeId`] the actor now lives on.
    pub destination_node: NodeId,
}

/// Errors returned by [`GirderGraphContinuity::relocate_graph_with_continuity`].
///
/// A refusal by the placement policy (`StayLocal`,
/// `NoSuitableDestination`, or an unknown-peer routing) is surfaced as
/// [`GirderGraphContinuityError::Placement`] or
/// [`GirderGraphContinuityError::UnknownPeer`] respectively — a graph
/// relocation is either atomic or it does not happen, so there is no
/// analogue of the sibling's `RelocationOutcome::StayedLocal`
/// non-error refusal.
#[derive(Debug, Error)]
pub enum GirderGraphContinuityError {
    /// A per-member operation (freeze, spawn, or teardown) failed —
    /// the whole graph relocation aborted and rolled back.
    #[error("member '{actor}' failed: {source}")]
    Member {
        /// Name of the actor whose per-member operation failed.
        actor: String,
        /// Underlying single-actor error surfaced from the sibling crate.
        #[source]
        source: GirderContinuityError,
    },
    /// The underlying [`wasm_continuity_graph::GraphSubstrate`] refused
    /// (typically a fence mismatch or seal error).
    #[error("graph error: {0}")]
    Graph(String),
    /// The graph had no registered members at
    /// [`GirderGraphContinuity::relocate_graph_with_continuity`] time.
    #[error("no members to relocate")]
    Empty,
    /// The placement policy declined the graph relocation — atomic
    /// semantics mean "some members moved" is not a valid outcome.
    #[error("placement rejected: {0}")]
    Placement(String),
    /// Placement returned a peer id that was not registered via
    /// [`GirderGraphContinuity::register_peer`].
    #[error("destination peer '{0}' unknown")]
    UnknownPeer(String),
}

impl From<GraphError> for GirderGraphContinuityError {
    fn from(err: GraphError) -> Self {
        Self::Graph(err.to_string())
    }
}

impl From<FenceError> for GirderGraphContinuityError {
    fn from(err: FenceError) -> Self {
        Self::Graph(format!("fence: {err}"))
    }
}

// -----------------------------------------------------------------------------
// Orchestrator
// -----------------------------------------------------------------------------

/// The source-side coordinator for whole-graph Girder actor relocation.
///
/// Owns a [`GraphSubstrate`] built at construction from the caller's
/// [`Substrate`] plus the graph-wide [`ComponentIdentity`] template.
/// Every internal freeze / commit / abort routes through that one
/// substrate, so any audit sink the caller attached to the
/// [`Substrate`] (via
/// [`Substrate::with_audit`](wasm_continuity_driver::Substrate::with_audit))
/// observes the graph-level [`ContinuityEvent`](wasm_continuity::ContinuityEvent)
/// stream produced by [`GraphSubstrate::freeze`] — no fresh
/// empty-registry substrate is fabricated per call. Also holds an
/// [`Arc<Runtime>`] handle for the source runtime the graph's actors
/// currently live on and a peers map keyed by [`NodeId`].
pub struct GirderGraphContinuity {
    graph_substrate: GraphSubstrate,
    source: Arc<Runtime>,
    peers: HashMap<NodeId, Arc<Runtime>>,
}

impl GirderGraphContinuity {
    /// Construct a graph-relocation coordinator.
    ///
    /// The caller's `substrate` is moved into an internal
    /// [`GraphSubstrate`] together with `component_template`; both the
    /// per-member freeze walk and the fence transitions in
    /// [`relocate_graph_with_continuity`](Self::relocate_graph_with_continuity)
    /// then run against that one substrate, so any
    /// [`AuditSink`](wasm_continuity_driver::AuditSink) attached to
    /// `substrate` receives the graph-level audit trail.
    #[must_use]
    pub fn new(
        substrate: Substrate,
        source: Arc<Runtime>,
        component_template: ComponentIdentity,
    ) -> Self {
        Self {
            graph_substrate: GraphSubstrate::new(substrate, component_template),
            source,
            peers: HashMap::new(),
        }
    }

    /// Register a peer runtime handle. Same shape as
    /// [`wasm_continuity_girder::GirderContinuity::register_peer`] —
    /// tests and staged rollouts may replace an existing entry silently.
    pub fn register_peer(&mut self, node: NodeId, runtime: Arc<Runtime>) {
        self.peers.insert(node, runtime);
    }

    /// Known peers, in whatever order the underlying `HashMap` yields.
    pub fn peers(&self) -> impl Iterator<Item = (&NodeId, &Arc<Runtime>)> {
        self.peers.iter()
    }

    /// Borrow the caller-supplied substrate wrapped inside the internal
    /// [`GraphSubstrate`]. Convenience shortcut for
    /// `self.graph_substrate().substrate()` — same [`Substrate`]
    /// instance the caller handed to [`Self::new`], so its audit sink
    /// and profile registry are directly observable.
    #[must_use]
    pub fn substrate(&self) -> &Substrate {
        self.graph_substrate.substrate()
    }

    /// Borrow the internal graph substrate. Its wrapped [`Substrate`]
    /// is the one the caller supplied at construction — the same one
    /// [`Self::substrate`] returns — and every graph freeze / commit /
    /// abort in [`relocate_graph_with_continuity`](Self::relocate_graph_with_continuity)
    /// runs against it.
    #[must_use]
    pub fn graph_substrate(&self) -> &GraphSubstrate {
        &self.graph_substrate
    }

    /// Relocate the entire graph.
    ///
    /// See the crate-level docs for the sequence and the atomic-abort
    /// contract. This method must be called from a multi-thread tokio
    /// runtime — the underlying async Girder calls bridge via
    /// [`tokio::task::block_in_place`].
    #[allow(clippy::too_many_lines)]
    pub fn relocate_graph_with_continuity(
        &self,
        graph: &mut GirderActorGraph,
        policy: &dyn PlacementPolicy,
    ) -> Result<GirderActorGraphOutcome, GirderGraphContinuityError> {
        ensure_multi_thread_runtime()?;

        if graph.members.is_empty() {
            return Err(GirderGraphContinuityError::Empty);
        }

        // 1 — Placement (single consultation with the union of every
        // member's capability requirements).
        let source_generation = active_generation(&graph.fence)?;
        let graph_wid = graph_workload_id(&graph.graph_id);
        let capability_requirements = aggregate_capability_requirements(&graph.members);
        let candidates: Vec<Destination> = self
            .peers
            .keys()
            .map(|node| destination_for(*node))
            .collect();

        let request = PlacementRequest {
            workload_id: graph_wid,
            current_generation: source_generation,
            reason: Some(format!("girder-graph:{}", graph.graph_id)),
            capability_requirements,
            candidates,
            preference_hint: None,
        };

        let decision = policy
            .decide(&request)
            .map_err(|e| GirderGraphContinuityError::Placement(e.to_string()))?;

        let dest = match decision {
            PlacementDecision::StayLocal => {
                return Err(GirderGraphContinuityError::Placement(
                    "policy returned StayLocal — a graph relocation is atomic or absent".into(),
                ));
            }
            PlacementDecision::NoSuitableDestination(reason) => {
                return Err(GirderGraphContinuityError::Placement(reason));
            }
            PlacementDecision::RouteTo(dest) => dest,
        };

        let Some((dest_node, dest_runtime)) = self
            .peers
            .iter()
            .find(|(node, _)| destination_id_for(**node) == dest.id)
            .map(|(node, rt)| (*node, rt.clone()))
        else {
            return Err(GirderGraphContinuityError::UnknownPeer(dest.id));
        };

        // 2 — safe-point poll every member. Fence is still Active so
        // actors can steer themselves to a safe point.
        for member in &graph.members {
            poll_at_safe_point(&self.source, &member.actor).map_err(|source| {
                GirderGraphContinuityError::Member {
                    actor: member.actor.to_string(),
                    source,
                }
            })?;
        }

        // 3 — freeze every member. Bytes held locally; fence still Active
        // so nothing to roll back if any of these fail.
        let mut frozen: Vec<(GirderActorMember, Vec<u8>)> =
            Vec::with_capacity(graph.members.len());
        for member in &graph.members {
            let bytes = call_actor(
                &self.source,
                &member.actor,
                LIFECYCLE_FREEZE_VERB,
                Vec::new(),
            )
            .map_err(|err_str| GirderGraphContinuityError::Member {
                actor: member.actor.to_string(),
                source: GirderContinuityError::Runtime(format!("freeze call failed: {err_str}")),
            })?;
            frozen.push((member.clone(), bytes));
        }

        // 4 — package into ONE graph envelope. Each member's frozen bytes
        // ride in its per-member LogicalState; resource_handles are
        // empty (the actor *is* the resource, but the source-side freeze
        // path builds the envelope directly rather than through a
        // registered GirderActorProfile — see wasm-continuity-girder for
        // the same rationale).
        let mut inner_graph = GraphContinuity::new(&graph.graph_id, graph.fence.clone());
        for (member, bytes) in &frozen {
            inner_graph.add_member(GraphMember {
                workload_id: workload_id_for_actor(&member.actor),
                logical_state: LogicalState::new(LogicalEncoding::Opaque, bytes.clone()),
                resource_handles: Vec::new(),
                effects: Vec::new(),
            });
        }

        // Drive the graph-level fence transitions, envelope sealing,
        // and audit-event emission through the internal GraphSubstrate
        // built from the caller's Substrate at construction. Per-member
        // `resource_handles` and `effects` are both empty — the freeze
        // walk never dereferences a profile — so the substrate's
        // ProfileRegistry contents are immaterial here, but its audit
        // sink is precisely the one the caller attached.
        let (_envelope, handle) = self.graph_substrate.freeze(&mut inner_graph)?;

        // 5 — spawn each member on the destination. Track successes so
        // we can compensate (stop them) if a later member fails.
        let mut spawned_on_dest: Vec<ActorName> = Vec::with_capacity(frozen.len());
        let mut relocated_members: Vec<RelocatedMember> = Vec::with_capacity(frozen.len());
        for (member, bytes) in &frozen {
            let mut spec = member.spawn_spec.clone();
            spec.name = member.actor.clone();
            spec.init_args.clone_from(bytes);

            // Same-Arc source/dest short-circuits to the local runtime
            // — matches the sibling single-actor path.
            let spawn_result = if Arc::ptr_eq(&self.source, &dest_runtime) {
                self.source.spawn(spec)
            } else {
                dest_runtime.spawn(spec)
            };

            match spawn_result {
                Ok(_actor_ref) => {
                    spawned_on_dest.push(member.actor.clone());
                    relocated_members.push(RelocatedMember {
                        actor: member.actor.clone(),
                        destination_node: dest_node,
                    });
                }
                Err(spawn_err) => {
                    // 5-abort: compensate. Stop every dest incarnation
                    // we already spawned (best-effort; a stop failure
                    // does not mask the original spawn error), abort
                    // the graph fence, return the original error.
                    for already in &spawned_on_dest {
                        let _ = dest_runtime.stop_actor(already);
                    }
                    let _ = self.graph_substrate.abort_freeze(
                        handle,
                        &inner_graph,
                        format!(
                            "destination spawn of '{}' failed: {spawn_err}",
                            member.actor
                        ),
                    );
                    return Err(GirderGraphContinuityError::Member {
                        actor: member.actor.to_string(),
                        source: GirderContinuityError::Runtime(format!(
                            "destination spawn failed: {spawn_err}"
                        )),
                    });
                }
            }
        }

        // 6 — every dest spawn succeeded. Tear the source incarnations
        // down cooperatively (stop_actor returning false means the
        // registry never knew about the actor; we treat that as
        // already-gone, not an error). Then commit the graph fence.
        for member in &graph.members {
            let _ = self.source.stop_actor(&member.actor);
        }
        self.graph_substrate.commit_fence(handle, &inner_graph)?;

        Ok(GirderActorGraphOutcome {
            graph_id: graph.graph_id.clone(),
            relocated_members,
        })
    }
}

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

/// Guard that the current thread is inside a multi-thread tokio runtime.
/// Bridges [`tokio::task::block_in_place`] and
/// [`Handle::current`](tokio::runtime::Handle::current); a
/// current-thread runtime will still panic inside `block_in_place`, and
/// is documented as unsupported by the sibling crate.
fn ensure_multi_thread_runtime() -> Result<(), GirderGraphContinuityError> {
    Handle::try_current().map(|_| ()).map_err(|_| {
        GirderGraphContinuityError::Graph(
            "no tokio runtime — GirderGraphContinuity must be used from a Runtime context".into(),
        )
    })
}

/// Bridge a Girder async future into synchronous code.
fn block_on_async<F: std::future::Future>(fut: F) -> Result<F::Output, String> {
    Handle::try_current()
        .map_err(|_| "no tokio runtime".to_string())
        .map(|handle| tokio::task::block_in_place(|| handle.block_on(fut)))
}

/// Drive a Girder [`Runtime::call`] into bytes, folding CallError into a
/// human-readable string (the concrete error type is not on our public
/// boundary; the sibling single-actor crate does the same).
fn call_actor(
    runtime: &Runtime,
    actor: &ActorName,
    verb: &str,
    payload: Vec<u8>,
) -> Result<Vec<u8>, String> {
    match block_on_async(runtime.call(actor, verb, payload)) {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(e)) => Err(format!("{e}")),
        Err(e) => Err(e),
    }
}

/// Poll one actor's `at-safe-point` export. Consistently-false surfaces
/// as [`GirderContinuityError::SafePointTimeout`].
fn poll_at_safe_point(
    runtime: &Runtime,
    actor: &ActorName,
) -> Result<(), GirderContinuityError> {
    for attempt in 0..SAFE_POINT_MAX_POLLS {
        let bytes = call_actor(runtime, actor, LIFECYCLE_AT_SAFE_POINT_VERB, Vec::new())
            .map_err(|e| {
                GirderContinuityError::Runtime(format!("at-safe-point call failed: {e}"))
            })?;
        // Canonical ABI: `bool` returns one byte, 0 or 1. An absent
        // response byte is a guest-contract violation; treat it as
        // "not at a safe point" so a retry can still make progress.
        if matches!(bytes.first(), Some(1)) {
            return Ok(());
        }
        if attempt + 1 < SAFE_POINT_MAX_POLLS {
            std::thread::sleep(SAFE_POINT_POLL_INTERVAL);
        }
    }
    Err(GirderContinuityError::SafePointTimeout)
}

/// Extract the [`Generation`](wasm_continuity::Generation) a fence is
/// currently active at; every other state is an invalid starting point
/// for a relocation.
fn active_generation(
    fence: &FenceGuard,
) -> Result<wasm_continuity::Generation, GirderGraphContinuityError> {
    match fence.state() {
        FenceState::Active { generation } => Ok(generation),
        other => Err(GirderGraphContinuityError::Graph(format!(
            "graph fence not Active (got {other:?})"
        ))),
    }
}

/// Deterministic [`WorkloadId`] derived from the graph id — matches
/// [`wasm_continuity_graph`]'s internal derivation so a caller can join
/// the two views if it ever wants to.
fn graph_workload_id(graph_id: &str) -> WorkloadId {
    let ComponentDigest::Blake3(hash) = ComponentDigest::blake3_of(graph_id.as_bytes());
    let mut uuid_bytes = [0u8; 16];
    uuid_bytes.copy_from_slice(&hash[..16]);
    WorkloadId::from_uuid(uuid::Uuid::from_bytes(uuid_bytes))
}

/// Deterministic [`WorkloadId`] derived from an actor name — matches
/// the sibling single-actor derivation in `wasm-continuity-girder`.
fn workload_id_for_actor(actor: &ActorName) -> WorkloadId {
    let ComponentDigest::Blake3(hash) = ComponentDigest::blake3_of(actor.0.as_bytes());
    let mut uuid_bytes = [0u8; 16];
    uuid_bytes.copy_from_slice(&hash[..16]);
    WorkloadId::from_uuid(uuid::Uuid::from_bytes(uuid_bytes))
}

/// Union across members. Duplicates are allowed — the policy layer is
/// free to dedupe.
fn aggregate_capability_requirements(
    members: &[GirderActorMember],
) -> Vec<CapabilityRequirement> {
    members
        .iter()
        .map(|m| {
            let s = &m.spawn_spec;
            let claims = serde_json::json!({
                "flavor": format!("{:?}", s.flavor),
                "exec_mode": format!("{:?}", s.exec_mode),
                "budgets": {
                    "max_linear_memory_bytes": s.budgets.max_linear_memory_bytes,
                    "mailbox_capacity": s.budgets.mailbox_capacity,
                    "restart_limit": s.budgets.restart_limit,
                },
            });
            CapabilityRequirement {
                name: format!("girder-actor:{}", m.actor),
                scope: Some("spawn".into()),
                claims,
            }
        })
        .collect()
}

/// String form of a [`NodeId`] used everywhere the placement layer
/// needs an id — matches the sibling crate so peer lookup finds the
/// peer we inserted.
fn destination_id_for(node: NodeId) -> String {
    format!("{:032x}", node.0)
}

fn destination_for(node: NodeId) -> Destination {
    let id = destination_id_for(node);
    let handoff_url = format!("girder://{id}");
    Destination {
        id,
        handoff_url,
        features: Vec::new(),
        metadata: serde_json::Value::Null,
    }
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use girder_core::{ActorFlavor, Budgets, ExecMode, ModuleRef};
    use wasm_continuity::{Generation, ProfileRegistry};

    fn dummy_component() -> ComponentIdentity {
        ComponentIdentity {
            name: "girder-graph".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"girder-graph"),
        }
    }

    fn dummy_spec(name: &str) -> SpawnSpec {
        SpawnSpec {
            module: ModuleRef::Path("does-not-exist.wasm".into()),
            name: ActorName::new(name),
            flavor: ActorFlavor::Component,
            exec_mode: ExecMode::Turn,
            init_args: Vec::new(),
            budgets: Budgets::default(),
            capability_grants: Vec::new(),
            capability_mode: None,
        }
    }

    #[test]
    fn graph_workload_id_is_stable_and_distinct() {
        let a1 = graph_workload_id("graph-a");
        let a2 = graph_workload_id("graph-a");
        let b = graph_workload_id("graph-b");
        assert_eq!(a1, a2, "same graph id → same workload id");
        assert_ne!(a1, b, "different graph ids → different workload ids");
    }

    #[test]
    fn aggregate_capability_requirements_is_one_per_member() {
        let members = vec![
            GirderActorMember {
                actor: ActorName::new("a"),
                spawn_spec: dummy_spec("a"),
            },
            GirderActorMember {
                actor: ActorName::new("b"),
                spawn_spec: dummy_spec("b"),
            },
        ];
        let caps = aggregate_capability_requirements(&members);
        assert_eq!(caps.len(), 2);
        assert_eq!(caps[0].name, "girder-actor:a");
        assert_eq!(caps[1].name, "girder-actor:b");
        assert_eq!(caps[0].scope.as_deref(), Some("spawn"));
    }

    #[test]
    fn add_actor_appends_in_insertion_order() {
        let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
        let mut graph = GirderActorGraph::new("shared-service", fence);
        graph.add_actor(ActorName::new("counter-a"), dummy_spec("counter-a"));
        graph.add_actor(ActorName::new("counter-b"), dummy_spec("counter-b"));

        assert_eq!(graph.graph_id(), "shared-service");
        assert_eq!(graph.members().len(), 2);
        assert_eq!(graph.members()[0].actor, ActorName::new("counter-a"));
        assert_eq!(graph.members()[1].actor, ActorName::new("counter-b"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn empty_graph_returns_empty_error_before_touching_runtime() {
        let source = Arc::new(Runtime::new().expect("Runtime::new"));
        let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
        let mut graph = GirderActorGraph::new("empty", fence);
        let gc = GirderGraphContinuity::new(
            Substrate::new(ProfileRegistry::new()),
            source,
            dummy_component(),
        );
        let err = gc
            .relocate_graph_with_continuity(
                &mut graph,
                &wasm_continuity_placement::LocalPolicy,
            )
            .expect_err("empty graph rejected");
        assert!(matches!(err, GirderGraphContinuityError::Empty));
    }
}
