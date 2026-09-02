//! Minimal `ONE_FOR_ONE` supervision (DESIGN.md §8). One supervisor task per
//! actor wraps the incarnation loop: on a fatal failure it re-instantiates
//! from the **persisted `SpawnSpec`** as a *new* incarnation (§8.5), rebinds
//! the name in the registry (old refs become stale, §5.3), emits monitor
//! events, and enforces a restart limit with exponential backoff (§8.3).

use crate::actor_loop::run_incarnation;
use crate::mailbox::{Mailbox, MailboxReceiver};
use crate::registry::{signal as ctl, CancelFlag, ControlSignal, Registry};
use crate::{ControlHandle, ControlSlot};
use girder_core::{
    ActorName, CapabilityMode, FailureClass, IncarnationId, MonitorEvent, SpawnSpec, Termination,
};
use girder_wasmtime::{
    ActorLimits, CapTable, ControlDecision, GirderEngine, IncResolver, RouteTx, RoutingCtx,
    SharedTvmHost,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use wasmtime::component::Component;

/// S12 #2b: mint a fresh incarnation + mailbox for `name`, (re)register it
/// (returning the new control signal), and emit `Restarted`. Shared by the
/// failure-restart path and the external-restart cycle (`request_restart`) of
/// every supervisor flavor. The caller owns backoff / restart-counting policy;
/// this is just the rebind mechanism.
pub(crate) fn rebind(
    registry: &Registry,
    next_incarnation: &AtomicU64,
    monitors: &broadcast::Sender<MonitorEvent>,
    name: &ActorName,
    old: IncarnationId,
    mailbox_capacity: usize,
) -> (IncarnationId, ControlSignal, CancelFlag, MailboxReceiver) {
    let new = crate::mint_incarnation(next_incarnation);
    let (mailbox, rx) = Mailbox::new(mailbox_capacity);
    let (sig, cancel) = registry.register(name.clone(), new, mailbox);
    let _ = monitors.send(MonitorEvent::Restarted {
        name: name.clone(),
        old,
        new,
    });
    (new, sig, cancel, rx)
}

/// S12 (spike S12 / D5): the restart-vs-escalate decision, shared by **every**
/// supervisor flavor (component, SIR, the tvm paths). With a control-actor set,
/// the wasm policy governs — the host still owns the restart count (passed in)
/// and the backoff; fail-safe, any control error escalates rather than
/// restart-looping blindly. Without one, the native restart limit governs (the
/// pre-S12 path, byte-for-byte).
pub(crate) async fn should_escalate(
    control: &Option<ControlHandle>,
    name: &ActorName,
    class: &FailureClass,
    restarts: u32,
    native_limit: u32,
) -> bool {
    match control {
        Some(ctrl) => match ctrl
            .lock()
            .await
            .on_child_exit(&name.0, class, restarts)
            .await
        {
            Ok(d) => d == ControlDecision::Escalate,
            Err(e) => {
                tracing::error!(actor = %name, "control-actor errored ({e}); escalating");
                true
            }
        },
        None => restarts > native_limit,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn supervise(
    engine: GirderEngine,
    component: Component,
    // Phase 6.5.e Session D (2026-09-02) — wasmos-native compiled
    // component, used by Turn / TurnWasi flavors after this
    // session's migration. Loop / Tvm still consume the wasmtime
    // `component` field above until Session E migrates them.
    compiled: wasmos_runtime_api::CompiledComponent,
    spec: SpawnSpec,
    registry: Arc<Registry>,
    next_incarnation: Arc<AtomicU64>,
    monitors: broadcast::Sender<MonitorEvent>,
    cap_mode: CapabilityMode,
    router_tx: RouteTx,
    cap_table: Arc<Mutex<CapTable>>,
    tvm: SharedTvmHost,
    // S12 (spike S12 / D5, #2e): the runtime's control-actor *slot*, read fresh
    // on each failure so `set_control_actor` hot-swaps the policy for a running
    // actor. `None` in the slot keeps the native restart limit.
    control: ControlSlot,
    // S12 #2a/#2b: the external-control signal for the current binding.
    // `Runtime::stop_actor` / `restart_actor` set it + close the mailbox; a
    // closed mailbox completes the incarnation, and this signal is what makes
    // that completion a terminal stop, a restart cycle, or a natural one.
    // Re-minted on each (re)bind.
    mut signal: ControlSignal,
    // Forceful-kill flag for the current binding (Runtime::kill_actor). Injected
    // into the actor's RoutingCtx so the epoch callback can trap a busy turn.
    // Re-minted on each (re)bind alongside `signal`.
    mut cancel: CancelFlag,
    mut incarnation: IncarnationId,
    mut inbox: MailboxReceiver,
) {
    let name = spec.name.clone();
    let limits = ActorLimits {
        max_memory_bytes: spec.budgets.max_linear_memory_bytes as usize,
        max_turn_slices: spec.budgets.max_turn_slices,
        max_tvm_outstanding_bytes: spec.budgets.max_tvm_outstanding_bytes,
    };
    // Stable across incarnations: name-pattern grants (MVP `call` path) and
    // the A2 name→incarnation resolver (spike S3) — built once, capturing the
    // registry; `delegate` needs the target's *live* incarnation.
    let grant_patterns: Vec<String> = spec
        .capability_grants
        .iter()
        .map(|g| g.kind.clone())
        .collect();
    let resolver: IncResolver = {
        let reg = registry.clone();
        Arc::new(move |n: &str| reg.current_ref(&ActorName::new(n)).map(|r| r.incarnation.0))
    };
    // §9 / A2: root caps are minted *per incarnation*, owned by that
    // incarnation, re-derived from the persisted `SpawnSpec` on every restart
    // (§8.5). A restarted actor regains its granted roots as fresh ids owned
    // by the new incarnation, while any handle tied to the dead incarnation
    // stops verifying — capabilities do not survive restart (§5.2/§8.5).
    let mint_roots = |inc: IncarnationId| -> Vec<u64> {
        if cap_mode != CapabilityMode::Managed {
            return Vec::new();
        }
        let mut t = cap_table.lock().unwrap();
        spec.capability_grants
            .iter()
            .filter_map(|g| {
                g.kind
                    .strip_prefix("call:")
                    .map(|tgt| t.mint_root(tgt, inc.0))
            })
            .collect()
    };
    let mut restarts: u32 = 0;

    loop {
        let routing = RoutingCtx {
            router: Some(router_tx.clone()),
            mode: Some(cap_mode),
            grants: grant_patterns.clone(),
            cap_table: Some(cap_table.clone()),
            my_caps: mint_roots(incarnation),
            resolver: Some(resolver.clone()),
            cancel: Some(cancel.clone()),
        };
        let term = run_incarnation(
            &engine,
            &component,
            &compiled,
            &name,
            incarnation,
            &spec.init_args,
            limits,
            routing,
            spec.exec_mode,
            tvm.clone(), // shared across incarnations + actors (the point)
            inbox,       // moved; the Failed arm rebinds a fresh receiver
        )
        .await;

        match term {
            Termination::Completed => {
                // S12 #2a/#2b: a closed mailbox completes the incarnation; the
                // control signal says whether that was an external stop
                // (terminal SupervisorKilled), an external restart (cycle), or a
                // natural completion.
                match signal.load(Ordering::SeqCst) {
                    ctl::STOP => {
                        let _ = monitors.send(MonitorEvent::Down {
                            name: name.clone(),
                            incarnation,
                            reason: Termination::Failed(FailureClass::SupervisorKilled),
                        });
                        registry.unregister(&name);
                        return;
                    }
                    ctl::RESTART => {
                        // Deliberate restart — not a fault: no backoff, no
                        // restart-limit charge.
                        let old = incarnation;
                        let (i, s, c, rx) = rebind(
                            &registry,
                            &next_incarnation,
                            &monitors,
                            &name,
                            old,
                            spec.budgets.mailbox_capacity as usize,
                        );
                        incarnation = i;
                        signal = s;
                        cancel = c;
                        inbox = rx;
                        tracing::info!(actor = %name, ?old, new = ?incarnation, "restart requested");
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
                // Forceful kill (Runtime::kill_actor): the trap was deliberate
                // (cancel flag + STOP signal), not a fault — terminate terminally
                // instead of restarting.
                if signal.load(Ordering::SeqCst) == ctl::STOP {
                    let _ = monitors.send(MonitorEvent::Down {
                        name: name.clone(),
                        incarnation,
                        reason: Termination::Failed(FailureClass::SupervisorKilled),
                    });
                    registry.unregister(&name);
                    return;
                }
                restarts += 1;
                // S12: the *decision* (restart vs escalate) may live in a wasm
                // control-actor; the host keeps the *mechanism* (the count,
                // below, drives backoff regardless). Read the slot fresh (#2e).
                let current = control.lock().unwrap().clone();
                if should_escalate(
                    &current,
                    &name,
                    &class,
                    restarts,
                    spec.budgets.restart_limit,
                )
                .await
                {
                    tracing::error!(actor = %name, restarts, "restart limit reached: {class}");
                    let _ = monitors.send(MonitorEvent::Down {
                        name: name.clone(),
                        incarnation,
                        reason: Termination::Failed(class),
                    });
                    registry.unregister(&name);
                    return;
                }

                // Exponential backoff, crash-loop guard (§8.3).
                let shift = restarts.min(8);
                tokio::time::sleep(Duration::from_millis(10 * (1u64 << shift))).await;

                // Fresh incarnation + fresh mailbox; in-flight request-lane
                // messages are lost (§8.5). Rebinding the name makes old refs
                // stale (§5.3).
                let old = incarnation;
                let (i, s, c, rx) = rebind(
                    &registry,
                    &next_incarnation,
                    &monitors,
                    &name,
                    old,
                    spec.budgets.mailbox_capacity as usize,
                );
                incarnation = i;
                signal = s;
                cancel = c;
                inbox = rx;
                tracing::info!(actor = %name, ?old, new = ?incarnation, restarts, "restarting ({class})");
            }
        }
    }
}
