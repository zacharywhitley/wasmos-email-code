//! One actor incarnation (DESIGN.md §5.4). Returns a [`Termination`] so the
//! supervisor (§8) can decide on restart. Two flavors share this entry:
//! **turn** (host calls `handle` per message; a graceful guest `actor-error`
//! keeps the instance alive, a trap/deadline/resource error is fatal, S0 D8 /
//! §8.4) and **loop** (B1: the guest's `run()` drives its own `recv`/`reply`;
//! mailbox-close = graceful `Completed`).

use crate::mailbox::{Envelope, MailboxReceiver};
use girder_core::{ActorName, CallError, ExecMode, IncarnationId, Termination};
use girder_wasmtime::{
    classify_failure, wit_message, ActorLimits, GirderEngine, LoopActorInstance, LoopMsg,
    RoutingCtx, SharedTvmHost, TurnActorInstance, TurnOutcome, TvmTurnActorInstance,
};
use wasmtime::component::Component;

#[allow(clippy::too_many_arguments)]
pub async fn run_incarnation(
    engine: &GirderEngine,
    component: &Component,
    name: &ActorName,
    incarnation: IncarnationId,
    init_args: &[u8],
    limits: ActorLimits,
    routing: RoutingCtx,
    exec_mode: ExecMode,
    tvm: SharedTvmHost,
    inbox: MailboxReceiver,
) -> Termination {
    match exec_mode {
        ExecMode::Turn => {
            run_turn(
                engine,
                component,
                name,
                incarnation,
                init_args,
                limits,
                routing,
                false,
                inbox,
            )
            .await
        }
        ExecMode::TurnWasi => {
            run_turn(
                engine,
                component,
                name,
                incarnation,
                init_args,
                limits,
                routing,
                true,
                inbox,
            )
            .await
        }
        ExecMode::Loop => {
            run_loop(
                engine,
                component,
                name,
                incarnation,
                init_args,
                limits,
                routing,
                inbox,
            )
            .await
        }
        ExecMode::Tvm => {
            run_tvm(
                engine,
                component,
                name,
                incarnation,
                init_args,
                limits,
                routing,
                tvm,
                inbox,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_turn(
    engine: &GirderEngine,
    component: &Component,
    name: &ActorName,
    incarnation: IncarnationId,
    init_args: &[u8],
    limits: ActorLimits,
    routing: RoutingCtx,
    wasi: bool,
    mut inbox: MailboxReceiver,
) -> Termination {
    let mut instance = match TurnActorInstance::spawn(
        engine,
        component,
        name,
        incarnation,
        init_args,
        limits,
        routing,
        wasi,
    )
    .await
    {
        Ok(i) => i,
        Err(e) => {
            let class = classify_failure(&e, false);
            tracing::error!(actor = %name, "spawn/init failed: {e:#}");
            return Termination::Failed(class);
        }
    };
    tracing::debug!(actor = %name, ?incarnation, "READY");

    while let Some(env) = inbox.recv().await {
        let Envelope { message, reply } = env;
        let wit = wit_message(message); // moved, not deep-copied
        match instance.handle(wit).await {
            Ok(TurnOutcome::Reply(bytes)) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(bytes));
                }
            }
            Ok(TurnOutcome::ActorError(msg)) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(msg)));
                } else {
                    tracing::warn!(actor = %name, "actor-error (fire-and-forget): {msg}");
                }
            }
            Err(e) => {
                let class = classify_failure(&e, instance.mem_tripped());
                if let Some(reply) = reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(format!("{class}"))));
                }
                tracing::warn!(actor = %name, ?incarnation, "fatal: {class}");
                return Termination::Failed(class);
            }
        }
    }
    Termination::Completed // mailbox closed → no more work
}

/// T1 (spike S5): identical to [`run_turn`] but on the `tvm-actor` world,
/// with the runtime's shared tvm substrate injected. Same per-turn lifecycle,
/// reply correlation, and failure classification — the actor model is
/// unchanged; only the host import surface grew.
#[allow(clippy::too_many_arguments)]
async fn run_tvm(
    engine: &GirderEngine,
    component: &Component,
    name: &ActorName,
    incarnation: IncarnationId,
    init_args: &[u8],
    limits: ActorLimits,
    routing: RoutingCtx,
    tvm: SharedTvmHost,
    mut inbox: MailboxReceiver,
) -> Termination {
    let mut instance = match TvmTurnActorInstance::spawn(
        engine,
        component,
        name,
        incarnation,
        init_args,
        limits,
        routing,
        tvm,
    )
    .await
    {
        Ok(i) => i,
        Err(e) => {
            let class = classify_failure(&e, false);
            tracing::error!(actor = %name, "tvm spawn/init failed: {e:#}");
            return Termination::Failed(class);
        }
    };
    tracing::debug!(actor = %name, ?incarnation, "READY (tvm)");

    while let Some(env) = inbox.recv().await {
        let Envelope { message, reply } = env;
        let wit = wit_message(message); // moved, not deep-copied
        match instance.handle(wit).await {
            Ok(TurnOutcome::Reply(bytes)) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(bytes));
                }
            }
            Ok(TurnOutcome::ActorError(msg)) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(msg)));
                } else {
                    tracing::warn!(actor = %name, "actor-error (fire-and-forget): {msg}");
                }
            }
            Err(e) => {
                let class = classify_failure(&e, instance.mem_tripped());
                if let Some(reply) = reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(format!("{class}"))));
                }
                tracing::warn!(actor = %name, ?incarnation, "fatal: {class}");
                return Termination::Failed(class);
            }
        }
    }
    Termination::Completed
}

#[allow(clippy::too_many_arguments)]
async fn run_loop(
    engine: &GirderEngine,
    component: &Component,
    name: &ActorName,
    incarnation: IncarnationId,
    init_args: &[u8],
    limits: ActorLimits,
    routing: RoutingCtx,
    mut inbox: MailboxReceiver,
) -> Termination {
    // Bridge the real mailbox into the guest-facing loop inbox. The bridge
    // runs concurrently with `run()` under `select!`: when `run()` ends we
    // drop the bridge (stops, mailbox receiver dropped); when the bridge ends
    // (mailbox closed → shutdown/restart) we cancel `run()` — the graceful
    // loop-actor termination (`recv`'s `-> message` cannot signal "closed").
    let (loop_tx, loop_rx) = tokio::sync::mpsc::channel::<LoopMsg>(64);
    let mut inst = match LoopActorInstance::spawn(
        engine,
        component,
        name,
        incarnation,
        init_args,
        limits,
        routing,
        loop_rx,
    )
    .await
    {
        Ok(i) => i,
        Err(e) => {
            let class = classify_failure(&e, false);
            tracing::error!(actor = %name, "loop spawn/init failed: {e:#}");
            return Termination::Failed(class);
        }
    };
    tracing::debug!(actor = %name, ?incarnation, "LOOP READY");

    let bridge = async {
        while let Some(env) = inbox.recv().await {
            let Envelope { message, reply } = env;
            if loop_tx.send((message, reply)).await.is_err() {
                break;
            }
        }
    };
    tokio::pin!(bridge);

    tokio::select! {
        r = inst.run() => match r {
            Ok(()) => Termination::Completed,
            Err(e) => {
                let class = classify_failure(&e, inst.mem_tripped());
                tracing::warn!(actor = %name, ?incarnation, "loop fatal: {class}");
                Termination::Failed(class)
            }
        },
        _ = &mut bridge => Termination::Completed, // mailbox closed → graceful
    }
}
