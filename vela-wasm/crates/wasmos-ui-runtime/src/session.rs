//! Session actor.
//!
//! One session = one wasmtime `Store` = one tokio task. The task enters
//! `store.run_concurrent` once at mount time and stays inside for the
//! session's lifetime, driving the guest's spawn_local pumps as an
//! implicit side effect. Command / snapshot / resynchronize requests
//! arrive on an inbound mpsc; patch events flow out via an outbound
//! mpsc that a `PatchConsumer` writes to from inside the wasmtime
//! event loop.
//!
//! The "single run_concurrent for the whole session" model (§7 of the
//! runtime architecture design) is the one used here — see the module
//! doc's rationale for why per-command run_concurrent would race the
//! counter guest's `spawn_local` writer pump.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use tokio::sync::{mpsc, oneshot, watch, Notify};
use wasmtime::component::{Accessor, Linker, Source, StreamConsumer, StreamResult};
use wasmtime::{Engine, Store, StoreContextMut};

use wasmos_ui_runtime_core::bindings::exports::wasmos::ui::reactive_view::{
    CommandRejectedResult, CommandResult, MountRequest, PatchGapInfo, PatchSet, UiCommand, Version,
    ViewError, ViewMetadata, ViewSnapshot,
};
use wasmos_ui_runtime_core::{
    CapabilityGrant, DenialReason, HostState, RevocationSignal, RevocationSubscriber, RuntimeError,
    SessionId,
};

use crate::audit::{AuditEvent, DetachReason, SharedSink};

/// Everything a caller needs to interact with a live session.
///
/// Returned via the mount-ack oneshot once the guest has been mounted
/// and the initial snapshot pulled. The session actor keeps running in
/// its own tokio task; dropping every clone of `cmd_tx` (i.e. dropping
/// the enclosing `MountedSession`) signals the actor to detach.
pub(crate) struct MountAck {
    pub view_id: String,
    pub metadata: ViewMetadata,
    pub initial_snapshot: ViewSnapshot,
    pub cmd_tx: mpsc::Sender<CommandRequest>,
    pub patch_rx: mpsc::UnboundedReceiver<PatchSet>,
    pub grant: CapabilityGrant,
    /// Watches the patch-stream fault state. `None` while the stream
    /// is healthy or ended cleanly; `Some(_)` once the runtime has
    /// terminated the stream because of an unrecoverable condition
    /// (guest trap, patch version gap, decoding fault). The
    /// corresponding `patch_rx` is dropped by the actor on fault so
    /// consumers can also observe the fault by seeing `patch_rx.recv()`
    /// return `None`.
    pub fault_rx: watch::Receiver<Option<ViewError>>,
}

/// Message the session actor accepts on its inbound channel.
pub(crate) enum CommandRequest {
    Command {
        cmd: UiCommand,
        reply: oneshot::Sender<Result<CommandResult, RuntimeError>>,
    },
    Snapshot {
        reply: oneshot::Sender<Result<ViewSnapshot, RuntimeError>>,
    },
    Resynchronize {
        since: Version,
        reply: oneshot::Sender<Result<ViewSnapshot, RuntimeError>>,
    },
    /// Cancel an in-flight command identified by its `idempotency-key`.
    ///
    /// The actor takes two coordinated steps:
    ///  1. If a matching reply is still in the `inflight` map, it
    ///     resolves that reply with `CommandResult::Rejected { code:
    ///     "cancelled" }` and drops the guest's eventual outcome.
    ///     The caller's `MountedSession::command().await` sees the
    ///     cancellation as a definite outcome without waiting on the
    ///     guest.
    ///  2. It also calls the guest's `cancel-command(idempotency_key)`
    ///     WIT method so a cooperating guest can unwind whatever
    ///     spawn_local work it had in flight. The guest's boolean
    ///     return (whether it actually observed the cancel) is
    ///     forwarded back to the caller via `CancelOutcome`.
    Cancel {
        idempotency_key: String,
        reply: oneshot::Sender<Result<CancelOutcome, RuntimeError>>,
    },
    /// Immediate detach. Actor sends `guest.detach()`, drops the
    /// resource, exits. Sender is optional so a `Drop`-triggered detach
    /// (no waiter) is idiomatic.
    Detach { reply: Option<oneshot::Sender<()>> },
}

/// Outcome of a `Cancel` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancelOutcome {
    /// The actor matched an in-flight command's `idempotency-key`
    /// and resolved its reply with `Rejected("cancelled")`. `true`
    /// if the guest's `cancel-command` also reported it observed
    /// the flag.
    Cancelled { guest_observed: bool },
    /// No in-flight command had a matching `idempotency-key` in the
    /// actor's map (already completed, never dispatched, or the key
    /// was reused). Guest was NOT called.
    NoMatch,
}

/// Spawn the session actor. Returns immediately; the actor signals
/// mount success/failure via `mount_reply`.
///
/// The caller is expected to keep the returned `JoinHandle` for
/// shutdown / observability; dropping it does not abort the task.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_session(
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    component: Arc<wasmtime::component::Component>,
    request: MountRequest,
    grant: CapabilityGrant,
    audit: SharedSink,
    revocation_sub: RevocationSubscriber,
    mount_reply: oneshot::Sender<Result<MountAck, RuntimeError>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let outcome = run_session_actor(
            engine,
            linker,
            component,
            request,
            grant,
            audit,
            revocation_sub,
            mount_reply,
        )
        .await;
        if let Err(err) = outcome {
            tracing::error!(?err, "session actor exited with error");
        }
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_session_actor(
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    component: Arc<wasmtime::component::Component>,
    request: MountRequest,
    grant: CapabilityGrant,
    audit: SharedSink,
    mut revocation_sub: RevocationSubscriber,
    mount_reply: oneshot::Sender<Result<MountAck, RuntimeError>>,
) -> Result<(), RuntimeError> {
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<CommandRequest>(64);
    let (patch_tx, patch_rx) = mpsc::unbounded_channel::<PatchSet>();
    // Consumer gets its own clone so `patch_tx` outlives the
    // `run_concurrent` closure — the actor drops it explicitly after
    // draining `pending_fault` into `fault_tx`, which pins the ordering
    // "fault visible before stream closes" for downstream consumers.
    let consumer_patch_tx = patch_tx.clone();
    // Shared fault slot the PatchConsumer writes on stream-side
    // termination (patch gap, decoding fault). The actor drains it
    // after `run_concurrent` returns so caller-visible fault state
    // is set atomically with dropping `patch_tx`. `watch` gives us
    // a broadcast, cheap-to-clone receiver for MountedSession::fault.
    let (fault_tx, fault_rx) = watch::channel::<Option<ViewError>>(None);
    let pending_fault: Arc<Mutex<Option<ViewError>>> = Arc::new(Mutex::new(None));
    // Notify the actor when the PatchConsumer records a fault so the
    // command loop drops out of `select!`, releases the wasmtime
    // resource, and exits `run_concurrent` promptly rather than
    // waiting for the caller to observe the fault and drop the
    // MountedSession.
    let fault_notify: Arc<Notify> = Arc::new(Notify::new());

    let mut store = Store::new(&engine, HostState::new(grant.clone()));

    // Enter run_concurrent for the whole session's lifetime. Everything
    // touching the guest — mount, initial snapshot, patch subscribe,
    // command dispatch, resync, detach — happens inside this scope so
    // the guest's spawn_local writer pump keeps making progress.
    let consumer_fault = pending_fault.clone();
    let consumer_notify = fault_notify.clone();
    let actor_notify = fault_notify.clone();
    // Keep a clone of the audit sink OUTSIDE the closure so the
    // post-run cleanup can still record a `PatchStreamFaulted` for
    // wasmtime-trap faults synthesized after the closure returns.
    let audit_outer = audit.clone();
    let session_result: Result<Result<(), RuntimeError>, wasmtime::Error> = store
        .run_concurrent(async move |accessor: &Accessor<HostState>| -> Result<(), RuntimeError> {
            // ---- Instantiate the component into the store ---------
            let bindings = accessor
                .with(|mut access| {
                    let pre = linker
                        .instantiate_pre(&component)
                        .map_err(|e| RuntimeError::internal(format!("instantiate_pre: {e:#}")))?;
                    let pre = wasmos_ui_runtime_core::BrowserUiPre::new(pre).map_err(|e| {
                        RuntimeError::internal(format!("BrowserUiPre::new: {e:#}"))
                    })?;
                    pre.instantiate(&mut access).map_err(|e| {
                        RuntimeError::internal(format!("instantiate: {e:#}"))
                    })
                })
                .map_err(|e| e)?;

            let provider = bindings.wasmos_ui_reactive_view();
            let component_ident = request.component.clone();
            let projection_ident = request.projection.clone();

            // Trace resume-lane traffic before dispatch so the audit
            // record survives even if the guest rejects the
            // descriptor. Descriptor shape is opaque to the runtime
            // (guests define it); recording it verbatim keeps the
            // capsule's contract legible to operators without
            // requiring the runtime to parse anything.
            if let Some(desc) = request.continuation.as_deref() {
                audit.record(AuditEvent::ContinuationAttempt {
                    component: component_ident.clone(),
                    projection: projection_ident.clone(),
                    descriptor: desc.to_string(),
                });
            }

            // ---- Call mount ---------------------------------------
            let mount_res = provider
                .call_mount(accessor, request)
                .await
                .map_err(|e| RuntimeError::internal(format!("call_mount: {e:#}")))?;

            let resource = match mount_res {
                Ok(r) => r,
                Err(view_err) => {
                    // Fail the mount, tell the caller, exit the actor.
                    let _ = mount_reply.send(Err(RuntimeError::View(view_err)));
                    return Ok(());
                }
            };

            let view_session = provider.view_session();

            // ---- Initial snapshot + metadata ----------------------
            let metadata = view_session
                .func_metadata()
                .call_concurrent(accessor, (resource,))
                .await
                .map_err(|e| RuntimeError::internal(format!("call_metadata: {e:#}")))?
                .0;

            let initial_snapshot = view_session
                .func_snapshot()
                .call_concurrent(accessor, (resource,))
                .await
                .map_err(|e| RuntimeError::internal(format!("call_snapshot: {e:#}")))?
                .0;

            let view_id = metadata.id.clone();

            // ---- Subscribe to patches -----------------------------
            let stream_reader = view_session
                .func_subscribe_patches()
                .call_concurrent(accessor, (resource,))
                .await
                .map_err(|e| RuntimeError::internal(format!("call_subscribe_patches: {e:#}")))?
                .0;

            // Pipe the reader into a PatchConsumer that forwards each
            // PatchSet to the outbound mpsc. Consumer owns:
            //  - the outbound sender
            //  - a running "last to-version" for the gap check
            //  - a clone of the audit sink so gaps get logged
            let consumer = PatchConsumer {
                tx: consumer_patch_tx,
                view_id: view_id.clone(),
                expected_from: initial_snapshot.version,
                audit: audit.clone(),
                fault_slot: consumer_fault.clone(),
                fault_notify: consumer_notify.clone(),
                faulted: false,
            };
            accessor
                .with(|access| stream_reader.pipe(access, consumer))
                .map_err(|e| RuntimeError::internal(format!("pipe patch stream: {e:#}")))?;

            // ---- Ack the mount ------------------------------------
            audit.record(AuditEvent::ViewMounted {
                view_id: view_id.clone(),
                component: component_ident,
                projection: projection_ident,
                grant_id: grant.id().to_string(),
            });

            let ack = MountAck {
                view_id: view_id.clone(),
                metadata,
                initial_snapshot,
                cmd_tx,
                patch_rx,
                grant: grant.clone(),
                fault_rx: fault_rx.clone(),
            };
            if mount_reply.send(Ok(ack)).is_err() {
                // Caller went away before we could hand back the ack.
                // Best-effort detach and exit.
                let _ = view_session
                    .func_detach()
                    .call_concurrent(accessor, (resource,))
                    .await;
                return Ok(());
            }

            // ---- Command dispatch loop ----------------------------
            //
            // `select!` lets us abandon the loop when the PatchConsumer
            // signals a fault via `fault_notify`, without waiting for
            // the outer MountedSession to notice patch_rx closing.
            //
            // In-flight commands' reply channels are held in
            // `inflight`, keyed by `ui-command.idempotency-key`. The
            // Cancel arm scans the map to resolve the caller's future
            // immediately with a synthetic `Rejected("cancelled")` —
            // even if the guest itself keeps executing. See the WIT
            // doc-comment on `cancel-command` for the rationale (same
            // semantics as `fetch()` + AbortController).
            //
            // A `RevocationSubscriber` arm joined the select! per
            // D-013 §Follows-from. Every actor gets a clone of the
            // runtime-wide watch channel at spawn time; only the arm
            // whose stored `session_id` matches `self_session_id`
            // reacts. Everyone else no-ops. The subscriber is checked
            // ONCE before entering the loop too so a revocation
            // published between `subscribe` and the first `select!`
            // tick isn't missed.
            let mut detach_reason = DetachReason::Shutdown;
            let self_session_id = SessionId::from(view_id.clone());
            let mut inflight: std::collections::HashMap<
                String,
                oneshot::Sender<Result<CommandResult, RuntimeError>>,
            > = std::collections::HashMap::new();
            // Snapshot check: a revoke that arrived during mount
            // lands in the watch's stored slot. Match on the current
            // value before entering the select loop so a revocation
            // for us doesn't sit dormant until the next `changed()`.
            let mut preloop_revoked = false;
            if let RevocationSignal::Revoked { session_id, reason, at, .. } =
                revocation_sub.borrow_current()
            {
                if session_id == self_session_id {
                    audit.record(AuditEvent::RevocationExecuted {
                        view_id: view_id.clone(),
                        reason_tag: reason.tag(),
                        reason: reason.to_denial(),
                        at,
                    });
                    detach_reason = DetachReason::Revoked;
                    preloop_revoked = true;
                }
            }
            loop {
                if preloop_revoked {
                    // Pre-loop match caught a pending revocation for
                    // us. Break immediately so the guest is detached
                    // and the actor exits without ever dispatching a
                    // command against a revoked grant.
                    break;
                }
                tokio::select! {
                    _ = actor_notify.notified() => {
                        detach_reason = DetachReason::ActorError;
                        break;
                    }
                    changed = revocation_sub.changed() => {
                        if changed.is_err() {
                            // Every RevocationChannel clone has been
                            // dropped. No more revocations will ever
                            // fire; the actor keeps running on its
                            // other arms.
                            continue;
                        }
                        let value = revocation_sub.borrow_current();
                        match value {
                            RevocationSignal::Idle => {
                                // Never happens on `changed()` in
                                // practice — the initial Idle is
                                // consumed by the pre-loop peek, and
                                // publishers only send `Revoked`.
                                // Kept as an explicit arm so a future
                                // "reset to Idle after tear-down"
                                // policy has somewhere to land.
                            }
                            RevocationSignal::Revoked { session_id, reason, at, .. } => {
                                if session_id != self_session_id {
                                    // Signal was for a different actor.
                                    // Every actor sees every event;
                                    // filter to the ones addressed to us.
                                    continue;
                                }
                                // Resolve every still-in-flight command's
                                // reply with a synthetic Rejected. The
                                // guest may keep executing — its return
                                // value is dropped when the actor exits.
                                // Same shape as the Cancel arm; distinct
                                // code ("authority-revoked") so callers
                                // can tell revocation apart from an
                                // explicit user-driven cancel.
                                let denial = reason.to_denial();
                                for (_key, cmd_reply) in inflight.drain() {
                                    let _ = cmd_reply.send(Ok(CommandResult::Rejected(
                                        CommandRejectedResult {
                                            code: "authority-revoked".to_string(),
                                            message: denial.clone(),
                                        },
                                    )));
                                }
                                audit.record(AuditEvent::RevocationExecuted {
                                    view_id: view_id.clone(),
                                    reason_tag: reason.tag(),
                                    reason: denial,
                                    at,
                                });
                                detach_reason = DetachReason::Revoked;
                                break;
                            }
                        }
                    }
                    maybe = cmd_rx.recv() => {
                        let Some(req) = maybe else { break; };
                        match req {
                            CommandRequest::Command { cmd, reply } => {
                                // Grant-expiry gate — a grant that
                                // expired mid-session refuses every
                                // subsequent command with a Rejected
                                // outcome whose code names the
                                // structured denial. The audit path
                                // still records the rejection so
                                // operators can trace the revocation.
                                // See D-013.
                                if grant.is_expired() {
                                    audit.record(AuditEvent::CommandRejected {
                                        view_id: view_id.clone(),
                                        name: cmd.name.clone(),
                                        code: DenialReason::Expired.tag().to_string(),
                                    });
                                    let _ = reply.send(Ok(CommandResult::Rejected(
                                        CommandRejectedResult {
                                            code: "authority-expired".to_string(),
                                            message: DenialReason::Expired.to_string(),
                                        },
                                    )));
                                    continue;
                                }
                                let name = cmd.name.clone();
                                let key = cmd.idempotency_key.clone();
                                inflight.insert(key.clone(), reply);
                                let outcome = view_session
                                    .func_command()
                                    .call_concurrent(accessor, (resource, cmd))
                                    .await
                                    .map(|(r,)| r);
                                // If the reply is still in the map,
                                // the command completed without being
                                // cancelled and we should deliver it.
                                let Some(reply) = inflight.remove(&key) else {
                                    // Cancelled mid-flight; the Cancel
                                    // arm already replied. Drop the
                                    // guest's outcome silently.
                                    if let Ok(res) = &outcome {
                                        tracing::debug!(
                                            view_id = %view_id,
                                            key = %key,
                                            ?res,
                                            "guest command returned after cancellation",
                                        );
                                    }
                                    continue;
                                };

                                match &outcome {
                                    Ok(CommandResult::Accepted(ok)) => {
                                        audit.record(AuditEvent::CommandAccepted {
                                            view_id: view_id.clone(),
                                            name,
                                            command_id: ok.command_id.clone(),
                                        });
                                    }
                                    Ok(CommandResult::Rejected(rej)) => {
                                        audit.record(AuditEvent::CommandRejected {
                                            view_id: view_id.clone(),
                                            name,
                                            code: rej.code.clone(),
                                        });
                                    }
                                    Ok(CommandResult::Conflict(actual)) => {
                                        audit.record(AuditEvent::CommandConflict {
                                            view_id: view_id.clone(),
                                            name,
                                            // We don't have `expected` here — kept as
                                            // audit-only nicety; Phase 2 can thread
                                            // the caller's expected value through.
                                            expected_version: 0,
                                            actual_version: *actual,
                                        });
                                    }
                                    Err(e) => {
                                        tracing::warn!(?e, "guest command errored");
                                    }
                                }

                                let _ = reply.send(
                                    outcome.map_err(|e| {
                                        RuntimeError::internal(format!("call_command: {e:#}"))
                                    }),
                                );
                            }
                            CommandRequest::Snapshot { reply } => {
                                if grant.is_expired() {
                                    let _ = reply.send(Err(RuntimeError::View(
                                        ViewError::AuthorityDenied(
                                            DenialReason::Expired.to_string(),
                                        ),
                                    )));
                                    continue;
                                }
                                let outcome = view_session
                                    .func_snapshot()
                                    .call_concurrent(accessor, (resource,))
                                    .await
                                    .map(|(r,)| r)
                                    .map_err(|e| {
                                        RuntimeError::internal(format!("call_snapshot: {e:#}"))
                                    });
                                let _ = reply.send(outcome);
                            }
                            CommandRequest::Resynchronize { since, reply } => {
                                if grant.is_expired() {
                                    let _ = reply.send(Err(RuntimeError::View(
                                        ViewError::AuthorityDenied(
                                            DenialReason::Expired.to_string(),
                                        ),
                                    )));
                                    continue;
                                }
                                audit.record(AuditEvent::ResynchronizeRequested {
                                    view_id: view_id.clone(),
                                    since,
                                });
                                let outcome = view_session
                                    .func_resynchronize()
                                    .call_concurrent(accessor, (resource, since))
                                    .await
                                    .map(|(r,)| r)
                                    .map_err(|e| {
                                        RuntimeError::internal(format!("call_resynchronize: {e:#}"))
                                    });
                                let _ = reply.send(outcome);
                            }
                            CommandRequest::Cancel { idempotency_key, reply } => {
                                // Actor-side cancel first — pull the
                                // reply from the map so the caller's
                                // future resolves immediately with a
                                // Rejected("cancelled") result.
                                let matched = inflight.remove(&idempotency_key);
                                let outcome = if let Some(cmd_reply) = matched {
                                    let _ = cmd_reply.send(Ok(CommandResult::Rejected(
                                        wasmos_ui_runtime_core::bindings::exports::wasmos::ui::reactive_view::CommandRejectedResult {
                                            code: "cancelled".to_string(),
                                            message: format!(
                                                "cancelled by idempotency-key {idempotency_key:?}"
                                            ),
                                        },
                                    )));
                                    // Guest-side cancel next — a
                                    // cooperating guest gets the
                                    // signal to unwind its own
                                    // spawn_local work. Result is
                                    // advisory; false is fine.
                                    let guest_observed = match view_session
                                        .func_cancel_command()
                                        .call_concurrent(
                                            accessor,
                                            (resource, idempotency_key.clone()),
                                        )
                                        .await
                                    {
                                        Ok((v,)) => v,
                                        Err(e) => {
                                            tracing::warn!(
                                                view_id = %view_id,
                                                key = %idempotency_key,
                                                ?e,
                                                "guest cancel-command errored",
                                            );
                                            false
                                        }
                                    };
                                    audit.record(AuditEvent::CommandCancelled {
                                        view_id: view_id.clone(),
                                        idempotency_key: idempotency_key.clone(),
                                        guest_observed,
                                    });
                                    CancelOutcome::Cancelled { guest_observed }
                                } else {
                                    CancelOutcome::NoMatch
                                };
                                let _ = reply.send(Ok(outcome));
                            }
                            CommandRequest::Detach { reply } => {
                                detach_reason = DetachReason::Explicit;
                                if let Some(r) = reply {
                                    let _ = r.send(());
                                }
                                break;
                            }
                        }
                    }
                }
            }

            // ---- Detach the guest, release the resource -----------
            if let Err(e) = view_session
                .func_detach()
                .call_concurrent(accessor, (resource,))
                .await
            {
                audit.record(AuditEvent::ResourceReleaseFailed {
                    view_id: view_id.clone(),
                    reason: format!("call_detach: {e:#}"),
                });
            }
            audit.record(AuditEvent::ViewDetached {
                view_id,
                reason: detach_reason,
            });

            Ok(())
        })
        .await;

    // Post-run cleanup. Order matters:
    //   1. Materialize any fault. If `run_concurrent` errored (guest
    //      trap, host panic) synthesize an `internal` fault so the
    //      caller's `fault()` future resolves — the wasmtime error
    //      message goes verbatim into the string.
    //   2. Publish it via `fault_tx.send` BEFORE dropping `patch_tx`
    //      so a consumer that races `patch_rx.recv() == None` sees
    //      `fault_rx.borrow() == Some(_)` too (not just a bare
    //      close). This is the invariant `MountedSession::fault` and
    //      `subscribe_patches` callers rely on.
    //   3. Drop `patch_tx` — the last outer sender — so `patch_rx`
    //      now returns `None`.
    {
        let mut slot = pending_fault.lock().unwrap();
        if slot.is_none() {
            if let Err(ref e) = session_result {
                *slot = Some(ViewError::Internal(format!("run_concurrent: {e:#}")));
                audit_outer.record(AuditEvent::PatchStreamFaulted {
                    view_id: String::new(),
                    reason: "internal".to_string(),
                });
            }
        }
        if let Some(err) = slot.take() {
            let _ = fault_tx.send(Some(err));
        }
    }
    drop(patch_tx);

    match session_result {
        Ok(inner) => inner,
        Err(e) => Err(RuntimeError::internal(format!("run_concurrent: {e:#}"))),
    }
}

// ---------------------------------------------------------------------
// PatchConsumer — wasmtime StreamConsumer that forwards each PatchSet
// out to the outbound mpsc, enforcing dense version-monotonicity as it
// goes.
// ---------------------------------------------------------------------

struct PatchConsumer {
    tx: mpsc::UnboundedSender<PatchSet>,
    view_id: String,
    /// The `from-version` the next patch is expected to carry. Bumps to
    /// `to-version` on each accepted patch.
    expected_from: u64,
    audit: SharedSink,
    /// Fault slot the actor drains after `run_concurrent` returns. The
    /// consumer writes the `view-error` variant name here on any
    /// stream-side termination (patch gap, source-read failure,
    /// send-side receiver closure with fault pending).
    fault_slot: Arc<Mutex<Option<ViewError>>>,
    /// Wakes the session actor's `select!` so the command loop bails
    /// out immediately on fault. Without this the actor would keep
    /// awaiting `cmd_rx.recv()` until the caller noticed the closed
    /// patch stream and dropped MountedSession.
    fault_notify: Arc<Notify>,
    /// Latched — once true, subsequent invocations short-circuit
    /// straight to `Dropped` so we don't re-record or re-notify a
    /// terminal fault.
    faulted: bool,
}

impl PatchConsumer {
    fn record_fault(&mut self, err: ViewError, reason: &'static str) {
        if self.faulted {
            return;
        }
        self.faulted = true;
        self.audit.record(AuditEvent::PatchStreamFaulted {
            view_id: self.view_id.clone(),
            reason: reason.to_string(),
        });
        // First writer wins: if a fault was already published by a
        // previous invocation of a different code-path we don't clobber.
        let mut slot = self.fault_slot.lock().unwrap();
        if slot.is_none() {
            *slot = Some(err);
        }
        drop(slot);
        self.fault_notify.notify_one();
    }
}

impl<D: 'static> StreamConsumer<D> for PatchConsumer {
    type Item = PatchSet;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        mut store: StoreContextMut<'_, D>,
        mut source: Source<'_, Self::Item>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        if self.faulted {
            return Poll::Ready(Ok(StreamResult::Dropped));
        }
        let remaining = source.remaining(&mut store);
        if remaining == 0 {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let mut buf: Vec<PatchSet> = Vec::with_capacity(remaining);
        if let Err(e) = source.read(&mut store, &mut buf) {
            // Read-side decode error — record and terminate.
            self.record_fault(
                ViewError::Internal(format!("patch stream decode: {e:#}")),
                "internal",
            );
            return Poll::Ready(Ok(StreamResult::Dropped));
        }
        for patch in buf {
            if patch.from_version != self.expected_from {
                self.audit.record(AuditEvent::PatchGap {
                    view_id: self.view_id.clone(),
                    expected_from: self.expected_from,
                    observed_from: patch.from_version,
                });
                let info = PatchGapInfo {
                    have: self.expected_from,
                    next: patch.from_version,
                };
                self.record_fault(ViewError::PatchGap(info), "patch-gap");
                return Poll::Ready(Ok(StreamResult::Dropped));
            }
            self.expected_from = patch.to_version;
            if self.tx.send(patch).is_err() {
                // Receiver dropped — session is being torn down.
                return Poll::Ready(Ok(StreamResult::Dropped));
            }
        }
        Poll::Ready(Ok(StreamResult::Completed))
    }
}
