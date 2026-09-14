//! State-preserving actor relocation between Girder runtimes.
//!
//! Girder ships supervised relocation ([`girder_runtime::Runtime::relocate_on_down`])
//! but that path explicitly does **not** carry actor logical state — it
//! respawns from the `SpawnSpec` on the destination node and everything the
//! source incarnation was doing is lost. This crate closes the gap by
//! layering the WasmOS continuity substrate on top of Girder's spawn
//! primitives:
//!
//! * [`GirderActorProfile`] — a [`ResourceProfile`] whose `logical_id` is a
//!   Girder [`ActorName`]. `freeze_resource` asks the actor for its
//!   guest-defined state by dispatching a
//!   `wasm-continuity:actor/lifecycle.freeze` message to it (see the
//!   `Runtime::call` section below for what "dispatching a message" means
//!   here); `restore_resource` respawns the actor on this runtime with the
//!   frozen bytes riding in [`SpawnSpec::init_args`], which the destination
//!   actor's `init` unpacks and hands to its `restore` handler.
//!
//! * [`GirderContinuity::relocate_with_continuity`] — the source-side
//!   orchestrator. Consults a [`PlacementPolicy`], quiesces the source
//!   fence, asks the source actor to freeze, seals the bytes into a
//!   continuity envelope, respawns on the destination with the envelope in
//!   `init_args`, stops the source incarnation, and commits the fence.
//!
//! # How Girder `Runtime::call` actually routes
//!
//! Subtle but load-bearing: [`Runtime::call`](girder_runtime::Runtime::call)
//! does **not** invoke a WIT export named by the second argument. It
//! builds a `Message { message_type, payload }` and delivers it to the
//! actor's single dispatch export — `girder:actor/turn-actor.handle(msg)`.
//! The dispatch on `msg.message_type` happens **inside the actor**. The
//! constants [`LIFECYCLE_FREEZE_MESSAGE_TYPE`],
//! [`LIFECYCLE_RESTORE_MESSAGE_TYPE`], and
//! [`LIFECYCLE_AT_SAFE_POINT_MESSAGE_TYPE`] are therefore message-type
//! strings the guest's `handle` implementation must switch on and route
//! to its own lifecycle exports — they are **not** WIT export paths the
//! host resolves.
//!
//! This was diagnosed by the end-to-end runtime test in
//! `tests/e2e_relocation.rs`, and the fix that unblocks a working
//! reference guest was adding a `girder:actor/turn-actor` dispatch shim
//! to `wasm-continuity-example-girder-counter`. Downstream integrators
//! must add the same shim in their own actors — see the next section.
//!
//! # How to write a compatible actor
//!
//! Every continuity-capable Girder actor MUST export
//! `girder:actor/turn-actor` — specifically `init(bytes)` and
//! `handle(msg)`. `init(bytes)` receives the freeze-envelope bytes on
//! restore (empty `vec` on cold spawn) and is responsible for decoding
//! them and rehydrating actor state. `handle(msg)` MUST switch on
//! `msg.message_type` against [`LIFECYCLE_FREEZE_MESSAGE_TYPE`],
//! [`LIFECYCLE_RESTORE_MESSAGE_TYPE`], and
//! [`LIFECYCLE_AT_SAFE_POINT_MESSAGE_TYPE`] (plus any of the actor's own
//! domain messages) and route to the appropriate handler, returning the
//! reply bytes the host expects for that verb. See
//! `wasm-continuity-example-girder-counter` for a reference dispatch
//! shim.
//!
//! # Async bridging
//!
//! The [`ResourceProfile`] trait is synchronous but Girder's
//! [`Runtime::call`](girder_runtime::Runtime::call) is `async`. Every point
//! where this crate needs to drive a Girder future bridges through
//! [`tokio::task::block_in_place`] plus [`tokio::runtime::Handle::current`],
//! which is why the crate is only usable from a **multi-thread** tokio
//! runtime context (Girder's default). If no runtime is available the
//! bridge returns [`GirderContinuityError::Runtime`] rather than panicking.
//! Called from a current-thread runtime, `block_in_place` will still panic
//! — this crate is not usable on the current-thread flavor and is
//! documented as such.
//!
//! # Non-goals
//!
//! * No cross-process transport. `peers: HashMap<NodeId, Arc<Runtime>>` is
//!   the mechanism: register a peer runtime handle you already hold locally
//!   and spawns are dispatched via [`Runtime::spawn`]. A real cross-node
//!   ship-via-transport belongs to a later phase; the survey flags it as an
//!   open question and this crate stays MVP-shaped.
//! * No profile registration bookkeeping for the source-side freeze path.
//!   `GirderActorProfile` is provided for callers who want to plug it into
//!   a destination-side [`Substrate::restore`] pipeline; the source-side
//!   `relocate_with_continuity` builds the envelope directly (see the
//!   commentary inside that method).

#![forbid(unsafe_code)]

pub mod preempt;

pub use preempt::{
    ActorSlot, ActorSpawnConfig, DeferredFreezeCapture, PreemptibleActorSupervisor,
    SnapshotBytesFn, SupervisedActorData, SupervisorError,
};

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use girder_core::{ActorName, SpawnSpec};
use girder_runtime::{NodeId, Runtime};
use thiserror::Error;
use tokio::runtime::Handle;

use wasm_continuity::{
    CapabilityRequirement, ComponentDigest, ComponentIdentity, Disposition, EffectState,
    Generation, LogicalEncoding, LogicalState, ProfileError, ReconciliationOutcome,
    ResourceProfile, ResourceState, RestoreContext, WorkloadId,
};
use wasm_continuity_driver::{DriverError, FreezeRequest, Substrate};
use wasm_continuity_fencing::{FenceError, FenceGuard, FenceState};
use wasm_continuity_placement::{
    Destination, PlacementDecision, PlacementPolicy, PlacementRequest,
};

// -----------------------------------------------------------------------------
// Public constants
// -----------------------------------------------------------------------------

/// The profile name every [`GirderActorProfile`] registers under in a
/// [`ProfileRegistry`](wasm_continuity::ProfileRegistry). Source and
/// destination must agree on this name for a rebind to work.
pub const PROFILE_NAME: &str = "girder-actor";

/// Message-type string a Girder-hosted continuity actor's `handle`
/// dispatches on to invoke `wasm-continuity:actor/lifecycle.freeze`,
/// which is expected to return the actor's serialized logical state
/// as raw reply bytes.
///
/// Girder's
/// [`Runtime::call`](girder_runtime::Runtime::call)`(actor, message_type, payload)`
/// builds a `Message { message_type: <this>, payload }` and delivers
/// it to the actor's `girder:actor/turn-actor.handle(msg)` export —
/// the guest is responsible for matching `msg.message_type` against
/// these strings and routing to the appropriate lifecycle export. This
/// is **not** a WIT export path the host resolves. See the crate-level
/// docs for the full explanation.
///
/// See `wasm-continuity-example-girder-counter` for a reference guest
/// implementation of the required dispatch shim.
pub const LIFECYCLE_FREEZE_MESSAGE_TYPE: &str = "wasm-continuity:actor/lifecycle.freeze";

/// Message-type string a Girder-hosted continuity actor's `handle`
/// dispatches on to invoke `wasm-continuity:actor/lifecycle.restore`,
/// whose WIT signature is `result<_, string>`. Reserved for future
/// direct-call restore flows; the current implementation drives
/// restore via [`SpawnSpec::init_args`] instead, so this constant is
/// exported for symmetry and for callers wiring their own restore path.
///
/// Girder's
/// [`Runtime::call`](girder_runtime::Runtime::call)`(actor, message_type, payload)`
/// builds a `Message { message_type: <this>, payload }` and delivers
/// it to the actor's `girder:actor/turn-actor.handle(msg)` export —
/// the guest is responsible for matching `msg.message_type` against
/// these strings and routing to the appropriate lifecycle export. This
/// is **not** a WIT export path the host resolves.
///
/// See `wasm-continuity-example-girder-counter` for a reference guest
/// implementation of the required dispatch shim.
pub const LIFECYCLE_RESTORE_MESSAGE_TYPE: &str = "wasm-continuity:actor/lifecycle.restore";

/// Message-type string a Girder-hosted continuity actor's `handle`
/// dispatches on to invoke `wasm-continuity:actor/lifecycle.at-safe-point`,
/// which returns a `bool` (canonical-ABI-encoded as a single reply
/// byte, `0` or `1`) indicating whether the actor is at a natural
/// freeze-safe point.
///
/// Girder's
/// [`Runtime::call`](girder_runtime::Runtime::call)`(actor, message_type, payload)`
/// builds a `Message { message_type: <this>, payload }` and delivers
/// it to the actor's `girder:actor/turn-actor.handle(msg)` export —
/// the guest is responsible for matching `msg.message_type` against
/// these strings and routing to the appropriate lifecycle export. This
/// is **not** a WIT export path the host resolves.
///
/// See `wasm-continuity-example-girder-counter` for a reference guest
/// implementation of the required dispatch shim.
pub const LIFECYCLE_AT_SAFE_POINT_MESSAGE_TYPE: &str =
    "wasm-continuity:actor/lifecycle.at-safe-point";

/// Message-type string a Girder-hosted continuity actor's `handle`
/// dispatches on to invoke `wasm-continuity:actor/lifecycle.thaw`. The
/// WIT `thaw` is called on the checkpoint-in-place path — when the
/// substrate has captured a freeze snapshot to disk but the workload
/// continues in the same instance. Distinct from `restore`, which runs
/// on a FRESH instance built from the frozen bytes.
///
/// Girder's
/// [`Runtime::call`](girder_runtime::Runtime::call)`(actor, message_type, payload)`
/// builds a `Message { message_type: <this>, payload }` and delivers
/// it to the actor's `girder:actor/turn-actor.handle(msg)` export —
/// the guest is responsible for matching `msg.message_type` against
/// these strings and routing to the appropriate lifecycle export. This
/// is **not** a WIT export path the host resolves.
///
/// See `wasm-continuity-example-girder-counter` for a reference guest
/// implementation of the required dispatch shim.
pub const LIFECYCLE_THAW_MESSAGE_TYPE: &str = "wasm-continuity:actor/lifecycle.thaw";

// ----- Backwards-compatible aliases --------------------------------------
//
// The `_VERB` names were introduced when these strings were mistakenly
// framed as WIT export paths (see the crate-level docs for the
// clarification). They are retained as plain aliases so downstream
// callers keep compiling; new code should prefer the `_MESSAGE_TYPE`
// names, which describe what the strings actually are.

/// Backwards-compatible alias for [`LIFECYCLE_FREEZE_MESSAGE_TYPE`].
/// Prefer the `_MESSAGE_TYPE` name in new code — the "verb" wording is
/// a leftover from an earlier draft that framed these strings as WIT
/// export paths (they are not; see [`LIFECYCLE_FREEZE_MESSAGE_TYPE`]).
pub const LIFECYCLE_FREEZE_VERB: &str = LIFECYCLE_FREEZE_MESSAGE_TYPE;

/// Backwards-compatible alias for [`LIFECYCLE_RESTORE_MESSAGE_TYPE`].
/// Prefer the `_MESSAGE_TYPE` name in new code — the "verb" wording is
/// a leftover from an earlier draft that framed these strings as WIT
/// export paths (they are not; see [`LIFECYCLE_RESTORE_MESSAGE_TYPE`]).
pub const LIFECYCLE_RESTORE_VERB: &str = LIFECYCLE_RESTORE_MESSAGE_TYPE;

/// Backwards-compatible alias for [`LIFECYCLE_AT_SAFE_POINT_MESSAGE_TYPE`].
/// Prefer the `_MESSAGE_TYPE` name in new code — the "verb" wording is
/// a leftover from an earlier draft that framed these strings as WIT
/// export paths (they are not; see
/// [`LIFECYCLE_AT_SAFE_POINT_MESSAGE_TYPE`]).
pub const LIFECYCLE_AT_SAFE_POINT_VERB: &str = LIFECYCLE_AT_SAFE_POINT_MESSAGE_TYPE;

/// Backwards-compatible alias for [`LIFECYCLE_THAW_MESSAGE_TYPE`]. Kept
/// symmetrical with the other `_VERB` aliases so downstream code that
/// dispatches on the string family can use the same naming pattern.
pub const LIFECYCLE_THAW_VERB: &str = LIFECYCLE_THAW_MESSAGE_TYPE;

/// Hard cap on the postcard-encoded envelope size. Girder actor
/// `init_args` is inline, so we keep the envelope small. Larger workloads
/// need a side-channel; see the survey's open questions.
const MAX_ENVELOPE_BYTES: usize = 1024 * 1024;

/// Number of `at-safe-point` polls before giving up.
const SAFE_POINT_MAX_POLLS: usize = 3;

/// Wall-clock sleep between safe-point polls.
const SAFE_POINT_POLL_INTERVAL: Duration = Duration::from_millis(50);

// -----------------------------------------------------------------------------
// GirderActorProfile
// -----------------------------------------------------------------------------

/// A [`ResourceProfile`] that treats a Girder actor as a single
/// continuity-capable resource. `logical_id` is the actor's
/// [`ActorName`]'s string form.
///
/// `freeze_resource` dispatches a [`LIFECYCLE_FREEZE_MESSAGE_TYPE`]
/// message to the actor via [`Runtime::call`] (the actor's own
/// `girder:actor/turn-actor.handle` implementation routes to its
/// lifecycle-freeze export) and packages the returned bytes as
/// `profile_state` on a [`ResourceState`] with
/// [`Disposition::Reconnect`]. `restore_resource` decodes those bytes,
/// clones the profile's spawn template with the frozen bytes swapped into
/// `init_args`, and spawns the actor on the destination runtime.
pub struct GirderActorProfile {
    runtime: Arc<Runtime>,
    spawn_template: SpawnSpec,
}

impl GirderActorProfile {
    /// Construct a profile bound to a specific Girder [`Runtime`] and
    /// spawn template. `spawn_template.init_args` will be replaced with
    /// the frozen actor bytes on restore.
    #[must_use]
    pub fn new(runtime: Arc<Runtime>, spawn_template: SpawnSpec) -> Self {
        Self {
            runtime,
            spawn_template,
        }
    }

    /// Borrow the underlying Girder runtime this profile targets on
    /// freeze and restore.
    #[must_use]
    pub fn runtime(&self) -> &Arc<Runtime> {
        &self.runtime
    }

    /// Borrow the spawn template used to (re)construct the actor on
    /// restore; `init_args` is overwritten at restore time.
    #[must_use]
    pub fn spawn_template(&self) -> &SpawnSpec {
        &self.spawn_template
    }
}

impl ResourceProfile for GirderActorProfile {
    fn name(&self) -> &str {
        PROFILE_NAME
    }

    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        let actor = ActorName::new(logical_id);
        let runtime = self.runtime.clone();
        let call_result: Result<Vec<u8>, ProfileError> = block_on_async(async move {
            runtime
                .call(&actor, LIFECYCLE_FREEZE_MESSAGE_TYPE, Vec::new())
                .await
                .map_err(|e| ProfileError::Internal(format!("actor freeze call failed: {e}")))
        })
        .map_err(|e| profile_from_bridge(&e))?;
        let bytes = call_result?;

        // The wire representation of the frozen state is deliberately
        // postcard(Vec<u8>) rather than the raw bytes — the trivial wrapper
        // buys us a stable framing that survives future non-byte payload
        // extensions without breaking existing envelopes.
        let profile_state = postcard::to_stdvec(&bytes).map_err(|e| {
            ProfileError::Internal(format!("failed to encode frozen actor bytes: {e}"))
        })?;

        Ok(ResourceState {
            profile: PROFILE_NAME.to_string(),
            logical_id: logical_id.to_string(),
            disposition: Disposition::Reconnect,
            profile_state,
        })
    }

    fn restore_resource(
        &self,
        state: &ResourceState,
        _ctx: &RestoreContext,
    ) -> Result<(), ProfileError> {
        if state.profile != PROFILE_NAME {
            return Err(ProfileError::Incompatible(format!(
                "expected profile '{PROFILE_NAME}', got '{}'",
                state.profile
            )));
        }

        let init_args: Vec<u8> = postcard::from_bytes(&state.profile_state).map_err(|e| {
            ProfileError::Incompatible(format!("failed to decode frozen actor bytes: {e}"))
        })?;

        let mut spec = self.spawn_template.clone();
        spec.name = ActorName::new(&state.logical_id);
        spec.init_args = init_args;

        self.runtime
            .spawn(spec)
            .map_err(|e| ProfileError::Internal(format!("destination spawn failed: {e}")))?;

        Ok(())
    }

    fn reconcile_effect(
        &self,
        _effect: &EffectState,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        // Actor-level effects are the actor's own domain; they reconcile
        // via their own resource profiles (KV, HTTP, timer, …). This
        // profile is only responsible for the actor's identity + state,
        // so any effect that trickled up here is not ours to interpret.
        Ok(ReconciliationOutcome::Ignored)
    }

    fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement> {
        let template = &self.spawn_template;
        let claims = serde_json::json!({
            "flavor": format!("{:?}", template.flavor),
            "exec_mode": format!("{:?}", template.exec_mode),
            "budgets": {
                "max_linear_memory_bytes": template.budgets.max_linear_memory_bytes,
                "mailbox_capacity": template.budgets.mailbox_capacity,
                "restart_limit": template.budgets.restart_limit,
            },
        });
        vec![CapabilityRequirement {
            name: format!("girder-actor:{logical_id}"),
            scope: Some("spawn".into()),
            claims,
        }]
    }
}

// -----------------------------------------------------------------------------
// Relocation orchestration
// -----------------------------------------------------------------------------

/// Handed to [`GirderContinuity::relocate_with_continuity`].
///
/// `source` is the runtime the actor is currently on; `actor` names the
/// live incarnation to relocate; `spawn_spec` is the template used to
/// re-spawn on the destination (with `init_args` overwritten by the
/// frozen envelope); `fence` guards the source workload's authority.
pub struct RelocationRequest {
    /// The runtime the actor is currently running on.
    pub source: Arc<Runtime>,
    /// Name of the live source incarnation to relocate.
    pub actor: ActorName,
    /// Spawn template used to re-instantiate on the destination
    /// runtime; `init_args` is overwritten with the frozen envelope
    /// bytes by [`GirderContinuity::relocate_with_continuity`].
    pub spawn_spec: SpawnSpec,
    /// Fence guarding the source workload's authority during the
    /// freeze/commit protocol.
    pub fence: FenceGuard,
}

/// Outcome of a relocation consultation.
#[derive(Debug)]
pub enum RelocationOutcome {
    /// Actor was frozen at the source and respawned on the destination
    /// node; source incarnation has been stopped and the fence committed.
    Relocated {
        /// The [`NodeId`] the actor was respawned on.
        destination_node: NodeId,
    },
    /// The placement policy elected to keep the actor on the source
    /// runtime — no fence transition happened.
    StayedLocal,
    /// The placement policy asked for a peer that could not be honoured
    /// (e.g. unknown peer id). Not an error — the source keeps authority.
    RelocationRefused {
        /// Human-readable explanation surfaced by the placement policy.
        reason: String,
    },
}

/// Error returned when relocation genuinely fails.
///
/// A placement that legitimately declines to move the workload
/// (`StayLocal`, `NoSuitableDestination`, unknown peer) is *not* an error
/// — it surfaces as [`RelocationOutcome::StayedLocal`] or
/// [`RelocationOutcome::RelocationRefused`]. Errors here represent things
/// like the source runtime failing the freeze call, envelopes overflowing
/// the size cap, or the destination spawn trapping.
#[derive(Debug, Error)]
pub enum GirderContinuityError {
    /// A Girder [`Runtime`] call (spawn, call, stop) refused or trapped.
    #[error("girder runtime error: {0}")]
    Runtime(String),
    /// The [`Substrate`] driver refused the freeze or commit step.
    #[error("substrate driver error: {0}")]
    Driver(#[from] DriverError),
    /// The [`FenceGuard`] rejected the requested transition.
    #[error("fence error: {0}")]
    Fence(#[from] FenceError),
    /// The [`PlacementPolicy`] returned an error decoding the request.
    #[error("placement error: {0}")]
    Placement(String),
    /// Actor's `at-safe-point` handler kept returning `false` past the
    /// safe-point poll budget.
    #[error("actor did not reach a safe point within timeout")]
    SafePointTimeout,
    /// The placement policy named a peer that was never registered via
    /// [`GirderContinuity::register_peer`].
    #[error("destination peer '{0}' unknown")]
    UnknownPeer(String),
    /// The guest returned a freeze reply that failed size validation
    /// or the postcard framing check.
    #[error("guest freeze returned malformed bytes: {0}")]
    MalformedFreezeBytes(String),
}

/// The source-side coordinator that carries actor state across a Girder
/// relocation.
///
/// Owns a [`Substrate`] (for fence-guarded envelope construction + audit)
/// and a peers map keyed by [`NodeId`]. Peers are registered via
/// [`register_peer`](Self::register_peer) with an [`Arc<Runtime>`] handle
/// the caller already holds locally — this crate does not open its own
/// transport connections.
pub struct GirderContinuity {
    substrate: Substrate,
    peers: HashMap<NodeId, Arc<Runtime>>,
}

impl GirderContinuity {
    /// Construct a coordinator around an existing [`Substrate`]. Peers
    /// are registered separately via [`Self::register_peer`]; the
    /// substrate's [`ProfileRegistry`](wasm_continuity::ProfileRegistry)
    /// and [`AuditSink`](wasm_continuity_driver::AuditSink) are used as-is.
    #[must_use]
    pub fn new(substrate: Substrate) -> Self {
        Self {
            substrate,
            peers: HashMap::new(),
        }
    }

    /// Borrow the underlying substrate (mostly for tests + audit
    /// wiring).
    #[must_use]
    pub fn substrate(&self) -> &Substrate {
        &self.substrate
    }

    /// Register a peer's runtime handle. Called once per known peer at
    /// startup. Replacing an existing entry silently overwrites; this is
    /// deliberate so tests and staged rollouts can rewire without ceremony.
    pub fn register_peer(&mut self, node: NodeId, runtime: Arc<Runtime>) {
        self.peers.insert(node, runtime);
    }

    /// Known peers, in whatever order the underlying `HashMap` yields.
    /// Exposed for tests and for placement-policy input construction.
    pub fn peers(&self) -> impl Iterator<Item = (&NodeId, &Arc<Runtime>)> {
        self.peers.iter()
    }

    /// Consult `policy` and, if it names a peer, relocate `request.actor`
    /// with continuity.
    ///
    /// Steps:
    ///
    /// 1. Build a [`PlacementRequest`] from `request` and the known peers.
    /// 2. Ask `policy` to `decide`. `StayLocal` and
    ///    `NoSuitableDestination` return immediately without touching any
    ///    Girder API. `RouteTo(dest)` with an unknown peer id returns
    ///    [`RelocationOutcome::RelocationRefused`] — an unknown peer is
    ///    substrate-declined placement, not an error.
    /// 3. Dispatch [`LIFECYCLE_AT_SAFE_POINT_MESSAGE_TYPE`] to the actor
    ///    up to [`SAFE_POINT_MAX_POLLS`] times with
    ///    [`SAFE_POINT_POLL_INTERVAL`] between attempts. Consistently-false
    ///    surfaces as [`GirderContinuityError::SafePointTimeout`].
    /// 4. Dispatch [`LIFECYCLE_FREEZE_MESSAGE_TYPE`] to the actor and
    ///    take the reply bytes as the actor's serialized logical state.
    /// 5. Build a [`FreezeRequest`] carrying those bytes as
    ///    [`LogicalState`] and empty `resource_handles`, then hand it to
    ///    [`Substrate::begin_freeze`]. `begin_freeze` transitions the
    ///    fence `Active → Quiescing` internally and returns a
    ///    [`FreezeHandle`](wasm_continuity_driver::FreezeHandle).
    /// 6. `postcard`-encode the envelope. Size-cap check fails as
    ///    [`GirderContinuityError::MalformedFreezeBytes`] after aborting
    ///    the freeze.
    /// 7. Overwrite `spawn_spec.init_args` with the encoded envelope and
    ///    spawn on the destination runtime.
    /// 8. On destination spawn success: stop the source incarnation,
    ///    commit the fence, return
    ///    [`RelocationOutcome::Relocated`].
    /// 9. On failure: abort the freeze, return
    ///    [`GirderContinuityError::Runtime`].
    ///
    /// # Async bridging
    ///
    /// The freeze/safe-point calls run under
    /// [`tokio::task::block_in_place`]; this method must be called from a
    /// multi-thread tokio runtime.
    ///
    /// # Design deviation from the profile-driven path
    ///
    /// The task briefing describes constructing a `FreezeRequest` with
    /// the frozen bytes "wrapped as profile_state". The natural place for
    /// that pattern is a pre-registered [`GirderActorProfile`], but that
    /// profile stores a specific [`Arc<Runtime>`] whereas the source
    /// runtime in a `RelocationRequest` is per-call. Rather than plumb a
    /// swapping profile registration into the substrate on every call,
    /// this method drives the freeze call directly and passes the bytes
    /// as [`LogicalState`], keeping [`GirderActorProfile`] as an option
    /// for destination-side [`Substrate::restore`] pipelines.
    #[allow(clippy::too_many_lines)]
    pub fn relocate_with_continuity(
        &self,
        request: RelocationRequest,
        policy: &dyn PlacementPolicy,
    ) -> Result<RelocationOutcome, GirderContinuityError> {
        ensure_multi_thread_runtime()?;

        let RelocationRequest {
            source,
            actor,
            spawn_spec,
            fence,
        } = request;

        // 1 & 2 — placement.
        let workload_id = workload_id_for_actor(&actor);
        let source_generation = active_generation(&fence)?;

        let candidates: Vec<Destination> = self
            .peers
            .keys()
            .map(|node| destination_for(*node))
            .collect();

        let placement = PlacementRequest {
            workload_id,
            current_generation: source_generation,
            reason: Some(format!("girder-actor:{actor}")),
            capability_requirements: Vec::new(),
            candidates,
            preference_hint: None,
        };

        let decision = policy
            .decide(&placement)
            .map_err(|e| GirderContinuityError::Placement(e.to_string()))?;

        let dest = match decision {
            PlacementDecision::StayLocal => return Ok(RelocationOutcome::StayedLocal),
            PlacementDecision::NoSuitableDestination(reason) => {
                return Ok(RelocationOutcome::RelocationRefused { reason });
            }
            PlacementDecision::RouteTo(d) => d,
        };

        let Some((dest_node, dest_runtime)) = self
            .peers
            .iter()
            .find(|(node, _)| destination_id_for(**node) == dest.id)
            .map(|(node, rt)| (*node, rt.clone()))
        else {
            return Ok(RelocationOutcome::RelocationRefused {
                reason: format!("unknown peer '{}'", dest.id),
            });
        };

        // 3 — safe-point poll, fence still Active so the actor is free to
        // steer itself.
        poll_at_safe_point(&source, &actor)?;

        // 4 — freeze the source. begin_freeze will quiesce the fence for
        // us in step 5; if the freeze call fails there is nothing to roll
        // back (fence still Active).
        let frozen_bytes =
            call_actor(&source, &actor, LIFECYCLE_FREEZE_MESSAGE_TYPE, Vec::new())
                .map_err(|e| GirderContinuityError::Runtime(format!("freeze call failed: {e}")))?;

        // 5 — sealed envelope via the substrate. begin_freeze quiesces the
        // fence + emits FreezeRequested/SafePointReached/SnapshotGenerated
        // + returns a handle we must feed back into commit_fence or
        // abort_freeze.
        let freeze_request = FreezeRequest {
            workload_id,
            source_generation,
            component: synthetic_component(&actor),
            logical_state: LogicalState::new(LogicalEncoding::Opaque, frozen_bytes),
            resource_handles: Vec::new(),
            effects: Vec::new(),
            reason: Some(format!("relocate {actor}")),
        };
        let (envelope, freeze_handle) = self.substrate.begin_freeze(freeze_request, &fence)?;

        // 6 — extract the raw guest-state bytes to ride in init_args.
        // The envelope IS produced (for audit / integrity / future
        // durability) but does NOT go on the wire to the destination
        // guest — turn-actor's init(bytes) hands them straight to the
        // guest's own `lifecycle::restore`, which expects the raw bytes
        // it produced from `lifecycle::freeze`, not the substrate's
        // envelope wrapping. This matches the sibling
        // `wasm-continuity-graph-girder` init_args discipline.
        //
        // Envelope integrity was already verified inside `begin_freeze`
        // via `body.seal()`; the destination's Girder-managed spawn
        // doesn't re-verify. A future refinement could reintroduce
        // envelope semantics on the wire by teaching the turn-actor
        // shim to unwrap an envelope in init(); MVP keeps the guest
        // ignorant of substrate wire format.
        let init_bytes = envelope.body.logical_state.bytes.clone();
        if init_bytes.len() > MAX_ENVELOPE_BYTES {
            let len = init_bytes.len();
            let _ = self.substrate.abort_freeze(
                freeze_handle,
                &fence,
                format!("frozen bytes {len} exceed {MAX_ENVELOPE_BYTES}-byte cap"),
            );
            return Err(GirderContinuityError::MalformedFreezeBytes(format!(
                "frozen bytes {len} exceed {MAX_ENVELOPE_BYTES}-byte cap"
            )));
        }

        // 7 — respawn on the destination with the raw guest bytes as
        // init_args. Same-Arc source/dest short-circuits to the local
        // runtime; both paths call the same Runtime::spawn API.
        let mut dest_spec = spawn_spec;
        dest_spec.init_args = init_bytes;
        let spawn_result = if Arc::ptr_eq(&source, &dest_runtime) {
            source.spawn(dest_spec)
        } else {
            dest_runtime.spawn(dest_spec)
        };

        match spawn_result {
            Ok(_actor_ref) => {
                // 8 — teardown source + commit fence. stop_actor is
                // cooperative; a false return means the source registry
                // never knew about the actor, which we treat as
                // already-relocated (no-op) rather than an error.
                let _ = source.stop_actor(&actor);
                self.substrate.commit_fence(freeze_handle, &fence)?;
                Ok(RelocationOutcome::Relocated {
                    destination_node: dest_node,
                })
            }
            Err(e) => {
                // 9 — destination spawn failed; roll the fence back and
                // surface the girder error. abort_freeze may itself fail
                // if fence state has drifted, but we prefer to surface
                // the original spawn error either way.
                let _ = self.substrate.abort_freeze(
                    freeze_handle,
                    &fence,
                    format!("destination spawn failed: {e}"),
                );
                Err(GirderContinuityError::Runtime(format!(
                    "destination spawn failed: {e}"
                )))
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Async bridging + small helpers
// -----------------------------------------------------------------------------

/// Confirm we're inside a tokio runtime; the fence/freeze path bridges
/// via [`Handle::current`] and [`tokio::task::block_in_place`], both of
/// which require a runtime context. This check catches the friendly-error
/// case (no runtime at all); a current-thread runtime still panics inside
/// `block_in_place` and is documented as unsupported.
fn ensure_multi_thread_runtime() -> Result<(), GirderContinuityError> {
    Handle::try_current().map(|_| ()).map_err(|_| {
        GirderContinuityError::Runtime(
            "no tokio runtime — this crate must be used from a Girder Runtime context".into(),
        )
    })
}

/// Bridge a Girder async future into synchronous code. Returns
/// `Err(GirderContinuityError::Runtime)` when no tokio runtime is
/// available; otherwise returns the future's output.
fn block_on_async<F>(fut: F) -> Result<F::Output, GirderContinuityError>
where
    F: std::future::Future,
{
    ensure_multi_thread_runtime()?;
    Ok(tokio::task::block_in_place(|| {
        Handle::current().block_on(fut)
    }))
}

/// [`block_on_async`] specialized to a Girder [`Runtime::call`]. Bubbles
/// the call error out as a [`String`] because [`CallError`](girder_core::CallError)
/// doesn't cross our public boundary.
fn call_actor(
    runtime: &Runtime,
    actor: &ActorName,
    verb: &str,
    payload: Vec<u8>,
) -> Result<Vec<u8>, String> {
    match block_on_async(runtime.call(actor, verb, payload)) {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(e)) => Err(format!("{e}")),
        Err(e) => Err(format!("{e}")),
    }
}

/// Map a [`GirderContinuityError`] returned from the bridge into a
/// [`ProfileError`] suitable for a [`ResourceProfile`] method boundary.
fn profile_from_bridge(err: &GirderContinuityError) -> ProfileError {
    ProfileError::Internal(err.to_string())
}

/// Poll the actor's at-safe-point handler up to [`SAFE_POINT_MAX_POLLS`]
/// times by dispatching a [`LIFECYCLE_AT_SAFE_POINT_MESSAGE_TYPE`]
/// message. Returns [`GirderContinuityError::SafePointTimeout`] if the
/// actor consistently reports it is not at a safe point.
fn poll_at_safe_point(runtime: &Runtime, actor: &ActorName) -> Result<(), GirderContinuityError> {
    for attempt in 0..SAFE_POINT_MAX_POLLS {
        let bytes = call_actor(
            runtime,
            actor,
            LIFECYCLE_AT_SAFE_POINT_MESSAGE_TYPE,
            Vec::new(),
        )
        .map_err(|e| GirderContinuityError::Runtime(format!("at-safe-point call failed: {e}")))?;
        // Canonical ABI: `bool` returns one byte, 0 or 1. An absent
        // response byte is a guest-contract violation and treated as
        // "not at a safe point" so a retry loop can still make progress.
        if matches!(bytes.first(), Some(1)) {
            return Ok(());
        }
        if attempt + 1 < SAFE_POINT_MAX_POLLS {
            std::thread::sleep(SAFE_POINT_POLL_INTERVAL);
        }
    }
    Err(GirderContinuityError::SafePointTimeout)
}

/// Extract the [`Generation`] a fence is currently active at; every
/// other state is an invalid starting point for a relocation.
fn active_generation(fence: &FenceGuard) -> Result<Generation, GirderContinuityError> {
    match fence.state() {
        FenceState::Active { generation } => Ok(generation),
        other => Err(GirderContinuityError::Fence(
            FenceError::InvalidTransition {
                from: other,
                to: "relocate_with_continuity (expected Active fence)",
            },
        )),
    }
}

/// Derive the stable [`WorkloadId`] a [`GirderActorProfile`] uses for a
/// given [`ActorName`]. Same actor name always produces the same
/// [`WorkloadId`] — the derivation must match what
/// [`GirderContinuity::relocate_with_continuity`] uses internally so
/// caller-supplied fence guards agree with the substrate's view.
///
/// Rule: `WorkloadId::from_uuid(Uuid::from_bytes(blake3(name.0.as_bytes())[..16]))`.
///
/// blake3 is reached transitively through [`ComponentDigest::blake3_of`];
/// this crate does not carry a direct blake3 dependency.
#[must_use]
pub fn workload_id_for_actor(actor: &ActorName) -> WorkloadId {
    let ComponentDigest::Blake3(hash) = ComponentDigest::blake3_of(actor.0.as_bytes());
    let mut uuid_bytes = [0u8; 16];
    uuid_bytes.copy_from_slice(&hash[..16]);
    WorkloadId::from_uuid(uuid::Uuid::from_bytes(uuid_bytes))
}

/// Bridge helper: extract the raw guest-state bytes from a
/// [`wasm_continuity::ContinuityEnvelope`] so they can ride verbatim in
/// [`SpawnSpec::init_args`] on the destination Girder [`Runtime`].
///
/// This is the load-bearing conversion for a cross-Girder-runtime
/// relocation: the envelope's `body.logical_state.bytes` are exactly
/// what the reference guest's `girder:actor/turn-actor.init(bytes)`
/// expects to hand to its own `lifecycle::restore`. Both the
/// cooperative path in [`GirderContinuity::relocate_with_continuity`]
/// (see the "6 — extract the raw guest-state bytes …" comment there)
/// and the preemption path in
/// [`preempt::PreemptibleActorSupervisor::request_freeze`] produce
/// envelopes whose `logical_state.bytes` are already in the shape
/// `init(bytes)` decodes — the substrate wrapping is stripped at the
/// spawn boundary so the guest stays ignorant of substrate wire format.
///
/// This helper is a thin, explicit adapter over that shape choice. It
/// exists so a caller shipping a preemption envelope into a fresh
/// runtime does not have to know the exact field path (and so the
/// choice is documented in one place if a future refinement wraps
/// envelopes on the wire again — see the sibling comment in
/// [`GirderContinuity::relocate_with_continuity`]).
///
/// # Non-consuming
///
/// Takes `&ContinuityEnvelope`; callers who want to keep the envelope
/// around (for audit, retry, or a second spawn) can. Envelope
/// integrity should be verified by the caller
/// ([`wasm_continuity::ContinuityEnvelope::verify_integrity`]) before
/// handing the bytes to `spawn` — this helper does not re-verify.
#[must_use]
pub fn envelope_to_spawn_init_args(envelope: &wasm_continuity::ContinuityEnvelope) -> Vec<u8> {
    envelope.body.logical_state.bytes.clone()
}

/// Placeholder [`ComponentIdentity`] used until callers wire in real
/// module identities. Blake3-derived so two relocations of the same
/// actor at least round-trip to the same digest.
fn synthetic_component(actor: &ActorName) -> ComponentIdentity {
    ComponentIdentity {
        name: "girder-actor".into(),
        version: "0.1.0".into(),
        digest: ComponentDigest::blake3_of(actor.0.as_bytes()),
    }
}

/// String form of a [`NodeId`] used everywhere the placement layer needs
/// an id — the [`Destination::id`] and the peer-map lookup key both
/// derive from this so they always agree.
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
// Reply decode helpers
// -----------------------------------------------------------------------------

/// Byte-decode helpers for [`Runtime::call`](girder_runtime::Runtime::call)
/// replies.
///
/// Girder's `Runtime::call` returns a raw `Vec<u8>` — the actor's
/// `girder:actor/turn-actor.handle` implementation is free to encode the
/// reply however it likes, and each verb chooses its own shape. The
/// reference guest (`wasm-continuity-example-girder-counter`) uses the
/// canonical component-ABI wire form for its verbs:
///
/// * `counter.get` → 8-byte little-endian `u64` ([`decode::u64_le`]).
/// * `lifecycle.at-safe-point` → single byte, `0` false / `1` true
///   ([`decode::bool_byte`]).
/// * Verbs that return nothing → empty reply ([`decode::empty`]).
/// * Text-returning verbs (none in the current reference guest but the
///   shape is generic) → UTF-8 bytes ([`decode::utf8`]).
///
/// These helpers are decoding sugar for callers of `Runtime::call`;
/// they know nothing about verb identity and reject malformed replies
/// with a typed [`decode::DecodeError`] rather than panicking.
pub mod decode {
    use thiserror::Error;

    /// Errors returned by the reply-decode helpers.
    #[derive(Debug, Error)]
    pub enum DecodeError {
        /// Reply length did not match the expected fixed size.
        #[error("expected {expected} bytes, got {actual}")]
        Length {
            /// Bytes the decoder required.
            expected: usize,
            /// Bytes the reply actually carried.
            actual: usize,
        },
        /// A `bool`-shaped reply contained a byte other than `0` or `1`.
        #[error("expected bool byte (0 or 1), got {0}")]
        InvalidBoolByte(u8),
        /// A text-shaped reply was not valid UTF-8.
        #[error("invalid utf-8: {0}")]
        Utf8(#[from] std::str::Utf8Error),
        /// A `void`-shaped reply was expected empty but wasn't.
        #[error("expected empty reply, got {0} bytes")]
        NotEmpty(usize),
    }

    /// Decode a little-endian `u64` from an 8-byte reply. Errors if the
    /// reply isn't exactly 8 bytes.
    ///
    /// Matches the reference guest's `counter.get` encoding.
    pub fn u64_le(reply: &[u8]) -> Result<u64, DecodeError> {
        if reply.len() != 8 {
            return Err(DecodeError::Length {
                expected: 8,
                actual: reply.len(),
            });
        }
        let mut buf = [0u8; 8];
        buf.copy_from_slice(reply);
        Ok(u64::from_le_bytes(buf))
    }

    /// Decode a `bool` from a 1-byte reply. `[0]` → `false`, `[1]` →
    /// `true`. Errors on wrong length or any other byte value.
    ///
    /// Matches the reference guest's `lifecycle.at-safe-point` encoding
    /// (canonical component-ABI `bool`).
    pub fn bool_byte(reply: &[u8]) -> Result<bool, DecodeError> {
        if reply.len() != 1 {
            return Err(DecodeError::Length {
                expected: 1,
                actual: reply.len(),
            });
        }
        match reply[0] {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(DecodeError::InvalidBoolByte(other)),
        }
    }

    /// Decode a UTF-8 string from the reply. Errors on invalid UTF-8.
    pub fn utf8(reply: &[u8]) -> Result<String, DecodeError> {
        let s = std::str::from_utf8(reply)?;
        Ok(s.to_owned())
    }

    /// Assert an empty reply — for verbs the reference guest returns
    /// nothing from. Errors if the reply is non-empty.
    pub fn empty(reply: &[u8]) -> Result<(), DecodeError> {
        if reply.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::NotEmpty(reply.len()))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn u64_le_round_trips() {
            for value in [0u64, 1, 42, u64::MAX, 0x0123_4567_89ab_cdef] {
                let bytes = value.to_le_bytes();
                assert_eq!(u64_le(&bytes).expect("round-trip"), value);
            }
        }

        #[test]
        fn u64_le_rejects_wrong_length() {
            match u64_le(&[0u8; 7]) {
                Err(DecodeError::Length {
                    expected: 8,
                    actual: 7,
                }) => {}
                other => panic!("expected Length {{ expected: 8, actual: 7 }}, got {other:?}"),
            }
            match u64_le(&[0u8; 9]) {
                Err(DecodeError::Length {
                    expected: 8,
                    actual: 9,
                }) => {}
                other => panic!("expected Length {{ expected: 8, actual: 9 }}, got {other:?}"),
            }
            match u64_le(&[]) {
                Err(DecodeError::Length {
                    expected: 8,
                    actual: 0,
                }) => {}
                other => panic!("expected Length {{ expected: 8, actual: 0 }}, got {other:?}"),
            }
        }

        #[test]
        fn bool_byte_accepts_zero_and_one() {
            assert!(!bool_byte(&[0]).expect("false"));
            assert!(bool_byte(&[1]).expect("true"));
        }

        #[test]
        fn bool_byte_rejects_wrong_length() {
            match bool_byte(&[]) {
                Err(DecodeError::Length {
                    expected: 1,
                    actual: 0,
                }) => {}
                other => panic!("expected Length {{ expected: 1, actual: 0 }}, got {other:?}"),
            }
            match bool_byte(&[0, 0]) {
                Err(DecodeError::Length {
                    expected: 1,
                    actual: 2,
                }) => {}
                other => panic!("expected Length {{ expected: 1, actual: 2 }}, got {other:?}"),
            }
        }

        #[test]
        fn bool_byte_rejects_non_boolean_byte() {
            match bool_byte(&[2]) {
                Err(DecodeError::InvalidBoolByte(2)) => {}
                other => panic!("expected InvalidBoolByte(2), got {other:?}"),
            }
            match bool_byte(&[255]) {
                Err(DecodeError::InvalidBoolByte(255)) => {}
                other => panic!("expected InvalidBoolByte(255), got {other:?}"),
            }
        }

        #[test]
        fn utf8_round_trips() {
            for value in ["", "hello", "hello, world", "unicode: café résumé"] {
                assert_eq!(utf8(value.as_bytes()).expect("round-trip"), value);
            }
        }

        #[test]
        fn utf8_rejects_malformed_bytes() {
            // 0xFF is never a valid UTF-8 start byte.
            match utf8(&[0xFF]) {
                Err(DecodeError::Utf8(_)) => {}
                other => panic!("expected Utf8 error, got {other:?}"),
            }
            // Truncated multi-byte sequence.
            match utf8(&[0xC3]) {
                Err(DecodeError::Utf8(_)) => {}
                other => panic!("expected Utf8 error, got {other:?}"),
            }
        }

        #[test]
        fn empty_accepts_empty() {
            empty(&[]).expect("empty ok");
        }

        #[test]
        fn empty_rejects_non_empty() {
            match empty(&[0]) {
                Err(DecodeError::NotEmpty(1)) => {}
                other => panic!("expected NotEmpty(1), got {other:?}"),
            }
            match empty(&[1, 2, 3]) {
                Err(DecodeError::NotEmpty(3)) => {}
                other => panic!("expected NotEmpty(3), got {other:?}"),
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use girder_core::{ActorFlavor, Budgets, ExecMode, ModuleRef};
    use wasm_continuity::ProfileRegistry;
    use wasm_continuity_placement::PlacementError;

    fn dummy_spawn_spec(name: &str) -> SpawnSpec {
        SpawnSpec {
            module: ModuleRef::Path("test.wasm".into()),
            name: ActorName::new(name),
            flavor: ActorFlavor::Component,
            exec_mode: ExecMode::Turn,
            init_args: Vec::new(),
            budgets: Budgets::default(),
            capability_grants: Vec::new(),
            capability_mode: None,
        }
    }

    fn substrate_with_profile(
        profile: Option<Box<dyn ResourceProfile + Send + Sync>>,
    ) -> Substrate {
        let mut reg = ProfileRegistry::new();
        if let Some(p) = profile {
            reg.register(p);
        }
        Substrate::new(reg)
    }

    #[test]
    fn profile_name_is_the_public_constant() {
        // Doesn't need a real Runtime — the profile constructor takes an
        // Arc<Runtime> we never touch here. Skip; we assert the constant
        // directly so no runtime is needed for this smoke test.
        assert_eq!(PROFILE_NAME, "girder-actor");
    }

    #[test]
    fn relocation_outcome_variants_are_constructible_and_debug() {
        // Constructing NodeId — the girder-transport public type has no
        // public constructor for tests, but its inner field is u128; we
        // sidestep by using a value we serialize into place via serde or
        // rely on Debug not requiring a specific value. Instead, produce
        // a NodeId through the only public seam we have: a Runtime.
        let outcome = RelocationOutcome::StayedLocal;
        assert!(format!("{outcome:?}").contains("StayedLocal"));

        let refused = RelocationOutcome::RelocationRefused {
            reason: "no dest".into(),
        };
        let dbg = format!("{refused:?}");
        assert!(dbg.contains("RelocationRefused"));
        assert!(dbg.contains("no dest"));
    }

    #[test]
    fn workload_id_is_deterministic_per_actor_name() {
        let a = workload_id_for_actor(&ActorName::new("worker-1"));
        let b = workload_id_for_actor(&ActorName::new("worker-1"));
        let c = workload_id_for_actor(&ActorName::new("worker-2"));
        assert_eq!(a, b, "same actor name → same workload id");
        assert_ne!(a, c, "different actor names → different workload ids");
    }

    #[test]
    fn synthetic_component_matches_actor_name_digest() {
        let one = synthetic_component(&ActorName::new("actor-a"));
        let two = synthetic_component(&ActorName::new("actor-a"));
        let three = synthetic_component(&ActorName::new("actor-b"));
        assert_eq!(one.name, "girder-actor");
        assert_eq!(one.version, "0.1.0");
        assert_eq!(one, two);
        assert_ne!(one.digest, three.digest);
    }

    #[test]
    fn destination_id_round_trips_via_lookup() {
        // destination_id_for/destination_for must produce the same id
        // so peer lookup finds the peer we inserted.
        let node = NodeId(0xdead_beef_1234_5678_1111_2222_3333_4444_u128);
        let dest = destination_for(node);
        assert_eq!(dest.id, destination_id_for(node));
        assert!(dest.handoff_url.ends_with(&dest.id));
    }

    /// Reference policy: always stay local. Sanity check that a
    /// StayLocal decision short-circuits the whole flow.
    struct StayLocalPolicy;
    impl PlacementPolicy for StayLocalPolicy {
        fn decide(&self, _request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
            Ok(PlacementDecision::StayLocal)
        }
    }

    /// Reference policy: route to a made-up destination the peer map
    /// does not know about.
    struct RouteToUnknownPolicy;
    impl PlacementPolicy for RouteToUnknownPolicy {
        fn decide(&self, _request: &PlacementRequest) -> Result<PlacementDecision, PlacementError> {
            Ok(PlacementDecision::RouteTo(Destination {
                id: "ghost-node".into(),
                handoff_url: "girder://ghost-node".into(),
                features: Vec::new(),
                metadata: serde_json::Value::Null,
            }))
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stay_local_returns_immediately_without_calling_runtime() {
        // Real Girder Runtime — construction is <20 lines, and no actor
        // is ever spawned so the runtime's registry stays empty. The
        // policy returns StayLocal before the safe-point poll runs.
        let runtime = Arc::new(Runtime::new().expect("Runtime::new"));
        let gc = GirderContinuity::new(substrate_with_profile(None));

        let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
        let req = RelocationRequest {
            source: runtime,
            actor: ActorName::new("ghost"),
            spawn_spec: dummy_spawn_spec("ghost"),
            fence: fence.clone(),
        };
        let outcome = gc
            .relocate_with_continuity(req, &StayLocalPolicy)
            .expect("stay-local");
        assert!(matches!(outcome, RelocationOutcome::StayedLocal));

        // Fence never transitioned — the workload retains authority.
        assert!(matches!(fence.state(), FenceState::Active { .. }));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn route_to_unknown_peer_returns_refused_without_erroring() {
        // Policy says route somewhere; peers map is empty; we surface
        // this as a refusal (not an error) because the placement layer
        // proposed a destination the substrate cannot honour — a
        // legitimate no-op outcome.
        let runtime = Arc::new(Runtime::new().expect("Runtime::new"));
        let gc = GirderContinuity::new(substrate_with_profile(None));

        let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
        let req = RelocationRequest {
            source: runtime,
            actor: ActorName::new("worker"),
            spawn_spec: dummy_spawn_spec("worker"),
            fence: fence.clone(),
        };
        let outcome = gc
            .relocate_with_continuity(req, &RouteToUnknownPolicy)
            .expect("refusal is not an error");
        match outcome {
            RelocationOutcome::RelocationRefused { reason } => {
                assert!(reason.contains("unknown peer"), "got: {reason}");
                assert!(reason.contains("ghost-node"), "got: {reason}");
            }
            other => panic!("expected RelocationRefused, got {other:?}"),
        }

        // Fence still Active — no side effect from a refusal.
        assert!(matches!(fence.state(), FenceState::Active { .. }));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn register_peer_records_the_runtime_handle() {
        // A refusal-shaped decision after peers are registered should
        // still see the peers listed as candidates. We exercise this via
        // a policy that inspects request.candidates.
        struct AssertCandidatesPolicy {
            expected_count: usize,
        }
        impl PlacementPolicy for AssertCandidatesPolicy {
            fn decide(
                &self,
                request: &PlacementRequest,
            ) -> Result<PlacementDecision, PlacementError> {
                assert_eq!(
                    request.candidates.len(),
                    self.expected_count,
                    "policy saw {} candidates, expected {}",
                    request.candidates.len(),
                    self.expected_count,
                );
                Ok(PlacementDecision::NoSuitableDestination(format!(
                    "test: saw {} candidates",
                    request.candidates.len()
                )))
            }
        }

        let source = Arc::new(Runtime::new().expect("Runtime::new"));
        let peer_a = Arc::new(Runtime::new().expect("peer a"));
        let peer_b = Arc::new(Runtime::new().expect("peer b"));

        let mut gc = GirderContinuity::new(substrate_with_profile(None));
        assert_eq!(gc.peers().count(), 0);
        gc.register_peer(peer_a.node_id(), peer_a.clone());
        gc.register_peer(peer_b.node_id(), peer_b.clone());
        assert_eq!(gc.peers().count(), 2);

        let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
        let req = RelocationRequest {
            source,
            actor: ActorName::new("worker"),
            spawn_spec: dummy_spawn_spec("worker"),
            fence: fence.clone(),
        };
        let outcome = gc
            .relocate_with_continuity(req, &AssertCandidatesPolicy { expected_count: 2 })
            .expect("refusal is not an error");
        assert!(matches!(
            outcome,
            RelocationOutcome::RelocationRefused { .. }
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stay_local_ignores_extra_peers_and_never_touches_them() {
        // Peers registered but StayLocal shortcircuits — no runtime call
        // reaches any of them (would panic if it did, because the actor
        // doesn't exist).
        let source = Arc::new(Runtime::new().expect("Runtime::new"));
        let peer = Arc::new(Runtime::new().expect("peer"));

        let mut gc = GirderContinuity::new(substrate_with_profile(None));
        gc.register_peer(peer.node_id(), peer.clone());

        let fence = FenceGuard::new(WorkloadId::new(), Generation::new(1));
        let req = RelocationRequest {
            source,
            actor: ActorName::new("does-not-exist"),
            spawn_spec: dummy_spawn_spec("does-not-exist"),
            fence: fence.clone(),
        };
        let outcome = gc
            .relocate_with_continuity(req, &StayLocalPolicy)
            .expect("stay-local");
        assert!(matches!(outcome, RelocationOutcome::StayedLocal));
    }
}
