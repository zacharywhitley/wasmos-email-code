//! S6-B raw-tvm actor loop + supervision (spike S6 D2; DESIGN.md §13.3-style
//! core-module lane, §8). A trusted core-module actor on the tvm-wasm **raw
//! imports** fast path (module `tvm`, plain core-wasm calls, one host scratch
//! copy, i32 error codes — no component-model canonical ABI). Parallel to
//! `sir.rs`: host-owned per-actor region, SIR-style scalar request/reply,
//! ONE_FOR_ONE supervision.
//!
//! Request payload is 8 bytes `n_le_u64` (bytes to round-trip through the
//! region via the raw path); the reply is 8 bytes `checksum_le_u64`. A
//! negative guest sentinel (-1 alloc / -2 write / -3 read) is a graceful
//! `CalleeFailed`; a trap is fatal and classified (§8.4) for the supervisor.

use crate::mailbox::MailboxReceiver;
use crate::registry::{signal as ctl, ControlSignal, Registry};
use crate::supervisor::{rebind, should_escalate};
use crate::ControlSlot;
use girder_core::{ActorName, Budgets, CallError, IncarnationId, MonitorEvent, Termination};
use girder_wasmtime::{classify_wasmos_failure, ActorLimits, GirderEngine, RawTvmActorInstance};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;
use wasmos_runtime_api::CompiledModule;

#[allow(clippy::too_many_arguments)]
async fn run_raw_tvm_incarnation(
    engine: &GirderEngine,
    module: &CompiledModule,
    region_capacity: u32,
    name: &ActorName,
    incarnation: IncarnationId,
    limits: ActorLimits,
    inbox: &mut MailboxReceiver,
) -> Termination {
    let mut inst = match RawTvmActorInstance::spawn(
        engine,
        module,
        name,
        incarnation,
        limits,
        region_capacity,
    )
    .await
    {
        Ok(i) => i,
        Err(e) => {
            let class = classify_wasmos_failure(&e, false);
            tracing::error!(actor = %name, "raw-tvm spawn failed: {e:#}");
            return Termination::Failed(class);
        }
    };
    tracing::debug!(actor = %name, ?incarnation, "raw-tvm READY");

    while let Some(env) = inbox.recv().await {
        let p = &env.message.payload;
        if p.len() != 8 {
            if let Some(r) = env.reply {
                let _ = r.send(Err(CallError::CalleeFailed(
                    "raw-tvm expects an 8-byte (n) request".into(),
                )));
            }
            continue;
        }
        let n = u64::from_le_bytes(p[0..8].try_into().unwrap());

        match inst.handle(n).await {
            Ok(r) if r >= 0 => {
                if let Some(reply) = env.reply {
                    let _ = reply.send(Ok((r as u64).to_le_bytes().to_vec()));
                }
            }
            // Negative = a typed guest sentinel (region/alloc/write/read).
            // Graceful, not fatal: the per-actor substrate outlives nothing
            // here, but a restart cannot fix a bad request — surface it.
            Ok(r) => {
                if let Some(reply) = env.reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(format!(
                        "raw-tvm fault (sentinel {r}: -1 alloc, -2 write, -3 read)"
                    ))));
                }
            }
            Err(e) => {
                let class = classify_wasmos_failure(&e, inst.mem_tripped());
                if let Some(reply) = env.reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(format!("{class}"))));
                }
                tracing::warn!(actor = %name, ?incarnation, "raw-tvm fatal: {class}");
                return Termination::Failed(class);
            }
        }
    }
    Termination::Completed
}

/// `ONE_FOR_ONE` supervision for raw-tvm actors. Mirrors `supervise_sir`:
/// restart from the spawn inputs as a fresh incarnation, rebind the registry
/// name (old refs stale, §5.3), restart-limit + exponential backoff,
/// `Restarted`/`Down` monitors.
#[allow(clippy::too_many_arguments)]
pub async fn supervise_raw_tvm(
    engine: GirderEngine,
    module: CompiledModule,
    region_capacity: u32,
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
        let term = run_raw_tvm_incarnation(
            &engine,
            &module,
            region_capacity,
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
                        tracing::info!(actor = %name, ?old, new = ?incarnation, "raw-tvm restart requested");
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
                    tracing::error!(actor = %name, restarts, "raw-tvm restart limit reached: {class}");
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
                tracing::info!(actor = %name, ?old, new = ?incarnation, restarts, "raw-tvm restarting ({class})");
            }
        }
    }
}
