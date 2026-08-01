//! Whole-graph continuity — Phase 9 §19.
//!
//! Every prior continuity crate moves ONE workload across a substrate
//! boundary. This crate moves N workloads together as a single migratable
//! unit: a **graph**. The design brief §19 calls this "whole-graph
//! continuity" and §31 names it the ingredient the eventual whole-service
//! graph migration needs. Phase 9 delivers the semantic MVP.
//!
//! The graph has:
//! * a [`GraphId`](GraphContinuity::graph_id) — a stable string identity that
//!   travels in the [`graph_id`](wasm_continuity::EnvelopeBody) field
//!   [`EnvelopeBody`](wasm_continuity::EnvelopeBody) has carried since
//!   Phase 1 for exactly this purpose;
//! * an ordered list of [`GraphMember`]s — each with its own
//!   [`WorkloadId`](wasm_continuity::WorkloadId),
//!   [`LogicalState`](wasm_continuity::LogicalState), resource handles, and
//!   in-flight [`EffectState`](wasm_continuity::EffectState) list;
//! * a graph-level [`FenceGuard`](wasm_continuity_fencing::FenceGuard) —
//!   quiesced once for the whole set, committed once when the destination
//!   acks activation, resumed once on abort.
//!
//! ## Envelope encoding
//!
//! One envelope carries the whole graph. Since
//! [`EnvelopeBody`](wasm_continuity::EnvelopeBody) has flat
//! `resource_state` / `effect_state` / `logical_state` fields, per-member
//! structure is preserved in two places:
//!
//! * The envelope's `resource_state` and `effect_state` vectors are the
//!   concatenation of every member's own; a
//!   [`GraphPayload`] JSON blob stored in `logical_state.bytes` records
//!   the `[start, end)` index range each member owns.
//! * The envelope's `workload_id` is a deterministic blake3 derivation of
//!   the graph id — stable across freeze/restore, independent of any
//!   member's own id, and independent of member ordering. `graph_id`
//!   itself is the authoritative graph-level identity.
//!
//! ## MVP scope
//!
//! Not tackled at this phase (see §31 for the roadmap):
//!
//! * Dependency ordering — members restore in insertion order; the
//!   graph does not yet compute a topological order from declared
//!   dependencies between members.
//! * Multi-envelope streaming — a single envelope carries the whole
//!   graph. Large graphs will eventually need chunking.
//!
//! Cross-workload effect reconciliation is available as an opt-in
//! extension: profiles that want to inspect siblings' just-rebound
//! state during their own effect reconciliation implement
//! [`GraphAwareReconciler`] and register through
//! [`GraphSubstrate::with_graph_aware`]. Profiles that stick with the
//! plain [`ResourceProfile`](wasm_continuity::ResourceProfile) trait
//! reconcile exactly as before — no per-member coordination.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use wasm_continuity::{
    CapabilityRequirement, ComponentIdentity, ContinuityEnvelope, EffectState, EnvelopeBody,
    EnvelopeError, Generation, LogicalEncoding, LogicalState, ProfileError, ReconciliationOutcome,
    ResourceProfile, ResourceState, RestoreContext, WorkloadId,
};
use wasm_continuity_driver::{DriverError, Substrate};
use wasm_continuity_fencing::{FenceError, FenceGuard, FenceState};

/// One member workload of a graph — the substrate inputs a caller would
/// otherwise hand to [`wasm_continuity_driver::Substrate::begin_freeze`]
/// for a single-workload freeze, minus the graph-scoped concerns
/// (component identity, source generation) that the graph resolves once
/// for the whole set.
#[derive(Debug, Clone)]
pub struct GraphMember {
    /// Stable per-member identity, distinct from the graph's overall id.
    pub workload_id: WorkloadId,
    /// The member workload's opaque state, treated as a black box.
    pub logical_state: LogicalState,
    /// Ordered list of resources the member holds. Each pair is
    /// `(profile_name, logical_id)` — the same shape
    /// [`FreezeRequest::resource_handles`](wasm_continuity_driver::FreezeRequest::resource_handles)
    /// takes.
    pub resource_handles: Vec<(String, String)>,
    /// In-flight or indeterminate effects the member wants carried
    /// across.
    pub effects: Vec<EffectState>,
}

/// A collection of workloads composed into a single migratable unit.
///
/// Every member workload retains its own
/// [`WorkloadId`](wasm_continuity::WorkloadId) and per-member fence
/// (which the graph does not own or drive — the caller manages member
/// fences separately if it wants members to also refuse mutations
/// while the graph is quiescing). The graph itself has a
/// [`GraphContinuity::graph_id`] that survives freeze/restore and a
/// graph-level [`FenceGuard`] the graph driver quiesces once for the
/// whole set.
pub struct GraphContinuity {
    graph_id: String,
    members: Vec<GraphMember>,
    fence: FenceGuard,
}

impl GraphContinuity {
    /// Construct an empty graph with the given id and fence. Populate
    /// with [`add_member`](Self::add_member) before freezing.
    #[must_use]
    pub fn new(graph_id: impl Into<String>, fence: FenceGuard) -> Self {
        Self {
            graph_id: graph_id.into(),
            members: Vec::new(),
            fence,
        }
    }

    /// Append `member` to the graph. Insertion order is the freeze /
    /// restore order — the same order per-member entries appear in the
    /// envelope's `resource_state` / `effect_state` concatenations and
    /// in [`GraphRestoreOutcome::members`].
    pub fn add_member(&mut self, member: GraphMember) {
        self.members.push(member);
    }

    /// Registered members in insertion order (also the freeze / restore
    /// order).
    #[must_use]
    pub fn members(&self) -> &[GraphMember] {
        &self.members
    }

    /// Stable graph identity as passed to [`Self::new`]; travels in the
    /// sealed envelope's `graph_id` field.
    #[must_use]
    pub fn graph_id(&self) -> &str {
        &self.graph_id
    }

    /// Borrow the graph-level [`FenceGuard`] the graph quiesces during a
    /// freeze.
    #[must_use]
    pub fn fence(&self) -> &FenceGuard {
        &self.fence
    }
}

/// Runtime-agnostic graph freeze/restore driver.
///
/// Wraps a [`Substrate`] (whose
/// [`ProfileRegistry`](wasm_continuity::ProfileRegistry) must cover
/// every profile any member references) plus one
/// [`ComponentIdentity`] used for the graph-wide
/// [`EnvelopeBody::component`](wasm_continuity::EnvelopeBody) field.
///
/// The driver deliberately does not open per-member freezes on the
/// wrapped [`Substrate`] — a graph-level fence quiesces the whole set
/// once, and the driver walks profiles directly (via
/// [`Substrate::profiles`]) to snapshot each member's resources into
/// the shared envelope. See the crate-level docs for the envelope
/// encoding.
pub struct GraphSubstrate {
    substrate: Substrate,
    component_template: ComponentIdentity,
    graph_aware: Option<GraphAwareRegistry>,
}

impl GraphSubstrate {
    /// Construct a graph substrate wrapping an existing single-workload
    /// [`Substrate`]. `component_template` is stamped into the graph
    /// envelope's [`EnvelopeBody::component`](wasm_continuity::EnvelopeBody)
    /// field.
    #[must_use]
    pub fn new(substrate: Substrate, component_template: ComponentIdentity) -> Self {
        Self {
            substrate,
            component_template,
            graph_aware: None,
        }
    }

    /// Attach a [`GraphAwareRegistry`] the graph consults first when
    /// reconciling effects during [`restore`](Self::restore).
    ///
    /// Optional — a graph substrate without one behaves exactly as
    /// today: every effect reconciles via
    /// [`ResourceProfile::reconcile_effect`](wasm_continuity::ResourceProfile::reconcile_effect)
    /// through the wrapped substrate's
    /// [`ProfileRegistry`](wasm_continuity::ProfileRegistry). Profiles
    /// that want visibility into siblings' just-rebound state
    /// implement [`GraphAwareReconciler`] and register here; profiles
    /// that don't stay in the plain registry and keep working
    /// unchanged.
    #[must_use]
    pub fn with_graph_aware(mut self, registry: GraphAwareRegistry) -> Self {
        self.graph_aware = Some(registry);
        self
    }

    /// Borrow the wrapped substrate. Escape hatch for callers that
    /// want to observe registered profiles or emit audit events
    /// through the substrate's sink outside the graph flow.
    #[must_use]
    pub fn substrate(&self) -> &Substrate {
        &self.substrate
    }

    /// Freeze the entire graph.
    ///
    /// Verifies the graph-level fence is `Active` at some generation
    /// `g`, transitions it `Active → Quiescing`, walks each member's
    /// `resource_handles` (calling each profile's
    /// [`freeze_resource`](wasm_continuity::ResourceProfile::freeze_resource))
    /// and concatenates the results into one envelope with
    /// [`graph_id`](wasm_continuity::EnvelopeBody) populated. Returns
    /// the sealed envelope plus a [`GraphFreezeHandle`] the caller
    /// hands back to [`commit_fence`](Self::commit_fence) or
    /// [`abort_freeze`](Self::abort_freeze) once the destination has
    /// responded.
    ///
    /// If any member's freeze fails the fence is rolled back to
    /// `Active` and no envelope is produced.
    pub fn freeze(
        &self,
        graph: &mut GraphContinuity,
    ) -> Result<(ContinuityEnvelope, GraphFreezeHandle), GraphError> {
        let source_generation = match graph.fence.state() {
            FenceState::Active { generation } => generation,
            other => {
                return Err(GraphError::Fence(FenceError::InvalidTransition {
                    from: other,
                    to: "graph freeze (expected Active)",
                }));
            }
        };

        graph.fence.quiesce()?;

        let mut resources: Vec<ResourceState> = Vec::new();
        let mut effects: Vec<EffectState> = Vec::new();
        let mut caps: Vec<CapabilityRequirement> = Vec::new();
        let mut member_entries: Vec<MemberEntry> = Vec::with_capacity(graph.members.len());

        for member in &graph.members {
            let resource_start = resources.len();
            for (profile_name, logical_id) in &member.resource_handles {
                let Some(profile) = self.substrate.profiles().get(profile_name) else {
                    let _ = graph.fence.resume();
                    return Err(GraphError::Member {
                        workload_id: member.workload_id,
                        source: DriverError::UnknownProfile(profile_name.clone()),
                    });
                };
                let state = match profile.freeze_resource(logical_id) {
                    Ok(state) => state,
                    Err(e) => {
                        let _ = graph.fence.resume();
                        return Err(GraphError::Member {
                            workload_id: member.workload_id,
                            source: DriverError::Profile(e),
                        });
                    }
                };
                caps.extend(profile.capability_requirements(logical_id));
                resources.push(state);
            }
            let resource_end = resources.len();

            let effect_start = effects.len();
            effects.extend(member.effects.iter().cloned());
            let effect_end = effects.len();

            member_entries.push(MemberEntry {
                workload_id: member.workload_id,
                logical_state: member.logical_state.clone(),
                resource_start,
                resource_end,
                effect_start,
                effect_end,
            });
        }

        let payload = GraphPayload {
            members: member_entries,
        };
        let logical_bytes = match serde_json::to_vec(&payload) {
            Ok(b) => b,
            Err(e) => {
                let _ = graph.fence.resume();
                return Err(GraphError::Serde(e));
            }
        };
        let graph_logical = LogicalState::new(LogicalEncoding::Json, logical_bytes);

        let body = EnvelopeBody::new(
            graph_workload_id(&graph.graph_id),
            source_generation,
            self.component_template.clone(),
            graph_logical,
        )
        .with_graph_id(graph.graph_id.clone())
        .with_resource_state(resources)
        .with_effect_state(effects)
        .with_capability_requirements(caps);

        let envelope = match body.seal() {
            Ok(env) => env,
            Err(e) => {
                let _ = graph.fence.resume();
                return Err(GraphError::Envelope(e));
            }
        };

        Ok((
            envelope,
            GraphFreezeHandle {
                graph_id: graph.graph_id.clone(),
                source_generation,
                member_workload_ids: graph.members.iter().map(|m| m.workload_id).collect(),
            },
        ))
    }

    /// Commit the graph fence on receipt of the destination's
    /// `Activated` ack. Verifies `handle` matches `graph` and then
    /// drives the fence `Quiescing → Fenced`.
    // handle is taken by value on purpose: a GraphFreezeHandle names
    // one in-flight graph freeze and may be spent by exactly one of
    // commit_fence or abort_freeze.
    #[allow(clippy::needless_pass_by_value)]
    pub fn commit_fence(
        &self,
        handle: GraphFreezeHandle,
        graph: &GraphContinuity,
    ) -> Result<(), GraphError> {
        Self::verify_handle_matches(&handle, graph)?;
        graph.fence.commit_fence()?;
        Ok(())
    }

    /// Abort the graph freeze on receipt of a `Rejected` ack or a
    /// transport failure. Verifies `handle` matches `graph` and then
    /// drives the fence `Quiescing → Active`. The `reason` is accepted
    /// for API symmetry with the single-workload driver; MVP does not
    /// route it into an audit sink at the graph level.
    // handle is taken by value on purpose: see commit_fence.
    #[allow(clippy::needless_pass_by_value)]
    pub fn abort_freeze(
        &self,
        handle: GraphFreezeHandle,
        graph: &GraphContinuity,
        _reason: String,
    ) -> Result<(), GraphError> {
        Self::verify_handle_matches(&handle, graph)?;
        graph.fence.resume()?;
        Ok(())
    }

    /// Restore a graph envelope on the destination.
    ///
    /// Rejects envelopes with no [`graph_id`](wasm_continuity::EnvelopeBody)
    /// as [`GraphError::NotAGraph`], then runs a two-phase restore:
    ///
    /// 1. **Rebind** — walks every member in insertion order and
    ///    hands its resource slice to
    ///    [`Substrate::restore_resources`](wasm_continuity_driver::Substrate::restore_resources)
    ///    via a per-member envelope. Each successful rebind is
    ///    recorded in a [`MemberRebindSummary`] that later members
    ///    can inspect.
    /// 2. **Reconcile** — walks every member in the same order and,
    ///    for each effect, either invokes
    ///    [`GraphAwareReconciler::reconcile_effect_graph_aware`] when
    ///    the effect's profile is registered in the attached
    ///    [`GraphAwareRegistry`] or falls back to plain
    ///    [`ResourceProfile::reconcile_effect`](wasm_continuity::ResourceProfile::reconcile_effect).
    ///    The [`GraphRebindContext`] handed to graph-aware
    ///    reconcilers contains every earlier member's rebind summary;
    ///    the current member's own summary is deliberately excluded
    ///    so a profile cannot short-circuit into its own just-rebound
    ///    state.
    ///
    /// Envelope-level preflight (integrity, generation regression,
    /// profile-name presence across the full concatenated
    /// `resource_state`) runs once before either phase, via
    /// [`Substrate::preflight_restore`](wasm_continuity_driver::Substrate::preflight_restore).
    ///
    /// The activated generation is graph-wide: every member's
    /// [`MemberRestoreOutcome::activated_generation`] is the same value
    /// (`envelope.body.source_generation.next()`). Members do not
    /// independently advance generations in this MVP.
    pub fn restore(
        &self,
        envelope: &ContinuityEnvelope,
        destination_generation: Generation,
    ) -> Result<GraphRestoreOutcome, GraphError> {
        let graph_id = envelope
            .body
            .graph_id
            .clone()
            .ok_or(GraphError::NotAGraph)?;

        let graph_workload_id = envelope.body.workload_id;
        let source_generation = envelope.body.source_generation;

        // Envelope-level preflight — integrity, generation, and
        // profile-name presence across the concatenated resource_state.
        self.substrate
            .preflight_restore(envelope, destination_generation)
            .map_err(|source| GraphError::Member {
                workload_id: graph_workload_id,
                source,
            })?;

        let activated_generation = source_generation.next().ok_or(GraphError::Member {
            workload_id: graph_workload_id,
            source: DriverError::GenerationOverflow(source_generation),
        })?;

        let payload: GraphPayload =
            serde_json::from_slice(&envelope.body.logical_state.bytes)?;

        // --- Phase 1: rebind every member's resources in order. ---
        let mut rebind_summaries: Vec<MemberRebindSummary> =
            Vec::with_capacity(payload.members.len());
        for entry in &payload.members {
            let resource_slice = envelope
                .body
                .resource_state
                .get(entry.resource_start..entry.resource_end)
                .ok_or(GraphError::CorruptPayload)?;
            let effect_slice = envelope
                .body
                .effect_state
                .get(entry.effect_start..entry.effect_end)
                .ok_or(GraphError::CorruptPayload)?;

            // Build a per-member envelope that carries only this
            // member's resources + effects. restore_resources uses
            // envelope.body.workload_id for audit context, so this
            // way ResourceRebound events fire against the member's
            // own id rather than the graph-derived one.
            let member_body = EnvelopeBody::new(
                entry.workload_id,
                source_generation,
                self.component_template.clone(),
                entry.logical_state.clone(),
            )
            .with_resource_state(resource_slice.to_vec())
            .with_effect_state(effect_slice.to_vec());
            let member_envelope = member_body.seal()?;

            let ctx = RestoreContext::new(entry.workload_id, activated_generation);
            self.substrate
                .restore_resources(&member_envelope, &ctx)
                .map_err(|source| GraphError::Member {
                    workload_id: entry.workload_id,
                    source,
                })?;

            let resource_handles = resource_slice
                .iter()
                .map(|r| (r.profile.clone(), r.logical_id.clone()))
                .collect();
            rebind_summaries.push(MemberRebindSummary {
                workload_id: entry.workload_id,
                logical_state: entry.logical_state.clone(),
                resource_handles,
            });
        }

        // --- Phase 2: reconcile every member's effects with
        // visibility into earlier members' rebind state. ---
        let mut members = Vec::with_capacity(payload.members.len());
        for (idx, entry) in payload.members.iter().enumerate() {
            let effect_slice = envelope
                .body
                .effect_state
                .get(entry.effect_start..entry.effect_end)
                .ok_or(GraphError::CorruptPayload)?;

            let ctx = GraphRebindContext {
                already_rebound: &rebind_summaries[..idx],
            };
            let mut reconciliations: Vec<(String, ReconciliationOutcome)> =
                Vec::with_capacity(effect_slice.len());
            for effect in effect_slice {
                let outcome = self.reconcile_one_effect(entry.workload_id, effect, &ctx)?;
                reconciliations.push((effect.operation_id.clone(), outcome));
            }

            members.push(MemberRestoreOutcome {
                workload_id: entry.workload_id,
                activated_generation,
                reconciliations,
                logical_state: entry.logical_state.clone(),
            });
        }

        Ok(GraphRestoreOutcome { graph_id, members })
    }

    /// Reconcile one effect, consulting the graph-aware registry
    /// first and falling back to the plain profile registry.
    fn reconcile_one_effect(
        &self,
        member_workload_id: WorkloadId,
        effect: &EffectState,
        ctx: &GraphRebindContext<'_>,
    ) -> Result<ReconciliationOutcome, GraphError> {
        if let Some(graph_aware) = self
            .graph_aware
            .as_ref()
            .and_then(|reg| reg.get(&effect.profile))
        {
            return graph_aware
                .reconcile_effect_graph_aware(effect, ctx)
                .map_err(|source| GraphError::Member {
                    workload_id: member_workload_id,
                    source: DriverError::Profile(source),
                });
        }

        let profile = self.substrate.profiles().get(&effect.profile).ok_or_else(|| {
            GraphError::Member {
                workload_id: member_workload_id,
                source: DriverError::UnknownProfile(effect.profile.clone()),
            }
        })?;
        profile
            .reconcile_effect(effect)
            .map_err(|source| GraphError::Member {
                workload_id: member_workload_id,
                source: DriverError::Profile(source),
            })
    }

    fn verify_handle_matches(
        handle: &GraphFreezeHandle,
        graph: &GraphContinuity,
    ) -> Result<(), GraphError> {
        if handle.graph_id != graph.graph_id {
            return Err(GraphError::GraphIdMismatch {
                envelope: handle.graph_id.clone(),
                expected: graph.graph_id.clone(),
            });
        }
        Ok(())
    }
}

/// Opaque token returned by [`GraphSubstrate::freeze`] and consumed by
/// exactly one of [`GraphSubstrate::commit_fence`] or
/// [`GraphSubstrate::abort_freeze`]. Deliberately neither `Clone` nor
/// `Copy` so the type system enforces single-use.
#[derive(Debug)]
pub struct GraphFreezeHandle {
    graph_id: String,
    source_generation: Generation,
    member_workload_ids: Vec<WorkloadId>,
}

impl GraphFreezeHandle {
    /// Graph identifier this handle was minted for.
    #[must_use]
    pub fn graph_id(&self) -> &str {
        &self.graph_id
    }

    /// Generation the source graph was at when the freeze began.
    #[must_use]
    pub fn source_generation(&self) -> Generation {
        self.source_generation
    }

    /// Every member workload id captured by this freeze, in insertion
    /// order.
    #[must_use]
    pub fn member_workload_ids(&self) -> &[WorkloadId] {
        &self.member_workload_ids
    }
}

/// Result of a successful [`GraphSubstrate::restore`].
#[derive(Debug, Clone)]
pub struct GraphRestoreOutcome {
    /// Graph identifier restored.
    pub graph_id: String,
    /// Per-member restore results in the same order the members were
    /// frozen.
    pub members: Vec<MemberRestoreOutcome>,
}

/// One member's slice of a graph restore.
#[derive(Debug, Clone)]
pub struct MemberRestoreOutcome {
    /// The member's stable workload id.
    pub workload_id: WorkloadId,
    /// The destination generation the member was activated at.
    pub activated_generation: Generation,
    /// Per-effect reconciliation results paired with the effect's
    /// `operation_id`.
    pub reconciliations: Vec<(String, ReconciliationOutcome)>,
    /// Opaque bytes the caller uses to hydrate the member's workload.
    pub logical_state: LogicalState,
}

/// Summary of what got restored on the destination for one
/// already-rebound member — usable as context by
/// [`GraphAwareReconciler`] impls.
///
/// Read-only: the graph publishes it after Phase 1 (resource
/// rebinding) finishes for that member, so a later member's effect
/// reconciliation can consult it. The summary intentionally does
/// **not** include reconciliation outcomes — Phase 2 has not run yet
/// when siblings inspect it.
#[derive(Debug, Clone)]
pub struct MemberRebindSummary {
    /// The member's stable workload id.
    pub workload_id: WorkloadId,
    /// The logical state bytes the source member carried across.
    /// Copied verbatim from the envelope; a reconciler that knows
    /// the member's schema can deserialize it.
    pub logical_state: LogicalState,
    /// `(profile_name, logical_id)` pairs the member holds after
    /// rebind. Mirrors the shape
    /// [`GraphMember::resource_handles`] took at freeze time.
    pub resource_handles: Vec<(String, String)>,
}

/// Read-only view over every member that finished Phase 1 before the
/// current member's Phase 2 effect reconciliation started.
///
/// Handed to [`GraphAwareReconciler::reconcile_effect_graph_aware`]
/// so a reconciler can, for example, refuse to `Succeed` an effect
/// whose source-side outcome depended on a sibling that failed to
/// rebind. Members appear in insertion order and the slice contains
/// every member that comes *before* the current one — the current
/// member's own summary is deliberately excluded so a profile cannot
/// short-circuit into its own just-rebound state.
#[derive(Debug, Clone, Copy)]
pub struct GraphRebindContext<'a> {
    /// Members that finished Phase 1 before the current effect
    /// reconciliation started. Empty for the first member.
    pub already_rebound: &'a [MemberRebindSummary],
}

/// Opt-in extension of [`ResourceProfile`] for profiles that want to
/// see graph context when reconciling effects.
///
/// The default [`reconcile_effect`](ResourceProfile::reconcile_effect)
/// path keeps working unchanged for every existing profile; profiles
/// opt into cross-workload awareness by *also* implementing this
/// trait and being registered in a [`GraphAwareRegistry`] attached to
/// the [`GraphSubstrate`] via
/// [`GraphSubstrate::with_graph_aware`]. The graph substrate consults
/// this trait *only* inside its Phase 2 reconcile step; single-workload
/// [`Substrate`] flows never invoke it.
pub trait GraphAwareReconciler: ResourceProfile {
    /// Reconcile an effect with visibility into siblings' rebound
    /// state.
    ///
    /// The default implementation delegates to plain
    /// [`ResourceProfile::reconcile_effect`], so a profile that opts
    /// in but only cares about its own state gets a clean fallback
    /// without having to duplicate its reconciliation logic.
    fn reconcile_effect_graph_aware(
        &self,
        effect: &EffectState,
        ctx: &GraphRebindContext<'_>,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        let _ = ctx;
        self.reconcile_effect(effect)
    }
}

/// Registry of graph-aware profiles, parallel to (not replacing) the
/// substrate's [`ProfileRegistry`](wasm_continuity::ProfileRegistry).
///
/// A profile may live in one, both, or neither: the graph consults
/// this registry first during reconcile and falls back to the
/// substrate's plain registry when a profile name is missing here.
/// Backed by a [`BTreeMap`] so iteration order is deterministic — a
/// property audit code and tests both benefit from.
pub struct GraphAwareRegistry {
    profiles: BTreeMap<String, Box<dyn GraphAwareReconciler + Send + Sync>>,
}

impl GraphAwareRegistry {
    /// An empty registry — call [`Self::register`] to populate.
    #[must_use]
    pub fn new() -> Self {
        Self {
            profiles: BTreeMap::new(),
        }
    }

    /// Register a graph-aware profile. If a profile with the same
    /// [`ResourceProfile::name`] is already present, it is replaced
    /// silently — matching the semantics of
    /// [`ProfileRegistry::register`](wasm_continuity::ProfileRegistry::register).
    pub fn register(&mut self, profile: Box<dyn GraphAwareReconciler + Send + Sync>) {
        let key = profile.name().to_owned();
        self.profiles.insert(key, profile);
    }

    /// Look up a registered profile by name. Returns `None` if no
    /// graph-aware profile is registered under `name` — the graph
    /// substrate will fall back to the plain registry in that case.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&(dyn GraphAwareReconciler + Send + Sync)> {
        self.profiles.get(name).map(std::convert::AsRef::as_ref)
    }
}

impl Default for GraphAwareRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for GraphAwareRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphAwareRegistry")
            .field("profiles", &self.profiles.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Errors returned by [`GraphSubstrate`] freeze / restore paths.
#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    /// A per-member operation refused; wraps the underlying
    /// [`DriverError`] with the offending workload's id.
    #[error("driver error for member workload {workload_id}: {source}")]
    Member {
        /// Member whose per-workload substrate call refused.
        workload_id: WorkloadId,
        /// Underlying driver error.
        #[source]
        source: DriverError,
    },
    /// The graph-level [`FenceGuard`] rejected a transition.
    #[error("fence error: {0}")]
    Fence(#[from] FenceError),
    /// The graph envelope failed integrity or shape validation.
    #[error("envelope error: {0}")]
    Envelope(#[from] EnvelopeError),
    /// The graph-payload JSON blob failed to (de)serialize.
    #[error("graph state serialization: {0}")]
    Serde(#[from] serde_json::Error),
    /// An envelope handed to a graph restore had no `graph_id` set.
    #[error("envelope carries no graph_id — cannot restore as graph")]
    NotAGraph,
    /// The envelope's `graph_id` does not match the graph the caller
    /// asked the substrate to restore.
    #[error("graph_id mismatch: envelope has '{envelope}' expected '{expected}'")]
    GraphIdMismatch {
        /// `graph_id` carried by the envelope.
        envelope: String,
        /// `graph_id` the caller asked to restore.
        expected: String,
    },
    /// The graph-payload's `[start, end)` ranges are outside the
    /// envelope's sealed `resource_state` / `effect_state` vectors.
    #[error("graph payload references envelope indices outside the sealed vectors")]
    CorruptPayload,
}

/// JSON blob stored in [`EnvelopeBody::logical_state`] for a graph
/// envelope. Records per-member logical state plus the `[start, end)`
/// ranges each member owns within the envelope's concatenated
/// `resource_state` and `effect_state` vectors.
#[derive(Serialize, Deserialize)]
struct GraphPayload {
    members: Vec<MemberEntry>,
}

#[derive(Serialize, Deserialize)]
struct MemberEntry {
    workload_id: WorkloadId,
    logical_state: LogicalState,
    resource_start: usize,
    resource_end: usize,
    effect_start: usize,
    effect_end: usize,
}

/// Derive a stable [`WorkloadId`] from a graph id.
///
/// The envelope's `workload_id` slot must contain a valid id — but at
/// the graph level the authoritative identity is `graph_id`, and no
/// member's own id fits without being semantically overloaded. We
/// derive a synthetic id from `blake3(graph_id)` truncated to 16
/// bytes: deterministic across freezes, independent of member ordering
/// or count, and cheap. `blake3` is already a workspace dep for
/// [`wasm_continuity::Integrity`] so this adds no new supply-chain
/// surface.
fn graph_workload_id(graph_id: &str) -> WorkloadId {
    let hash = blake3::hash(graph_id.as_bytes());
    let bytes = hash.as_bytes();
    let mut uuid_bytes = [0u8; 16];
    uuid_bytes.copy_from_slice(&bytes[..16]);
    WorkloadId::from_uuid(Uuid::from_bytes(uuid_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_workload_id_is_stable_across_calls() {
        let a = graph_workload_id("my-graph");
        let b = graph_workload_id("my-graph");
        assert_eq!(a, b);
    }

    #[test]
    fn graph_workload_id_differs_per_graph() {
        let a = graph_workload_id("graph-a");
        let b = graph_workload_id("graph-b");
        assert_ne!(a, b);
    }

    #[test]
    fn empty_graph_freeze_produces_envelope_with_no_members() {
        use wasm_continuity::{ComponentDigest, ProfileRegistry};

        let workload_id = WorkloadId::new();
        let fence = FenceGuard::new(workload_id, Generation::zero());
        let mut graph = GraphContinuity::new("empty", fence);

        let component = ComponentIdentity {
            name: "graph".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"graph"),
        };
        let substrate = Substrate::new(ProfileRegistry::new());
        let driver = GraphSubstrate::new(substrate, component);

        let (envelope, handle) = driver.freeze(&mut graph).expect("empty freeze");
        assert_eq!(envelope.body.graph_id.as_deref(), Some("empty"));
        assert!(envelope.body.resource_state.is_empty());
        assert!(envelope.body.effect_state.is_empty());
        driver.commit_fence(handle, &graph).unwrap();
        assert!(matches!(
            graph.fence().state(),
            FenceState::Fenced { .. }
        ));
    }

    #[test]
    fn abort_returns_fence_to_active() {
        use wasm_continuity::{ComponentDigest, ProfileRegistry};

        let workload_id = WorkloadId::new();
        let fence = FenceGuard::new(workload_id, Generation::zero());
        let mut graph = GraphContinuity::new("resume-test", fence);

        let component = ComponentIdentity {
            name: "graph".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"graph"),
        };
        let substrate = Substrate::new(ProfileRegistry::new());
        let driver = GraphSubstrate::new(substrate, component);

        let (_envelope, handle) = driver.freeze(&mut graph).unwrap();
        driver
            .abort_freeze(handle, &graph, "test".into())
            .expect("abort");
        assert!(matches!(
            graph.fence().state(),
            FenceState::Active { .. }
        ));
    }

    #[test]
    fn commit_rejects_handle_from_a_different_graph() {
        use wasm_continuity::{ComponentDigest, ProfileRegistry};

        let component = ComponentIdentity {
            name: "graph".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"graph"),
        };
        let substrate = Substrate::new(ProfileRegistry::new());
        let driver = GraphSubstrate::new(substrate, component);

        let fence_a = FenceGuard::new(WorkloadId::new(), Generation::zero());
        let fence_b = FenceGuard::new(WorkloadId::new(), Generation::zero());
        let mut graph_a = GraphContinuity::new("graph-a", fence_a);
        let graph_b = GraphContinuity::new("graph-b", fence_b);

        let (_envelope, handle) = driver.freeze(&mut graph_a).unwrap();
        let err = driver.commit_fence(handle, &graph_b).unwrap_err();
        assert!(matches!(err, GraphError::GraphIdMismatch { .. }));
        // graph_a's fence stays Quiescing — the wrong-target commit
        // did nothing to it.
        assert!(matches!(
            graph_a.fence().state(),
            FenceState::Quiescing { .. }
        ));
    }
}
