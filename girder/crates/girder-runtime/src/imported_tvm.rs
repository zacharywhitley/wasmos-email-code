//! S6-C imported-memory actor loop + supervision (spike S6 D2; engine-config
//! experiment resolved). A trusted core-module actor whose only memory is a
//! tvm `ImportedRegion` the host fills; the guest XOR-reduces it **in place**
//! (true zero-copy into its address space — no host call, no canonical ABI),
//! like SIR but tvm-managed. Per-actor by nature (a `Memory` is store-bound;
//! cross-actor sharing is SIR's `SharedMemory`). Parallel to `sir.rs`:
//! host-owned per-actor region, SIR S1 scalar request/reply, ONE_FOR_ONE
//! supervision.
//!
//! Request payload is 16 bytes `(offset_le_u64, count_le_u64)`, the reply
//! 8 bytes `result_le_u64` (identical to SIR).

use crate::mailbox::MailboxReceiver;
use crate::registry::{signal as ctl, ControlSignal, Registry};
use crate::supervisor::{rebind, should_escalate};
use crate::ControlSlot;
use girder_core::{ActorName, Budgets, CallError, IncarnationId, MonitorEvent, Termination};
use girder_wasmtime::{
    classify_wasmos_failure, ActorLimits, GirderEngine, ImportedTvmActorInstance,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;
use wasmos_runtime_api::CompiledModule;

async fn run_imported_tvm_incarnation(
    engine: &GirderEngine,
    module: &CompiledModule,
    dataset: &[u8],
    name: &ActorName,
    incarnation: IncarnationId,
    limits: ActorLimits,
    inbox: &mut MailboxReceiver,
) -> Termination {
    let mut inst =
        match ImportedTvmActorInstance::spawn(engine, module, name, incarnation, limits, dataset)
            .await
        {
            Ok(i) => i,
            Err(e) => {
                let class = classify_wasmos_failure(&e, false);
                tracing::error!(actor = %name, "imported-tvm spawn failed: {e:#}");
                return Termination::Failed(class);
            }
        };
    tracing::debug!(actor = %name, ?incarnation, "imported-tvm READY");

    while let Some(env) = inbox.recv().await {
        let p = &env.message.payload;
        if p.len() != 16 {
            if let Some(r) = env.reply {
                let _ = r.send(Err(CallError::CalleeFailed(
                    "imported-tvm expects a 16-byte (offset,count) request".into(),
                )));
            }
            continue;
        }
        let off = u64::from_le_bytes(p[0..8].try_into().unwrap());
        let cnt = u64::from_le_bytes(p[8..16].try_into().unwrap());

        match inst.handle(off, cnt).await {
            Ok(v) => {
                if let Some(r) = env.reply {
                    let _ = r.send(Ok(v.to_le_bytes().to_vec()));
                }
            }
            Err(e) => {
                let class = classify_wasmos_failure(&e, inst.mem_tripped());
                if let Some(r) = env.reply {
                    let _ = r.send(Err(CallError::CalleeFailed(format!("{class}"))));
                }
                tracing::warn!(actor = %name, ?incarnation, "imported-tvm fatal: {class}");
                return Termination::Failed(class);
            }
        }
    }
    Termination::Completed
}

/// `ONE_FOR_ONE` supervision for imported-tvm actors. Mirrors `supervise_sir`:
/// restart from the spawn inputs (the dataset is re-filled on each fresh
/// incarnation), rebind the registry name (old refs stale, §5.3),
/// restart-limit + exponential backoff, `Restarted`/`Down` monitors.
#[allow(clippy::too_many_arguments)]
pub async fn supervise_imported_tvm(
    engine: GirderEngine,
    module: CompiledModule,
    dataset: Arc<Vec<u8>>,
    name: ActorName,
    budgets: Budgets,
    registry: Arc<Registry>,
    next_incarnation: Arc<AtomicU64>,
    monitors: broadcast::Sender<MonitorEvent>,
    control: ControlSlot,
    mut signal: ControlSignal,
    mut incarnation: IncarnationId,
    mut inbox: MailboxReceiver,
) {
    let limits = ActorLimits {
        max_memory_bytes: budgets.max_linear_memory_bytes as usize,
        max_turn_slices: budgets.max_turn_slices,
        max_tvm_outstanding_bytes: budgets.max_tvm_outstanding_bytes,
    };
    let mut restarts: u32 = 0;
    loop {
        let term = run_imported_tvm_incarnation(
            &engine,
            &module,
            &dataset,
            &name,
            incarnation,
            limits,
            &mut inbox,
        )
        .await;
        match term {
            Termination::Completed => {
                // S12 #2a/#2b: a closed mailbox completes the incarnation; the
                // control signal says stop (terminal), restart (cycle), or a
                // natural completion.
                match signal.load(Ordering::SeqCst) {
                    ctl::STOP => {
                        let _ = monitors.send(MonitorEvent::Down {
                            name: name.clone(),
                            incarnation,
                            reason: Termination::Failed(
                                girder_core::FailureClass::SupervisorKilled,
                            ),
                        });
                        registry.unregister(&name);
                        return;
                    }
                    ctl::RESTART => {
                        let old = incarnation;
                        let (i, s, _cancel, rx) = rebind(
                            &registry,
                            &next_incarnation,
                            &monitors,
                            &name,
                            old,
                            budgets.mailbox_capacity as usize,
                        );
                        incarnation = i;
                        signal = s;
                        inbox = rx;
                        tracing::info!(actor = %name, ?old, new = ?incarnation, "imported-tvm restart requested");
                    }
                    _ => {
                        let _ = monitors.send(MonitorEvent::Down {
                            name: name.clone(),
                            incarnation,
                            reason: Termination::Completed,
                        });
                        registry.unregister(&name);
                        return;
                    }
                }
            }
            Termination::Failed(class) => {
                restarts += 1;
                let current = control.lock().unwrap().clone();
                if should_escalate(&current, &name, &class, restarts, budgets.restart_limit).await {
                    tracing::error!(actor = %name, restarts, "imported-tvm restart limit reached: {class}");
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
                let (i, s, _cancel, rx) = rebind(
                    &registry,
                    &next_incarnation,
                    &monitors,
                    &name,
                    old,
                    budgets.mailbox_capacity as usize,
                );
                incarnation = i;
                signal = s;
                inbox = rx;
                tracing::info!(actor = %name, ?old, new = ?incarnation, restarts, "imported-tvm restarting ({class})");
            }
        }
    }
}
