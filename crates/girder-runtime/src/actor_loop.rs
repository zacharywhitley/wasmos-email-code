//! The per-actor host loop (DESIGN.md §5.4), turn-based + component flavor for
//! M0. One Tokio task per actor; messages are processed strictly
//! sequentially (one turn at a time). Loop/SIR flavors and epoch preemption
//! join this same loop in M2/M3.

use crate::mailbox::MailboxReceiver;
use girder_core::{ActorName, CallError, IncarnationId};
use girder_wasmtime::{wit_message, GirderEngine, TurnActorInstance};
use wasmtime::component::Component;

pub async fn run_turn_actor(
    engine: GirderEngine,
    component: Component,
    name: ActorName,
    incarnation: IncarnationId,
    init_args: Vec<u8>,
    mut inbox: MailboxReceiver,
) {
    let mut instance = match TurnActorInstance::spawn(
        &engine,
        &component,
        &name,
        incarnation,
        &init_args,
    )
    .await
    {
        Ok(i) => i,
        Err(e) => {
            tracing::error!(actor = %name, "spawn/init failed: {e:#}");
            eprintln!("girder: actor '{name}' spawn/init failed: {e:#}");
            return;
        }
    };
    tracing::debug!(actor = %name, "READY");

    while let Some(env) = inbox.recv().await {
        let wit = wit_message(&env.message);
        let result = instance.handle(wit).await;
        if let Some(reply) = env.reply {
            // S0 D2: host owns correlation; route the return as the reply.
            let _ = reply.send(result.map_err(|e| CallError::CalleeFailed(format!("{e:#}"))));
        } else if let Err(e) = result {
            tracing::warn!(actor = %name, "fire-and-forget handle failed: {e:#}");
        }
    }
    tracing::debug!(actor = %name, "TERMINATED (mailbox closed)");
}
