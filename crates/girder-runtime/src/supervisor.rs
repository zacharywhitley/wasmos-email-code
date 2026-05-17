//! Minimal `ONE_FOR_ONE` supervision (DESIGN.md §8). One supervisor task per
//! actor wraps the incarnation loop: on a fatal failure it re-instantiates
//! from the **persisted `SpawnSpec`** as a *new* incarnation (§8.5), rebinds
//! the name in the registry (old refs become stale, §5.3), emits monitor
//! events, and enforces a restart limit with exponential backoff (§8.3).

use crate::actor_loop::run_incarnation;
use crate::mailbox::{Mailbox, MailboxReceiver};
use crate::registry::Registry;
use girder_core::{ActorName, CapabilityMode, IncarnationId, MonitorEvent, SpawnSpec, Termination};
use girder_wasmtime::{
    ActorLimits, CapTable, GirderEngine, IncResolver, RouteTx, RoutingCtx, SharedTvmHost,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use wasmtime::component::Component;

#[allow(clippy::too_many_arguments)]
pub async fn supervise(
    engine: GirderEngine,
    component: Component,
    spec: SpawnSpec,
    registry: Arc<Registry>,
    next_incarnation: Arc<AtomicU64>,
    monitors: broadcast::Sender<MonitorEvent>,
    cap_mode: CapabilityMode,
    router_tx: RouteTx,
    cap_table: Arc<Mutex<CapTable>>,
    tvm: SharedTvmHost,
    mut incarnation: IncarnationId,
    mut inbox: MailboxReceiver,
) {
    let name = spec.name.clone();
    let limits = ActorLimits {
        max_memory_bytes: spec.budgets.max_linear_memory_bytes as usize,
        max_turn_slices: spec.budgets.max_turn_slices,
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
        };
        let term = run_incarnation(
            &engine,
            &component,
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
                let _ = monitors.send(MonitorEvent::Down {
                    name: name.clone(),
                    incarnation,
                    reason: Termination::Completed,
                });
                registry.unregister(&name);
                return;
            }
            Termination::Failed(class) => {
                restarts += 1;
                if restarts > spec.budgets.restart_limit {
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
                incarnation =
                    IncarnationId(next_incarnation.fetch_add(1, Ordering::Relaxed) as u128);
                let (mailbox, rx) = Mailbox::new(spec.budgets.mailbox_capacity as usize);
                registry.register(name.clone(), incarnation, mailbox);
                inbox = rx;
                tracing::info!(actor = %name, ?old, new = ?incarnation, restarts, "restarting ({class})");
                let _ = monitors.send(MonitorEvent::Restarted {
                    name: name.clone(),
                    old,
                    new: incarnation,
                });
            }
        }
    }
}
