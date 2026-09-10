//! Actor + Component target dispatch seams (ADR-0015 §Rollout S5).
//!
//! Chronos owns the retry / audit / timeout accounting around every
//! dispatch but delegates the actual "reach the runtime and return a
//! reply" call to embedder-supplied backends. The two traits in this
//! module are those seams; the `Null*TargetDispatcher` defaults return
//! a stable `<domain>-runtime-unavailable` [`crate::types::ExecutionError`]
//! so a Chronos deployment that has not wired a real backend reports
//! the shape unambiguously (target *is* supported at the WIT / type
//! level; the runtime that services it is simply not attached).
//!
//! The `*Slot` late-swap wrappers mirror
//! [`super::config::ProcedureDispatcherSlot`] — Chronos boots before
//! any girder / component-manager runtime is composed, so the slot lets
//! bootstrap code hand in a stub at construction and swap the real
//! backend in later.

use std::sync::{Arc, Mutex};

use wasmos_sql_types::procedures::{InvocationContext, ProcedureResult};

use crate::types::{ActorTarget, ComponentTarget, ExecutionError, KeyValue, PlacementPolicy};

/// Dispatch surface for `InvocationTarget::Actor` targets.
///
/// **Trait seam — no in-workspace default implementation ships wired.**
/// Chronos owns the retry/audit/timeout accounting around each dispatch
/// but delegates the actual "send a message to an actor and get a
/// reply" call to an embedder-supplied backend. Production wiring
/// (once girder's actor runtime is composed into a wasmos deployment)
/// installs a girder-backed impl of this trait; the workspace's
/// `wasmos-girder-provider` crate remains capability-catalogue-only per
/// its own crate docs (`~/git/wasmos-wt-chronos-s5-actor/crates/
/// wasmos-girder-provider/src/lib.rs:1-45` — "provider catalogue, not
/// an actor runtime").
///
/// Absent an installed impl the [`NullActorTargetDispatcher`] returns
/// a stable `actor-runtime-unavailable` [`ExecutionError`], which
/// replaces the pre-S5 `unsupported-target` shape — the target is
/// supported at the WIT/type level; the runtime that services it is
/// simply not attached to this Chronos deployment.
///
/// # Errors
///
/// Errors returned are handed to
/// [`super::Dispatcher::handle_failure`] verbatim — the impl owns
/// classification (`retryable`, `retry_after`, `domain`, `code`) so
/// that runtime-specific failure modes (e.g. girder's `CallError`
/// variants) map onto Chronos's retry policy without a shared
/// vocabulary crate.
pub trait ActorTargetDispatcher: Send + Sync {
    /// Dispatch an actor target and return its reply.
    ///
    /// `policy` is the per-invocation
    /// [`crate::types::PlacementPolicy`] resolved from the owning
    /// job's `placement` field. Backends that route across nodes
    /// (e.g. the Zenoh-based worker-selection wrapper in
    /// `crates/wasmos-chronos-zenoh-workers/`) consult it to pick a
    /// worker; single-node backends (e.g. the in-process girder
    /// bridge) ignore it. Passing `&PlacementPolicy::default()` is
    /// the "no preferences" case a routing wrapper may substitute a
    /// construction-time default for.
    ///
    /// # Errors
    ///
    /// See trait docs — the impl owns error classification for
    /// Chronos's retry pipeline.
    fn dispatch(
        &self,
        target: &ActorTarget,
        context: &InvocationContext,
        policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError>;
}

/// Dispatch surface for `InvocationTarget::Component` targets.
///
/// Parallel to [`ActorTargetDispatcher`] — an embedder-supplied
/// backend that owns the "invoke this component's exported function
/// by name" call. Absent an installed impl the
/// [`NullComponentTargetDispatcher`] returns a stable
/// `component-runtime-unavailable` error.
///
/// The split from [`ActorTargetDispatcher`] is deliberate: the
/// substrates differ (component-manager vs. girder), the argument
/// encodings differ (WIT value marshalling vs. actor message
/// framing), and each will be wired independently as its substrate
/// lands.
///
/// # Errors
///
/// Same classification contract as [`ActorTargetDispatcher::dispatch`].
pub trait ComponentTargetDispatcher: Send + Sync {
    /// Dispatch a component target and return the exported
    /// function's return value.
    ///
    /// `policy` mirrors [`ActorTargetDispatcher::dispatch`]'s
    /// per-invocation placement argument — see that trait's docstring.
    ///
    /// # Errors
    ///
    /// See trait docs.
    fn dispatch(
        &self,
        target: &ComponentTarget,
        context: &InvocationContext,
        policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError>;
}

/// Stable "no actor runtime attached" [`ExecutionError`] returned by
/// [`NullActorTargetDispatcher`] and consumed by tests / operator
/// tooling that grep on the domain + code pair.
///
/// - `domain = "chronos.actor"`
/// - `code = "actor-runtime-unavailable"`
/// - `retryable = false` (waiting won't help; wiring the runtime does)
pub const ACTOR_RUNTIME_UNAVAILABLE_CODE: &str = "actor-runtime-unavailable";

/// Stable "no component runtime attached" [`ExecutionError`] returned
/// by [`NullComponentTargetDispatcher`]. Symmetric with
/// [`ACTOR_RUNTIME_UNAVAILABLE_CODE`].
pub const COMPONENT_RUNTIME_UNAVAILABLE_CODE: &str = "component-runtime-unavailable";

/// Default [`ActorTargetDispatcher`]. Returns a stable
/// `chronos.actor / actor-runtime-unavailable` [`ExecutionError`] on
/// every call.
///
/// This is deliberately **not** the pre-S5 `unsupported-target` shape
/// — the target *is* supported (typed in WIT, accepted at
/// `create-job`, dispatched through the trait seam here); the
/// deployment simply hasn't wired a runtime that can service it. The
/// error's `details[]` names the actor + message-type so operator
/// tooling can distinguish "wrong target" from "no runtime" without
/// re-parsing the message.
#[derive(Debug, Default)]
pub struct NullActorTargetDispatcher;

impl ActorTargetDispatcher for NullActorTargetDispatcher {
    fn dispatch(
        &self,
        target: &ActorTarget,
        _context: &InvocationContext,
        _policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError> {
        Err(ExecutionError {
            domain: "chronos.actor".into(),
            code: ACTOR_RUNTIME_UNAVAILABLE_CODE.into(),
            message: format!(
                "chronos: no actor-target dispatcher attached (attempted actor={} message-type={})",
                target.actor, target.message_type
            ),
            retryable: false,
            retry_after: None,
            details: vec![
                KeyValue {
                    key: "actor".into(),
                    value: target.actor.clone(),
                },
                KeyValue {
                    key: "message-type".into(),
                    value: target.message_type.clone(),
                },
            ],
        })
    }
}

/// Default [`ComponentTargetDispatcher`]. Symmetric with
/// [`NullActorTargetDispatcher`].
#[derive(Debug, Default)]
pub struct NullComponentTargetDispatcher;

impl ComponentTargetDispatcher for NullComponentTargetDispatcher {
    fn dispatch(
        &self,
        target: &ComponentTarget,
        _context: &InvocationContext,
        _policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError> {
        Err(ExecutionError {
            domain: "chronos.component".into(),
            code: COMPONENT_RUNTIME_UNAVAILABLE_CODE.into(),
            message: format!(
                "chronos: no component-target dispatcher attached (attempted \
                 interface={} function={})",
                target.interface_name, target.function_name
            ),
            retryable: false,
            retry_after: None,
            details: vec![
                KeyValue {
                    key: "interface".into(),
                    value: target.interface_name.clone(),
                },
                KeyValue {
                    key: "function".into(),
                    value: target.function_name.clone(),
                },
            ],
        })
    }
}

/// Shared, late-swappable slot for the [`ActorTargetDispatcher`].
/// Same shape as [`super::config::ProcedureDispatcherSlot`] — the
/// boot-time init has the same chicken-and-egg (Chronos comes up
/// before any girder runtime is composed). Callers hold the
/// [`Arc<Mutex<...>>`] and swap the inner
/// `Arc<dyn ActorTargetDispatcher>` when the real runtime attaches.
pub type ActorTargetDispatcherSlot = Arc<Mutex<Arc<dyn ActorTargetDispatcher>>>;

/// Shared, late-swappable slot for the [`ComponentTargetDispatcher`].
/// Symmetric with [`ActorTargetDispatcherSlot`].
pub type ComponentTargetDispatcherSlot = Arc<Mutex<Arc<dyn ComponentTargetDispatcher>>>;

/// Construct a fresh [`ActorTargetDispatcherSlot`] wrapping the given
/// dispatcher.
#[must_use]
pub fn new_actor_target_dispatcher_slot(
    initial: Arc<dyn ActorTargetDispatcher>,
) -> ActorTargetDispatcherSlot {
    Arc::new(Mutex::new(initial))
}

/// Construct a fresh [`ComponentTargetDispatcherSlot`] wrapping the
/// given dispatcher.
#[must_use]
pub fn new_component_target_dispatcher_slot(
    initial: Arc<dyn ComponentTargetDispatcher>,
) -> ComponentTargetDispatcherSlot {
    Arc::new(Mutex::new(initial))
}
