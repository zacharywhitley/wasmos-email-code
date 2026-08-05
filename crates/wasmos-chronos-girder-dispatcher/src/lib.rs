//! Real girder-runtime-backed [`ActorTargetDispatcher`] for Chronos
//! (ADR-0015 §Rollout S5 follow-up (a)).
//!
//! # What this crate is
//!
//! `wasmos-chronos` ships a [`ActorTargetDispatcher`] trait seam with
//! a [`NullActorTargetDispatcher`] default that returns a stable
//! `chronos.actor / actor-runtime-unavailable`
//! [`wasmos_chronos::types::ExecutionError`] on every dispatch. This
//! crate implements the trait against a live [`girder_runtime::Runtime`]:
//! parse the [`ActorTarget`] into a girder actor name, invoke
//! [`Runtime::call`], map every [`girder_core::CallError`] variant to a
//! stable `chronos.actor / <code>` `ExecutionError`.
//!
//! # Why a separate crate
//!
//! `wasmos-girder-provider` is the girder capability *catalogue* — it
//! publishes `execution.actors` / `execution.supervision-tree` etc.
//! metadata rows and instantiates no runtime. Wiring the runtime is a
//! deployment concern owned by whichever embedder composes girder into
//! a wasmos node. Keeping the bridge in its own isolated-workspace
//! crate preserves that discipline: `wasmos-chronos` itself carries no
//! girder dep, `cargo check -p wasmos-chronos` stays fast, and this
//! bridge only lives on nodes that actually run girder actors.
//!
//! Same isolation pattern as `wasmos-chronos-admin-client` and
//! `wasmos-audit-provider`.
//!
//! # `CallError` → `ExecutionError` mapping
//!
//! Every mapped error has `domain = "chronos.actor"`. Codes are stable
//! and operator-greppable; consult README.md for the table + rationale
//! per variant.
//!
//! # Timeout enforcement
//!
//! `docs/design/chronos-actor-targets.md`'s "Timeout enforcement" §
//! documents three options for how Chronos's `execution_timeout` reaches
//! the backend. **This crate takes option (c) — backend policy** — and
//! does **not** observe `job.policies.timeout.execution_timeout`.
//! [`Runtime::call`] awaits until the actor replies, dies, or is
//! dropped; option (b) (plumb a `deadline_at` into `InvocationContext`)
//! is a follow-up because it requires a trait signature change out of
//! scope for this landing.
//!
//! Dropping the returned future does not leak the girder actor: girder's
//! request/reply pair is a `mpsc::send` + `oneshot::recv`; dropping our
//! `dispatch` frame drops the receiver, and any late reply the actor
//! produces is discarded cleanly on send. The actor keeps processing
//! subsequent messages.
//!
//! # Wiring recipe
//!
//! Three installation shapes, mirroring
//! `docs/design/chronos-actor-targets.md`'s "Installation" §:
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_chronos::install::{install_all, InstallOptions};
//! use wasmos_chronos_girder_dispatcher::girder_actor_dispatcher;
//!
//! let runtime = Arc::new(girder_runtime::Runtime::new()?);
//! let handles = install_all(
//!     store,
//!     clock,
//!     procedure_dispatcher,
//!     InstallOptions {
//!         actor_dispatcher: Some(girder_actor_dispatcher(runtime.clone())),
//!         ..InstallOptions::default()
//!     },
//! );
//! ```
//!
//! Late-swap is symmetric via `handles.set_actor_dispatcher(...)`.
//! See `README.md` for the runnable equivalent + prerequisites.

use std::sync::Arc;

use girder_core::{ActorName, CallError};
use girder_runtime::Runtime;
use wasmos_chronos::dispatcher::ActorTargetDispatcher;
use wasmos_chronos::types::{ActorTarget, ExecutionError, KeyValue, PlacementPolicy};
use wasmos_sql_types::procedures::{InvocationContext, ProcedureResult};

// ---------------------------------------------------------------------
// Stable operator-greppable error codes.
// ---------------------------------------------------------------------

/// Stable [`ExecutionError::domain`] every variant this bridge emits
/// carries. Matches the [`wasmos_chronos::dispatcher::NullActorTargetDispatcher`]
/// convention so operator tooling grepping `domain = "chronos.actor"`
/// catches both "no runtime attached" and "runtime attached but call
/// failed".
pub const CHRONOS_ACTOR_DOMAIN: &str = "chronos.actor";

/// [`CallError::NoSuchActor`] → `code`. The actor name did not resolve
/// on this girder node. Non-retryable: waiting won't help; either the
/// name is wrong or the actor never spawned.
pub const CODE_ACTOR_NOT_FOUND: &str = "actor-not-found";
/// [`CallError::MailboxFull`] → `code`. Girder's request lane is
/// non-blocking (§6.5); a full lane returns immediately. Retryable —
/// the mailbox typically drains on the actor's next turn.
pub const CODE_MAILBOX_FULL: &str = "mailbox-full";
/// [`CallError::StaleReference`] → `code`. The captured `ActorRef` no
/// longer matches the live incarnation (§5.3). Non-retryable at this
/// layer — the caller must re-resolve the name; our `ActorTarget`
/// dispatches by name, not by ref, so this variant is effectively
/// unreachable via this bridge, but we honor the taxonomy for clarity.
pub const CODE_STALE_REFERENCE: &str = "stale-reference";
/// [`CallError::CalleeFailed`] → `code`. Guest actor returned an
/// error, or the request/reply transport reported failure. Non-
/// retryable: this is a callee-classified error and retrying would
/// re-run the same faulting logic. The `message` carries the girder-
/// side detail verbatim for triage.
pub const CODE_CALLEE_FAILED: &str = "callee-failed";
/// [`CallError::Timeout`] → `code`. Girder's own call timeout expired.
/// Retryable: transient callee latency is the common cause.
pub const CODE_TIMEOUT: &str = "timeout";
/// [`CallError::Cancelled`] → `code`. Reply channel dropped mid-call —
/// happens when the actor incarnation dies mid-turn. Non-retryable:
/// Chronos's cancellation semantics prefer this to route to its own
/// `Cancelled` terminal via the dispatcher's post-invoke check rather
/// than a retry.
pub const CODE_CANCELLED: &str = "cancelled";
/// [`CallError::Unauthorized`] → `code`. Girder's Managed capability
/// mode refused the call (§9). Non-retryable: authorization is not a
/// transient state.
pub const CODE_UNAUTHORIZED: &str = "unauthorized";
/// [`CallError::Revoked`] → `code`. A grant covering this call was
/// revoked mid-flight (§9.3). Non-retryable, symmetric with
/// `unauthorized`.
pub const CODE_REVOKED: &str = "revoked";

// ---------------------------------------------------------------------
// The dispatcher.
// ---------------------------------------------------------------------

/// [`ActorTargetDispatcher`] implementation backed by a live girder
/// [`Runtime`].
///
/// The dispatcher holds a shared [`Arc<Runtime>`] handle: the embedder
/// owns the runtime's lifetime (spawns the actors, wires transports,
/// handles supervision) and hands this bridge a clone. Same discipline
/// `wasmos-chronos-admin-client` uses — it does not own a Wasmtime
/// `Engine` either; embedders supply one.
///
/// # Timeouts
///
/// Does **not** honor `job.policies.timeout.execution_timeout`. See the
/// crate-level docs' "Timeout enforcement" § for the rationale (option
/// (c) from `docs/design/chronos-actor-targets.md`).
pub struct GirderActorTargetDispatcher {
    runtime: Arc<Runtime>,
}

impl GirderActorTargetDispatcher {
    /// Construct a dispatcher over an existing girder [`Runtime`].
    ///
    /// The runtime must already have any actors this Chronos deployment
    /// dispatches to `spawn`'ed and reachable by name. Peer discovery,
    /// transport wiring, supervision, and actor lifecycle are all owned
    /// by whichever embedder composed the runtime; this bridge only
    /// routes name-addressed request/reply.
    #[must_use]
    pub fn new(runtime: Arc<Runtime>) -> Self {
        Self { runtime }
    }
}

impl std::fmt::Debug for GirderActorTargetDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GirderActorTargetDispatcher")
            .finish_non_exhaustive()
    }
}

impl ActorTargetDispatcher for GirderActorTargetDispatcher {
    fn dispatch(
        &self,
        target: &ActorTarget,
        _context: &InvocationContext,
        // Girder doesn't route across nodes — the runtime handle is a
        // single in-process actor bus. `PlacementPolicy` is honored by
        // the outer routing wrapper (e.g.
        // `ZenohRoutingActorDispatcher`) that hands the pick to this
        // bridge. Explicitly ignored here to keep the seam contract
        // uniform across backends.
        _policy: &PlacementPolicy,
    ) -> Result<ProcedureResult, ExecutionError> {
        // Bridge sync→async. The Chronos dispatcher already runs inside
        // a tokio worker (its own `invoke_target` uses `block_in_place`
        // for the service arm); we take the same discipline for the
        // actor arm. `Handle::try_current` returns `Err` only when no
        // tokio runtime is present — in that case we surface a
        // structured error so operators can see the misconfiguration
        // rather than triggering the `block_on` panic that would
        // otherwise fire.
        let handle = match tokio::runtime::Handle::try_current() {
            Ok(h) => h,
            Err(_) => {
                return Err(dispatch_error(
                    target,
                    "no-tokio-runtime",
                    "girder dispatcher requires an ambient tokio runtime; \
                     none was present when Chronos called dispatch",
                    false,
                    None,
                ));
            }
        };

        let actor = ActorName::new(&target.actor);
        let message_type = target.message_type.clone();
        let payload = target.payload.clone();
        let runtime = self.runtime.clone();

        // `block_in_place` lets the multi-thread runtime migrate other
        // tasks off this worker while we park on the girder call. The
        // same pattern the sibling service-target path in
        // `wasmos_chronos::dispatcher::Dispatcher::invoke_target` uses.
        let call_result = tokio::task::block_in_place(|| {
            handle.block_on(async move { runtime.call(&actor, &message_type, payload).await })
        });

        match call_result {
            Ok(reply_bytes) => Ok(procedure_result_from_reply(reply_bytes)),
            Err(err) => Err(call_error_to_execution_error(target, err)),
        }
    }
}

// ---------------------------------------------------------------------
// Factory + helpers.
// ---------------------------------------------------------------------

/// Convenience factory returning an [`Arc<dyn ActorTargetDispatcher>`]
/// ready to feed into
/// [`wasmos_chronos::install::InstallOptions::actor_dispatcher`] or
/// [`wasmos_chronos::dispatcher::Dispatcher::set_actor_dispatcher`].
///
/// Equivalent to `Arc::new(GirderActorTargetDispatcher::new(runtime)) as _`
/// but spares embedders the trait-object cast.
#[must_use]
pub fn girder_actor_dispatcher(runtime: Arc<Runtime>) -> Arc<dyn ActorTargetDispatcher> {
    Arc::new(GirderActorTargetDispatcher::new(runtime))
}

/// Wrap the reply bytes into a [`ProcedureResult::Rows`] with a single
/// byte-string [`wasmos_sql_types::Value`] cell.
///
/// Rationale: Chronos's `ProcedureResult` shape has three variants
/// (`Void` / `Rows` / `WorkflowId`) tuned to SQL semantics. Girder replies
/// are opaque byte payloads — the actor + Chronos layers own encoding,
/// not this bridge. `Rows` with a single `Value::Bytes` preserves the
/// payload verbatim so downstream tooling can decode it; `Void` would
/// lose the reply. If the actor genuinely produced no reply (0 bytes)
/// we still surface `Rows(vec![Value::Bytes(vec![])])` so callers who
/// depend on the shape are not surprised — the emptiness is data, not
/// an absence.
fn procedure_result_from_reply(reply: Vec<u8>) -> ProcedureResult {
    ProcedureResult::Rows(vec![wasmos_sql_types::Value::Bytes(reply)])
}

/// Map a girder [`CallError`] onto a Chronos [`ExecutionError`]. See
/// crate-level docs for the mapping table.
fn call_error_to_execution_error(target: &ActorTarget, err: CallError) -> ExecutionError {
    let (code, retryable, message): (&'static str, bool, String) = match &err {
        CallError::NoSuchActor => (
            CODE_ACTOR_NOT_FOUND,
            false,
            format!(
                "girder: no actor bound to name={} (message-type={})",
                target.actor, target.message_type
            ),
        ),
        CallError::MailboxFull => (
            CODE_MAILBOX_FULL,
            true,
            format!(
                "girder: mailbox full for actor={} (message-type={})",
                target.actor, target.message_type
            ),
        ),
        CallError::StaleReference => (
            CODE_STALE_REFERENCE,
            false,
            format!(
                "girder: stale reference for actor={} (message-type={})",
                target.actor, target.message_type
            ),
        ),
        CallError::CalleeFailed(m) => (
            CODE_CALLEE_FAILED,
            false,
            format!(
                "girder: callee failed for actor={} (message-type={}): {m}",
                target.actor, target.message_type
            ),
        ),
        CallError::Timeout => (
            CODE_TIMEOUT,
            true,
            format!(
                "girder: call timed out for actor={} (message-type={})",
                target.actor, target.message_type
            ),
        ),
        CallError::Cancelled => (
            CODE_CANCELLED,
            false,
            format!(
                "girder: call cancelled for actor={} (message-type={})",
                target.actor, target.message_type
            ),
        ),
        CallError::Unauthorized => (
            CODE_UNAUTHORIZED,
            false,
            format!(
                "girder: unauthorized for actor={} (message-type={})",
                target.actor, target.message_type
            ),
        ),
        CallError::Revoked => (
            CODE_REVOKED,
            false,
            format!(
                "girder: capability revoked for actor={} (message-type={})",
                target.actor, target.message_type
            ),
        ),
    };

    dispatch_error(target, code, &message, retryable, None)
}

/// Assemble a [`ExecutionError`] with `domain = "chronos.actor"` and
/// consistent `details[]` entries (actor + message-type — same shape
/// [`wasmos_chronos::dispatcher::NullActorTargetDispatcher`] uses).
fn dispatch_error(
    target: &ActorTarget,
    code: &str,
    message: &str,
    retryable: bool,
    retry_after: Option<wasmos_chronos::types::Duration>,
) -> ExecutionError {
    ExecutionError {
        domain: CHRONOS_ACTOR_DOMAIN.into(),
        code: code.into(),
        message: message.into(),
        retryable,
        retry_after,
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
    }
}
