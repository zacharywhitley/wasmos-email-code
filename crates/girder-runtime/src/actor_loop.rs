//! One actor incarnation's turn loop (DESIGN.md §5.4). Returns a
//! [`Termination`] so the supervisor (§8) can decide on restart. A graceful
//! guest `actor-error` keeps the instance alive (reported to the caller); a
//! trap/deadline/resource error is fatal and ends the incarnation (S0 D8,
//! §8.4).

use crate::mailbox::MailboxReceiver;
use girder_core::{ActorName, CallError, IncarnationId, Termination};
use girder_wasmtime::{
    classify_failure, wit_message, ActorLimits, GirderEngine, TurnActorInstance, TurnOutcome,
};
use wasmtime::component::Component;

pub async fn run_incarnation(
    engine: &GirderEngine,
    component: &Component,
    name: &ActorName,
    incarnation: IncarnationId,
    init_args: &[u8],
    limits: ActorLimits,
    inbox: &mut MailboxReceiver,
) -> Termination {
    let mut instance =
        match TurnActorInstance::spawn(engine, component, name, incarnation, init_args, limits)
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
        let wit = wit_message(&env.message);
        match instance.handle(wit).await {
            Ok(TurnOutcome::Reply(bytes)) => {
                if let Some(reply) = env.reply {
                    let _ = reply.send(Ok(bytes));
                }
            }
            Ok(TurnOutcome::ActorError(msg)) => {
                // Instance is alive; report to the caller and keep serving.
                if let Some(reply) = env.reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(msg)));
                } else {
                    tracing::warn!(actor = %name, "actor-error (fire-and-forget): {msg}");
                }
            }
            Err(e) => {
                // Fatal: the Wasm instance is dead. Classify and terminate the
                // incarnation; the supervisor decides whether to restart.
                let class = classify_failure(&e, instance.mem_tripped());
                if let Some(reply) = env.reply {
                    let _ = reply.send(Err(CallError::CalleeFailed(format!("{class}"))));
                }
                tracing::warn!(actor = %name, ?incarnation, "fatal: {class}");
                return Termination::Failed(class);
            }
        }
    }
    Termination::Completed // mailbox closed → no more work
}
