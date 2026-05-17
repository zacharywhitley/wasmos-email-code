//! M3 SIR actor loop (DESIGN.md §13.3). A trusted core-module compute actor
//! that reads the shared region in place. Minimal for M3: no restart /
//! classification (SIR actors are trusted compute; supervision-of-SIR is a
//! documented deferral). Reuses the generic mailbox/`call` path — the request
//! payload is 16 bytes `(offset_le_u64, count_le_u64)`, the reply 8 bytes
//! `result_le_u64`.

use crate::mailbox::MailboxReceiver;
use girder_core::{ActorName, CallError, IncarnationId};
use girder_wasmtime::{ActorLimits, GirderEngine, SharedRegion, SirActorInstance};
use wasmtime::Module;

pub async fn run_sir_incarnation(
    engine: GirderEngine,
    module: Module,
    region: SharedRegion,
    name: ActorName,
    incarnation: IncarnationId,
    limits: ActorLimits,
    mut inbox: MailboxReceiver,
) {
    let mut inst = match SirActorInstance::spawn(
        &engine,
        &module,
        &region,
        &name,
        incarnation,
        limits,
    )
    .await
    {
        Ok(i) => i,
        Err(e) => {
            tracing::error!(actor = %name, "SIR spawn failed: {e:#}");
            return;
        }
    };
    tracing::debug!(actor = %name, ?incarnation, "SIR READY");

    while let Some(env) = inbox.recv().await {
        let p = &env.message.payload;
        if p.len() != 16 {
            if let Some(r) = env.reply {
                let _ = r.send(Err(CallError::CalleeFailed(
                    "SIR expects a 16-byte (offset,count) request".into(),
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
                // M3 minimal: report and end the incarnation (no restart).
                if let Some(r) = env.reply {
                    let _ = r.send(Err(CallError::CalleeFailed(format!("{e:#}"))));
                }
                tracing::warn!(actor = %name, "SIR fatal: {e:#}");
                return;
            }
        }
    }
}
