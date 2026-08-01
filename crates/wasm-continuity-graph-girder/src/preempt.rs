//! Coordinated preemption for a graph of Girder actors.
//!
//! The rest of this crate composes graph continuity with Girder actor
//! relocation *cooperatively* — the source-side orchestrator asks each
//! member for its state at a natural safe point via the actor's
//! `wasm-continuity:actor/lifecycle.freeze` export. That is the
//! whole-graph analog of [`wasm_continuity_girder::GirderContinuity`].
//!
//! This module adds a graph-level analog of Track #1(b): a single
//! external signal that freezes **every** actor in the graph at its next
//! yield safe point. It is the graph analog of
//! [`wasm_continuity_girder::PreemptibleActorSupervisor::request_freeze`]
//! — driven by an operator API, a policy engine, or a scheduler that
//! decides "the whole graph must snapshot now" without asking the
//! guests to cooperate.
//!
//! # Design
//!
//! [`PreemptibleGraphCoordinator`] owns a list of `(supervisor, actor)`
//! member handles. Each handle points at a live actor previously spawned
//! on the referenced [`PreemptibleActorSupervisor`] and dispatching
//! under [`wasm_continuity_girder::ActorSlot::dispatch_deferred`] — the
//! coordinator-mode counterpart to
//! `dispatch(ResumePolicy::ReturnEnvelope)` that hands
//! `(envelope, FreezeHandle)` to the coordinator instead of committing
//! the fence itself.
//!
//! On [`PreemptibleGraphCoordinator::request_graph_freeze`] the
//! coordinator fans out one thread per member; each thread issues
//! [`PreemptibleActorSupervisor::request_freeze_deferred`], joins, then
//! decides atomically:
//!
//! * If **every** member's `request_freeze_deferred` returns a
//!   [`DeferredFreezeCapture`] within `timeout`, the coordinator
//!   commits every fence (`Quiescing → Fenced`), packages every
//!   per-member envelope into one [`GraphEnvelope`], and returns a
//!   [`GraphPreemptionOutcome`] carrying that envelope, the per-member
//!   freeze latencies, and the total wall-clock elapsed.
//! * If **any** member's `request_freeze_deferred` errors or times out,
//!   the coordinator aborts every successfully-captured fence
//!   (`Quiescing → Active`) — every member's authority is restored to
//!   the pre-freeze state — and returns
//!   [`GraphPreemptionError::PartialFailure`] listing successes +
//!   failures.
//!
//! # Atomicity + rollback
//!
//! The deferred-dispatch shape makes the atomic-rollback story clean:
//! fences do not transition terminally until every member has
//! successfully produced a capture. Under the MVP's previous shape
//! (`request_freeze` + `dispatch(ThawInPlace|ReturnEnvelope)`) a
//! coordinator could not undo an already-committed fence, so rollback
//! only worked cleanly under [`ResumePolicy::ThawInPlace`]. The
//! deferred shape defers commit/abort until the coordinator has
//! everyone's capture in hand, so ALL members' fences uniformly land
//! at either `Fenced` (happy path) or `Active` (rollback path)
//! regardless of what the caller's dispatch policy would have been.
//!
//! Trade-off: the actors are terminated by `dispatch_deferred`
//! whichever way the coordinator decides. On rollback, if the caller
//! wants the actors to keep serving mutations they must re-dispatch —
//! the fences are back to `Active` but no one is driving the guest.
//! This is the intended semantics: coordinated freeze is a
//! "checkpoint-or-migrate" primitive, not an "invisible peek" one.
//!
//! # Non-goals
//!
//! * No 2-phase commit across networked runtimes. In-process
//!   coordination only.
//! * No live-migration of the graph — the coordinator produces a
//!   [`GraphEnvelope`]; onwards restore onto a destination graph is a
//!   follow-up (the cooperative `relocate_graph_with_continuity` path
//!   in [`crate::GirderGraphContinuity`] shows the shape restore will
//!   eventually take).
//! * No cross-workload effect reconciliation on freeze — per-member
//!   envelopes are built independently. Callers wanting graph-aware
//!   restore behaviour drive a
//!   [`wasm_continuity_graph::GraphSubstrate`] on the destination side
//!   with the per-member envelopes rebuilt into a
//!   [`wasm_continuity_graph::GraphContinuity`].

use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use girder_core::ActorName;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use wasm_continuity::{ContinuityEnvelope, EnvelopeBody, EnvelopeError, Integrity};
use wasm_continuity_girder::{
    DeferredFreezeCapture, PreemptibleActorSupervisor, SupervisorError,
};

// Re-export so downstream callers of the coordinator don't need to add a
// direct dependency on wasm-continuity-preemption-wasmtime just to name
// the dispatch policy they hand to the underlying supervisor. Cooperative
// (non-deferred) callers still use `ResumePolicy` for
// `ActorSlot::dispatch`; the deferred-dispatch coordinator flow does not
// take one.
pub use wasm_continuity_preemption_wasmtime::ResumePolicy;

// ---------------------------------------------------------------------------
// Serde helpers for `GraphEnvelope` / `GraphMemberSnapshot`
// ---------------------------------------------------------------------------
//
// `GraphEnvelope` and `GraphMemberSnapshot` derive Serialize + Deserialize
// so callers can hand a graph freeze outcome across a serde wire (JSON,
// postcard, etc.) without wrapper types. Two fields need helper modules:
//
// * `integrity_digest: [u8; 32]` — serde's default for `[u8; N]` is a
//   sequence-of-integers, which is verbose in JSON and inconsistent with
//   how `ContinuityEnvelope::integrity` (also a 32-byte BLAKE3) is
//   already encoded (lowercase hex, see `wasm_continuity::hex_bytes32`).
//   [`digest32_ser`] mirrors that hex encoding here — the graph digest
//   and per-member envelope digests are consequently the same shape on
//   the wire.
//
// * `actor: ActorName` — `girder-core::ActorName` is a `pub struct
//   ActorName(pub String)` and deliberately carries no serde derives
//   (girder-core is dependency-free by design). [`actor_name_ser`]
//   projects it to a bare string on the wire and reconstructs the
//   newtype on deserialize via `ActorName::new`.
mod digest32_ser {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        let mut buf = [0u8; 64];
        for (i, byte) in bytes.iter().enumerate() {
            buf[i * 2] = to_hex_nibble(byte >> 4);
            buf[i * 2 + 1] = to_hex_nibble(byte & 0x0f);
        }
        // Safe: to_hex_nibble only emits ASCII.
        let hex = std::str::from_utf8(&buf).expect("hex output is ASCII");
        s.serialize_str(hex)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        if s.len() != 64 {
            return Err(serde::de::Error::custom("expected 64 hex chars"));
        }
        let mut out = [0u8; 32];
        for (i, chunk) in s.as_bytes().chunks_exact(2).enumerate() {
            let hi = from_hex_nibble(chunk[0]).map_err(serde::de::Error::custom)?;
            let lo = from_hex_nibble(chunk[1]).map_err(serde::de::Error::custom)?;
            out[i] = (hi << 4) | lo;
        }
        Ok(out)
    }

    const fn to_hex_nibble(n: u8) -> u8 {
        match n {
            0..=9 => b'0' + n,
            10..=15 => b'a' + (n - 10),
            _ => b'?',
        }
    }

    const fn from_hex_nibble(c: u8) -> Result<u8, &'static str> {
        match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            b'A'..=b'F' => Ok(c - b'A' + 10),
            _ => Err("invalid hex character"),
        }
    }
}

mod actor_name_ser {
    use girder_core::ActorName;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(name: &ActorName, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&name.0)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ActorName, D::Error> {
        let s = String::deserialize(d)?;
        Ok(ActorName::new(s))
    }
}

// ---------------------------------------------------------------------------
// Member handle
// ---------------------------------------------------------------------------

/// One member of a [`PreemptibleGraphCoordinator`].
///
/// Points at an actor already spawned on `supervisor` via
/// [`PreemptibleActorSupervisor::spawn`]. The coordinator does not
/// validate at construction time that `actor` is registered on
/// `supervisor` — a mismatch surfaces at
/// [`PreemptibleGraphCoordinator::request_graph_freeze`] as
/// [`SupervisorError::UnknownActor`] wrapped in
/// [`GraphPreemptionError::PartialFailure`].
#[derive(Clone)]
pub struct GraphMemberHandle {
    /// The supervisor hosting this member's actor. Multiple members
    /// may share a supervisor.
    pub supervisor: Arc<PreemptibleActorSupervisor>,
    /// Name of the actor previously registered with `supervisor` via
    /// [`PreemptibleActorSupervisor::spawn`].
    pub actor: ActorName,
}

impl std::fmt::Debug for GraphMemberHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphMemberHandle")
            .field("actor", &self.actor)
            // supervisor: opaque Arc, only address is meaningful
            .field("supervisor_addr", &Arc::as_ptr(&self.supervisor))
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Outcome + error types
// ---------------------------------------------------------------------------

/// Result of a successful
/// [`PreemptibleGraphCoordinator::request_graph_freeze`].
///
/// `envelope` is the single graph-level envelope, whose `members` are
/// in the same order the caller registered them via
/// [`PreemptibleGraphCoordinator::add_member`]. `freeze_latencies`
/// records per-member freeze latency (time from `request_graph_freeze`
/// entry to that member's capture arriving), keyed by actor name.
/// `total_wall_clock` is the wall-clock span from `request_graph_freeze`
/// entry to the final member acknowledging — bounded by `timeout`.
#[derive(Debug, Clone)]
pub struct GraphPreemptionOutcome {
    /// Identifier the coordinator was constructed with; also the
    /// [`GraphEnvelope::graph_id`].
    pub graph_id: String,
    /// The graph-level envelope wrapping every member's freeze snapshot.
    pub envelope: GraphEnvelope,
    /// Per-actor freeze latency (time from `request_graph_freeze` entry
    /// to that member's capture arriving).
    pub freeze_latencies: HashMap<ActorName, Duration>,
    /// Wall-clock span across the whole coordinated freeze — bounded
    /// by the caller-supplied `timeout`.
    pub total_wall_clock: Duration,
}

/// One member's slice of a [`GraphEnvelope`].
///
/// `envelope` is the per-actor [`ContinuityEnvelope`] the coordinator
/// re-built from a [`DeferredFreezeCapture`] after every member's
/// capture arrived — byte-identical (modulo canonicalization order) to
/// the envelope [`wasm_continuity_driver::Substrate::begin_freeze`]
/// would have sealed had `request_freeze` been called directly.
///
/// # Wire format
///
/// Derives `Serialize` + `Deserialize` so callers can hand a
/// [`GraphEnvelope`] over a JSON (or any other serde-compatible) wire
/// without wrapper types. `actor` is encoded as a plain string (Girder's
/// `ActorName` is a newtype around `String` but does not carry serde
/// derives upstream; the [`actor_name_ser`] helper mirrors it as a bare
/// string on the wire and reconstructs the [`ActorName`] on the way
/// back).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphMemberSnapshot {
    /// The actor whose logical state this envelope carries.
    #[serde(with = "actor_name_ser")]
    pub actor: ActorName,
    /// The sealed per-actor envelope; verify with
    /// [`ContinuityEnvelope::verify_integrity`].
    pub envelope: ContinuityEnvelope,
}

/// Graph-level envelope produced by
/// [`PreemptibleGraphCoordinator::request_graph_freeze`]. Bundles N
/// per-member envelopes with a graph identity + an integrity digest
/// computed over the concatenated member envelope integrities.
///
/// The digest is a plain BLAKE3 over the concatenation of every
/// member's envelope integrity (32 bytes each, member-insertion
/// order); it does NOT authenticate the whole graph body against the
/// members' canonical bytes — the per-member envelopes already carry
/// their own [`Integrity`] digests for that. Instead, this digest
/// binds the SET of members together so a downstream consumer can
/// detect member reordering, duplication, or substitution across the
/// graph boundary.
///
/// This is the coordinator equivalent of the shape
/// [`wasm_continuity_graph::GraphSubstrate::freeze`] produces, but
/// with per-member sealed envelopes rather than one graph envelope
/// with member offsets — a shape the preempt-supervisor freeze
/// pipeline naturally fits, since each member's `begin_freeze` runs
/// independently and produces its own envelope.
///
/// # Wire format
///
/// Derives `Serialize` + `Deserialize` so a whole graph freeze outcome
/// can hand off across a serde wire (JSON, postcard, etc.) with no
/// wrapper types. `integrity_digest` is encoded as lowercase hex to
/// match [`Integrity::Blake3`]'s wire shape in
/// [`ContinuityEnvelope`] — same 64-char string form the per-member
/// envelope digests already use.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphEnvelope {
    /// Stable identifier for the graph; matches the coordinator's
    /// [`PreemptibleGraphCoordinator::graph_id`].
    pub graph_id: String,
    /// Per-member sealed snapshots in the same order the coordinator's
    /// members were registered.
    pub members: Vec<GraphMemberSnapshot>,
    /// BLAKE3 over the concatenation of each member envelope's
    /// integrity bytes (member-insertion order). See type-level doc
    /// for what the digest does and does not authenticate.
    #[serde(with = "digest32_ser")]
    pub integrity_digest: [u8; 32],
}

impl GraphEnvelope {
    /// Recompute the integrity digest from the current member list
    /// and compare against [`Self::integrity_digest`]. Returns
    /// `Ok(())` on match — proves member ordering + identity have not
    /// been tampered with since the coordinator sealed the envelope.
    ///
    /// # Errors
    ///
    /// Returns [`EnvelopeError::IntegrityMismatch`] if the recomputed
    /// digest differs from the stored one.
    pub fn verify_integrity(&self) -> Result<(), EnvelopeError> {
        let recomputed = compute_graph_integrity(&self.members);
        if recomputed == self.integrity_digest {
            Ok(())
        } else {
            Err(EnvelopeError::IntegrityMismatch)
        }
    }
}

/// Errors returned by
/// [`PreemptibleGraphCoordinator::request_graph_freeze`].
#[derive(Debug, Error)]
pub enum GraphPreemptionError {
    /// No members registered via [`PreemptibleGraphCoordinator::add_member`].
    #[error("no members to freeze in graph '{0}'")]
    Empty(String),

    /// Some subset of members' `request_freeze_deferred` calls
    /// succeeded; at least one failed. The coordinator aborted every
    /// successful capture (fence → `Active` for every collected
    /// member) before returning this error, so all members' fences
    /// are in a consistent pre-freeze state — an atomic rollback the
    /// prior `request_freeze`-based coordinator could not guarantee
    /// under `ResumePolicy::ReturnEnvelope`.
    ///
    /// Failures carry the upstream [`SupervisorError`] as a Display
    /// string so the error type does not need to import
    /// `wasm_continuity_girder`'s error type into public position on
    /// the graph error surface.
    #[error(
        "graph '{graph_id}' partial-freeze failure: {} succeeded, {} failed",
        successes.len(), failures.len()
    )]
    PartialFailure {
        /// Coordinator's graph id, for correlation with audit trail.
        graph_id: String,
        /// Members whose `request_freeze_deferred` produced a capture;
        /// the coordinator has since aborted each one back to `Active`.
        successes: Vec<ActorName>,
        /// Members whose `request_freeze_deferred` failed, paired with
        /// the upstream error Display string.
        failures: Vec<(ActorName, String)>,
    },

    /// A commit or abort call at the coordinator's decision stage
    /// failed for at least one member. This is a rare compound
    /// failure: the initial captures succeeded (per-member fences
    /// went `Active → Quiescing`) but the terminal fence transition
    /// (`Quiescing → Fenced` under commit, or `Quiescing → Active`
    /// under abort) refused. Kept as its own variant because rollback
    /// after this point is not automatic — the caller should inspect
    /// per-member fence state manually.
    #[error(
        "graph '{graph_id}' terminal-transition failure at stage {stage:?}: {} succeeded, {} failed",
        succeeded.len(), failed.len()
    )]
    TerminalTransition {
        /// Coordinator's graph id, for correlation with audit trail.
        graph_id: String,
        /// Whether the failing transition was commit or abort — the
        /// answer tells the caller whether members landed at `Fenced`
        /// or `Active`.
        stage: TerminalStage,
        /// Members whose terminal transition (commit or abort) applied.
        succeeded: Vec<ActorName>,
        /// Members whose terminal transition refused, paired with the
        /// upstream error Display string.
        failed: Vec<(ActorName, String)>,
    },
}

/// Which side of the deferred-freeze decision surface the terminal
/// transition failed on. Kept as its own type so the error match
/// arms tell the caller whether every member landed in `Fenced` or
/// `Active`.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum TerminalStage {
    /// The coordinator was committing every member's fence
    /// (`Quiescing → Fenced`) after all captures succeeded.
    Commit,
    /// The coordinator was aborting every member's fence
    /// (`Quiescing → Active`) after at least one capture failed.
    Abort,
}

// ---------------------------------------------------------------------------
// Coordinator
// ---------------------------------------------------------------------------

/// A graph-level analog of
/// [`PreemptibleActorSupervisor::request_freeze`] — fans a single
/// external freeze signal out to N per-actor supervisors atomically.
///
/// The coordinator does not own the supervisors (they are `Arc`-shared)
/// and does not drive dispatches. The caller is responsible for having
/// an in-flight `ActorSlot::dispatch` on each member before calling
/// [`Self::request_graph_freeze`] — otherwise that member's
/// `request_freeze` will time out and the whole freeze surfaces as
/// [`GraphPreemptionError::PartialFailure`].
pub struct PreemptibleGraphCoordinator {
    graph_id: String,
    members: Vec<GraphMemberHandle>,
}

impl PreemptibleGraphCoordinator {
    /// Construct a coordinator over an empty member list. Add members
    /// with [`Self::add_member`].
    #[must_use]
    pub fn new(graph_id: impl Into<String>) -> Self {
        Self {
            graph_id: graph_id.into(),
            members: Vec::new(),
        }
    }

    /// The graph identifier this coordinator was constructed with.
    /// Carried into [`GraphPreemptionOutcome::graph_id`] and
    /// [`GraphPreemptionError::PartialFailure::graph_id`] verbatim.
    #[must_use]
    pub fn graph_id(&self) -> &str {
        &self.graph_id
    }

    /// The registered members in insertion order.
    #[must_use]
    pub fn members(&self) -> &[GraphMemberHandle] {
        &self.members
    }

    /// Append a `(supervisor, actor)` member. Duplicates are allowed
    /// syntactically; the freeze fan-out will race two `request_freeze`
    /// calls against the same actor in that case (each envelope
    /// broadcast is delivered to at most one waiter, so both waiters
    /// each get their own envelope — or the second times out if only
    /// one preemption fires).
    pub fn add_member(
        &mut self,
        supervisor: Arc<PreemptibleActorSupervisor>,
        actor: ActorName,
    ) {
        self.members
            .push(GraphMemberHandle { supervisor, actor });
    }

    /// Request atomic freeze of every registered member.
    ///
    /// Fans out one thread per member, each calling
    /// [`PreemptibleActorSupervisor::request_freeze_deferred`] with the
    /// same `timeout`. Joins every thread; total wall-clock is bounded
    /// by `timeout` in the worst case.
    ///
    /// # Contract
    ///
    /// Each member must have an in-flight
    /// [`wasm_continuity_girder::ActorSlot::dispatch_deferred`] before
    /// this call — deferred dispatch is the coordinator-mode dispatch
    /// that hands `(envelope, FreezeHandle)` to
    /// `request_freeze_deferred` instead of self-committing the fence.
    /// A member dispatching under `dispatch(ResumePolicy::ReturnEnvelope
    /// | ThawInPlace)` will not respond to `request_freeze_deferred` —
    /// its waiter list is a distinct channel.
    ///
    /// # Semantics
    ///
    /// 1. Fan out `request_freeze_deferred` on all members in
    ///    parallel; join every worker.
    /// 2. If ALL captures succeeded: commit every fence
    ///    (`Quiescing → Fenced`), build one [`GraphEnvelope`] from
    ///    the per-member envelopes, return the outcome.
    /// 3. If ANY captures failed: abort every successful capture
    ///    (`Quiescing → Active` for every collected member), return
    ///    [`GraphPreemptionError::PartialFailure`]. Failed captures
    ///    never transitioned the fence, so no rollback is needed for
    ///    them.
    ///
    /// # Errors
    ///
    /// * [`GraphPreemptionError::Empty`] — no members registered.
    /// * [`GraphPreemptionError::PartialFailure`] — at least one
    ///   member's `request_freeze_deferred` failed; the coordinator
    ///   has aborted every successful capture back to `Active`.
    /// * [`GraphPreemptionError::TerminalTransition`] — every capture
    ///   succeeded but a subsequent commit (happy path) or abort
    ///   (rollback path) refused. The successful members' fences are
    ///   in a mix of terminal states — the caller must inspect
    ///   per-member fence state to reconcile.
    #[allow(clippy::too_many_lines)]
    pub fn request_graph_freeze(
        &self,
        timeout: Duration,
    ) -> Result<GraphPreemptionOutcome, GraphPreemptionError> {
        if self.members.is_empty() {
            return Err(GraphPreemptionError::Empty(self.graph_id.clone()));
        }

        let started = Instant::now();

        // Fan out: one thread per member issues request_freeze_deferred
        // in parallel. Each thread records its own per-member latency
        // so we don't have to reason about join order.
        let handles: Vec<_> = self
            .members
            .iter()
            .map(|member| {
                let supervisor = member.supervisor.clone();
                let actor = member.actor.clone();
                thread::Builder::new()
                    .name(format!(
                        "graph-preempt-{}-{}",
                        self.graph_id, actor.0
                    ))
                    .spawn(move || {
                        let call_started = Instant::now();
                        let result = supervisor.request_freeze_deferred(&actor, timeout);
                        let latency = call_started.elapsed();
                        (actor, latency, result)
                    })
                    .expect("spawn graph-preempt worker thread")
            })
            .collect();

        // Join every thread. Panics inside a worker turn into a
        // failure entry rather than propagating — the whole graph
        // freeze should not resolve with some threads unjoined.
        let mut per_member: Vec<(
            ActorName,
            Duration,
            Result<DeferredFreezeCapture, SupervisorError>,
        )> = Vec::with_capacity(handles.len());
        for h in handles {
            match h.join() {
                Ok(triple) => per_member.push(triple),
                Err(_panic) => {
                    // No way to recover the actor name from a
                    // panicked JoinHandle; represent as a synthetic
                    // failure so the graph does not deadlock.
                    per_member.push((
                        ActorName::new("<panicked-worker>"),
                        Duration::ZERO,
                        Err(SupervisorError::RequestTimeout(timeout)),
                    ));
                }
            }
        }

        // Partition into successes (with the capture in hand) and
        // failures. Preserve insertion order for both.
        let mut captures: Vec<(ActorName, DeferredFreezeCapture)> =
            Vec::with_capacity(self.members.len());
        let mut freeze_latencies: HashMap<ActorName, Duration> = HashMap::new();
        let mut successes: Vec<ActorName> = Vec::new();
        let mut failures: Vec<(ActorName, String)> = Vec::new();

        for member in &self.members {
            let Some(idx) = per_member
                .iter()
                .position(|(a, _, _)| a == &member.actor)
            else {
                failures.push((
                    member.actor.clone(),
                    "internal: worker thread produced no result".into(),
                ));
                continue;
            };
            let (actor, latency, result) = per_member.remove(idx);
            freeze_latencies.insert(actor.clone(), latency);
            match result {
                Ok(capture) => {
                    captures.push((actor.clone(), capture));
                    successes.push(actor);
                }
                Err(err) => failures.push((actor, err.to_string())),
            }
        }

        // Any failure → rollback every collected capture (fence back
        // to Active) and surface PartialFailure. This is the clean
        // rollback the previous ThawInPlace-only shape could not
        // guarantee: every collected member's fence lands at Active,
        // regardless of what dispatch policy would have been used
        // without the coordinator.
        if !failures.is_empty() {
            let mut abort_ok: Vec<ActorName> = Vec::new();
            let mut abort_err: Vec<(ActorName, String)> = Vec::new();
            for (actor, capture) in captures {
                let supervisor = self
                    .members
                    .iter()
                    .find(|m| m.actor == actor)
                    .map(|m| m.supervisor.clone())
                    .expect("captures came from self.members");
                match supervisor.abort_deferred_freeze(
                    &actor,
                    capture.fence_handle,
                    format!("graph '{}' partial-failure rollback", self.graph_id),
                ) {
                    Ok(()) => abort_ok.push(actor),
                    Err(e) => abort_err.push((actor, e.to_string())),
                }
            }

            if !abort_err.is_empty() {
                // Compound failure: abort of some previously-captured
                // members refused. Surface as TerminalTransition so
                // the caller can distinguish this from the ordinary
                // PartialFailure case.
                return Err(GraphPreemptionError::TerminalTransition {
                    graph_id: self.graph_id.clone(),
                    stage: TerminalStage::Abort,
                    succeeded: abort_ok,
                    failed: abort_err,
                });
            }

            return Err(GraphPreemptionError::PartialFailure {
                graph_id: self.graph_id.clone(),
                successes,
                failures,
            });
        }

        // Happy path: every capture succeeded. Commit every fence.
        let mut commit_ok: Vec<ActorName> = Vec::new();
        let mut commit_err: Vec<(ActorName, String)> = Vec::new();
        let mut member_envelopes: Vec<(ActorName, ContinuityEnvelope)> =
            Vec::with_capacity(captures.len());

        for (actor, capture) in captures {
            let supervisor = self
                .members
                .iter()
                .find(|m| m.actor == actor)
                .map(|m| m.supervisor.clone())
                .expect("captures came from self.members");
            // Rebuild the per-actor envelope from raw capture fields.
            // Byte-shape matches what begin_freeze would have sealed
            // (this crate's supervisor never populates resource_state
            // or capability_requirements, so the seal is deterministic
            // from these inputs).
            let body = EnvelopeBody::new(
                capture.workload_id,
                capture.source_generation,
                capture.component_identity.clone(),
                capture.logical_state.clone(),
            )
            .with_effect_state(capture.effects.clone());
            let envelope = match body.seal() {
                Ok(env) => env,
                Err(e) => {
                    commit_err.push((actor.clone(), format!("envelope seal failed: {e}")));
                    // Still commit the fence — the capture already
                    // succeeded at the driver layer; not committing
                    // would leave the fence stuck in Quiescing.
                    let _ = supervisor.commit_deferred_freeze(&actor, capture.fence_handle);
                    continue;
                }
            };
            match supervisor.commit_deferred_freeze(&actor, capture.fence_handle) {
                Ok(()) => {
                    commit_ok.push(actor.clone());
                    member_envelopes.push((actor, envelope));
                }
                Err(e) => commit_err.push((actor, e.to_string())),
            }
        }

        if !commit_err.is_empty() {
            return Err(GraphPreemptionError::TerminalTransition {
                graph_id: self.graph_id.clone(),
                stage: TerminalStage::Commit,
                succeeded: commit_ok,
                failed: commit_err,
            });
        }

        let members: Vec<GraphMemberSnapshot> = member_envelopes
            .into_iter()
            .map(|(actor, envelope)| GraphMemberSnapshot { actor, envelope })
            .collect();
        let integrity_digest = compute_graph_integrity(&members);

        let total_wall_clock = started.elapsed();

        Ok(GraphPreemptionOutcome {
            graph_id: self.graph_id.clone(),
            envelope: GraphEnvelope {
                graph_id: self.graph_id.clone(),
                members,
                integrity_digest,
            },
            freeze_latencies,
            total_wall_clock,
        })
    }
}

/// Compute the graph-level integrity digest from a member list.
///
/// Concatenates each member envelope's integrity bytes (32 bytes each,
/// in the given order) and hashes the result with BLAKE3. Reused by
/// both [`PreemptibleGraphCoordinator::request_graph_freeze`] (to
/// produce a fresh digest) and [`GraphEnvelope::verify_integrity`] (to
/// recompute for comparison).
fn compute_graph_integrity(members: &[GraphMemberSnapshot]) -> [u8; 32] {
    let mut concat: Vec<u8> = Vec::with_capacity(members.len() * 32);
    for m in members {
        let Integrity::Blake3(digest) = m.envelope.integrity;
        concat.extend_from_slice(&digest);
    }
    let Integrity::Blake3(hash) = Integrity::blake3_of(&concat);
    hash
}

// ---------------------------------------------------------------------------
// Unit tests — coordinator surface only.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::ProfileRegistry;
    use wasm_continuity_driver::Substrate;

    fn make_supervisor() -> Arc<PreemptibleActorSupervisor> {
        let substrate = Arc::new(Substrate::new(ProfileRegistry::new()));
        Arc::new(PreemptibleActorSupervisor::new(substrate).expect("supervisor"))
    }

    #[test]
    fn empty_graph_returns_empty_error() {
        let coord = PreemptibleGraphCoordinator::new("empty-graph");
        let err = coord
            .request_graph_freeze(Duration::from_millis(50))
            .expect_err("must be empty");
        match err {
            GraphPreemptionError::Empty(id) => assert_eq!(id, "empty-graph"),
            other => panic!("expected Empty, got {other:?}"),
        }
    }

    #[test]
    fn add_member_appends_in_insertion_order() {
        let sup = make_supervisor();
        let mut coord = PreemptibleGraphCoordinator::new("shape");
        coord.add_member(sup.clone(), ActorName::new("a"));
        coord.add_member(sup.clone(), ActorName::new("b"));
        assert_eq!(coord.graph_id(), "shape");
        assert_eq!(coord.members().len(), 2);
        assert_eq!(coord.members()[0].actor, ActorName::new("a"));
        assert_eq!(coord.members()[1].actor, ActorName::new("b"));
    }

    #[test]
    fn unknown_actor_surfaces_as_partial_failure() {
        // Both members reference actors that were never spawned on
        // their supervisor. Both time out / error at the supervisor
        // layer, which the coordinator collects as failures.
        let sup = make_supervisor();
        let mut coord = PreemptibleGraphCoordinator::new("ghost");
        coord.add_member(sup.clone(), ActorName::new("ghost-1"));
        coord.add_member(sup.clone(), ActorName::new("ghost-2"));

        let err = coord
            .request_graph_freeze(Duration::from_millis(50))
            .expect_err("unknown-actor freezes must fail");
        match err {
            GraphPreemptionError::PartialFailure {
                graph_id,
                successes,
                failures,
            } => {
                assert_eq!(graph_id, "ghost");
                assert!(successes.is_empty(), "no members should have frozen");
                assert_eq!(failures.len(), 2);
                for (_actor, msg) in &failures {
                    assert!(
                        msg.contains("not registered")
                            || msg.contains("UnknownActor"),
                        "failure message should mention unknown-actor origin: {msg}"
                    );
                }
            }
            other => panic!("expected PartialFailure, got {other:?}"),
        }
    }
}
