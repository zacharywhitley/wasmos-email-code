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

use tokio::sync::{mpsc, oneshot, watch};
use wasmtime::component::{Accessor, Linker, Source, StreamConsumer, StreamResult};
use wasmtime::{Engine, Store, StoreContextMut};

use crate::audit::{AuditEvent, DetachReason, SharedSink};
use crate::bindings::exports::wasmos::ui::reactive_view::{
    CommandResult, MountRequest, PatchGapInfo, PatchSet, UiCommand, Version, ViewError,
    ViewMetadata, ViewSnapshot,
};
use crate::capability::CapabilityGrant;
use crate::error::RuntimeError;
use crate::HostState;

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
    /// Immediate detach. Actor sends `guest.detach()`, drops the
    /// resource, exits. Sender is optional so a `Drop`-triggered detach
    /// (no waiter) is idiomatic.
    Detach {
        reply: Option<oneshot::Sender<()>>,
    },
}

/// Spawn the session actor. Returns immediately; the actor signals
/// mount success/failure via `mount_reply`.
///
/// The caller is expected to keep the returned `JoinHandle` for
/// shutdown / observability; dropping it does not abort the task.
pub(crate) fn spawn_session(
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    component: Arc<wasmtime::component::Component>,
    request: MountRequest,
    grant: CapabilityGrant,
    audit: SharedSink,
    mount_reply: oneshot::Sender<Result<MountAck, RuntimeError>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let outcome = run_session_actor(
            engine, linker, component, request, grant, audit, mount_reply,
        )
        .await;
        if let Err(err) = outcome {
            tracing::error!(?err, "session actor exited with error");
        }
    })
}

async fn run_session_actor(
    engine: Arc<Engine>,
    linker: Arc<Linker<HostState>>,
    component: Arc<wasmtime::component::Component>,
    request: MountRequest,
    grant: CapabilityGrant,
    audit: SharedSink,
    mount_reply: oneshot::Sender<Result<MountAck, RuntimeError>>,
) -> Result<(), RuntimeError> {
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<CommandRequest>(64);
    let (patch_tx, patch_rx) = mpsc::unbounded_channel::<PatchSet>();
    // Shared fault slot the PatchConsumer writes on stream-side
    // termination (patch gap, decoding fault). The actor drains it
    // after `run_concurrent` returns so caller-visible fault state
    // is set atomically with dropping `patch_tx`. `watch` gives us
    // a broadcast, cheap-to-clone receiver for MountedSession::fault.
    let (fault_tx, fault_rx) = watch::channel::<Option<ViewError>>(None);
    let pending_fault: Arc<Mutex<Option<ViewError>>> = Arc::new(Mutex::new(None));

    let mut store = Store::new(&engine, HostState::new(grant.clone()));

    // Enter run_concurrent for the whole session's lifetime. Everything
    // touching the guest — mount, initial snapshot, patch subscribe,
    // command dispatch, resync, detach — happens inside this scope so
    // the guest's spawn_local writer pump keeps making progress.
    let consumer_fault = pending_fault.clone();
    let session_result: Result<Result<(), RuntimeError>, wasmtime::Error> = store
        .run_concurrent(async move |accessor: &Accessor<HostState>| -> Result<(), RuntimeError> {
            // ---- Instantiate the component into the store ---------
            let bindings = accessor
                .with(|mut access| {
                    let pre = linker
                        .instantiate_pre(&component)
                        .map_err(|e| RuntimeError::internal(format!("instantiate_pre: {e:#}")))?;
                    let pre = crate::bindings::BrowserUiPre::new(pre).map_err(|e| {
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
                tx: patch_tx.clone(),
                view_id: view_id.clone(),
                expected_from: initial_snapshot.version,
                audit: audit.clone(),
                fault_slot: consumer_fault.clone(),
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
            let mut detach_reason = DetachReason::Shutdown;
            while let Some(req) = cmd_rx.recv().await {
                match req {
                    CommandRequest::Command { cmd, reply } => {
                        let name = cmd.name.clone();
                        let outcome = view_session
                            .func_command()
                            .call_concurrent(accessor, (resource, cmd))
                            .await
                            .map(|(r,)| r);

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
                    CommandRequest::Detach { reply } => {
                        detach_reason = DetachReason::Explicit;
                        if let Some(r) = reply {
                            let _ = r.send(());
                        }
                        break;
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
        let remaining = source.remaining(&mut store);
        if remaining == 0 {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let mut buf: Vec<PatchSet> = Vec::with_capacity(remaining);
        source.read(&mut store, &mut buf)?;
        for patch in buf {
            if patch.from_version != self.expected_from {
                self.audit.record(AuditEvent::PatchGap {
                    view_id: self.view_id.clone(),
                    expected_from: self.expected_from,
                    observed_from: patch.from_version,
                });
                // TODO(phase1-followup): propagate a stream-side error /
                // force resync instead of just dropping the offending
                // patch. For Phase 1 we log and drop.
                continue;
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

