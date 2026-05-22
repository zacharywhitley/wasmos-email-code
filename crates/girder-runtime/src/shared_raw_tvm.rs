//! S6-B cross-actor: raw fast path on the **shared** substrate (upstream
//! `add_raw_shared`, tvm-wasm b75e5dd). Unlike `raw_tvm.rs` (per-actor
//! `TvmHost`), every actor here projects to the runtime's one
//! `SharedTvmHost`, so a region one raw actor writes is readable by another
//! — the raw analogue of the component shared path. Parallel to `raw_tvm.rs`:
//! ONE_FOR_ONE supervision, two message types.
//!
//! Requests (both 16 bytes):
//!  * `"write"`: `(region_id_le_u64, n_le_u64)` ⇒ 8-byte `packed_handle`.
//!  * `"read"`: `(packed_handle_le_u64, n_le_u64)` ⇒ 8-byte `checksum`.
//!
//! A negative guest sentinel (-1 alloc, -2 write, -3 read) is a graceful
//! `CalleeFailed`; a trap is fatal and classified (§8.4).

use crate::mailbox::{Mailbox, MailboxReceiver};
use crate::registry::Registry;
use crate::supervisor::should_escalate;
use crate::ControlHandle;
use girder_core::{ActorName, Budgets, CallError, IncarnationId, MonitorEvent, Termination};
use girder_wasmtime::{
    classify_failure, ActorLimits, GirderEngine, SharedRawTvmActorInstance, SharedTvmHost,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;
use wasmtime::Module;

#[allow(clippy::too_many_arguments)]
async fn run_shared_raw_tvm_incarnation(
    engine: &GirderEngine,
    module: &Module,
    tvm: SharedTvmHost,
    name: &ActorName,
    incarnation: IncarnationId,
    limits: ActorLimits,
    inbox: &mut MailboxReceiver,
) -> Termination {
    let mut inst = match SharedRawTvmActorInstance::spawn(
        engine,
        module,
        name,
        incarnation,
        limits,
        tvm,
    )
    .await
    {
        Ok(i) => i,
        Err(e) => {
            let class = classify_failure(&e, false);
            tracing::error!(actor = %name, "shared-raw-tvm spawn failed: {e:#}");
            return Termination::Failed(class);
        }
    };
    tracing::debug!(actor = %name, ?incarnation, "shared-raw-tvm READY");

    while let Some(env) = inbox.recv().await {
        let p = &env.message.payload;
        if p.len() != 16 {
            if let Some(r) = env.reply {
                let _ = r.send(Err(CallError::CalleeFailed(
                    "shared-raw-tvm expects a 16-byte request".into(),
                )));
            }
            continue;
        }
        let a = u64::from_le_bytes(p[0..8].try_into().unwrap());
        let n = u64::from_le_bytes(p[8..16].try_into().unwrap());

        let res = match env.message.message_type.as_str() {
            "write" => inst.write(a as u16, n).await,
            "read" => inst.read(a as i64, n).await,
            other => {
                if let Some(r) = env.reply {
                    let _ = r.send(Err(CallError::CalleeFailed(format!(
                        "shared-raw-tvm: unknown message-type {other:?} (write|read)"
                    ))));
                }
                continue;
            }
        };

        match res {
            Ok(v) if v >= 0 => {
                if let Some(reply) = env.reply {
                    let _ = reply.send(Ok((v as u64).to_le_bytes().to_vec()));
                }
            }
            Ok(v) => {
                if let Some(reply) = env.reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(format!(
                        "shared-raw-tvm fault (sentinel {v}: -1 alloc, -2 write, -3 read)"
                    ))));
                }
            }
            Err(e) => {
                let class = classify_failure(&e, inst.mem_tripped());
                if let Some(reply) = env.reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(format!("{class}"))));
                }
                tracing::warn!(actor = %name, ?incarnation, "shared-raw-tvm fatal: {class}");
                return Termination::Failed(class);
            }
        }
    }
    Termination::Completed
}

/// `ONE_FOR_ONE` supervision for shared-raw-tvm actors. Mirrors
/// `supervise_raw_tvm`; the runtime's `SharedTvmHost` is threaded in so the
/// region directory is shared across all such actors (and is re-projected on
/// each restart — handles outlive the incarnation, like the component path).
#[allow(clippy::too_many_arguments)]
pub async fn supervise_shared_raw_tvm(
    engine: GirderEngine,
    module: Module,
    tvm: SharedTvmHost,
    name: ActorName,
    budgets: Budgets,
    registry: Arc<Registry>,
    next_incarnation: Arc<AtomicU64>,
    monitors: broadcast::Sender<MonitorEvent>,
    control: Option<ControlHandle>,
    mut stop: Arc<AtomicBool>,
    mut incarnation: IncarnationId,
    mut inbox: MailboxReceiver,
) {
    let limits = ActorLimits {
        max_memory_bytes: budgets.max_linear_memory_bytes as usize,
        max_turn_slices: budgets.max_turn_slices,
    };
    let mut restarts: u32 = 0;
    loop {
        let term = run_shared_raw_tvm_incarnation(
            &engine,
            &module,
            tvm.clone(),
            &name,
            incarnation,
            limits,
            &mut inbox,
        )
        .await;
        match term {
            Termination::Completed => {
                // S12 #2a: a closed mailbox completes the incarnation; the stop
                // flag marks an external `stop_actor` as `SupervisorKilled`.
                let reason = if stop.load(Ordering::SeqCst) {
                    Termination::Failed(girder_core::FailureClass::SupervisorKilled)
                } else {
                    Termination::Completed
                };
                let _ = monitors.send(MonitorEvent::Down {
                    name: name.clone(),
                    incarnation,
                    reason,
                });
                registry.unregister(&name);
                return;
            }
            Termination::Failed(class) => {
                restarts += 1;
                if should_escalate(&control, &name, &class, restarts, budgets.restart_limit).await {
                    tracing::error!(actor = %name, restarts, "shared-raw-tvm restart limit reached: {class}");
                    let _ = monitors.send(MonitorEvent::Down {
                        name: name.clone(),
                        incarnation,
                        reason: Termination::Failed(class),
                    });
                    registry.unregister(&name);
                    return;
                }
                let shift = restarts.min(8);
                tokio::time::sleep(Duration::from_millis(10 * (1u64 << shift))).await;
                let old = incarnation;
                incarnation =
                    IncarnationId(next_incarnation.fetch_add(1, Ordering::Relaxed) as u128);
                let (mailbox, rx) = Mailbox::new(budgets.mailbox_capacity as usize);
                stop = registry.register(name.clone(), incarnation, mailbox);
                inbox = rx;
                tracing::info!(actor = %name, ?old, new = ?incarnation, restarts, "shared-raw-tvm restarting ({class})");
                let _ = monitors.send(MonitorEvent::Restarted {
                    name: name.clone(),
                    old,
                    new: incarnation,
                });
            }
        }
    }
}
