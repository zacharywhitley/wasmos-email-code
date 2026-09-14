//! S13 #2 (increment 2) fixture: a turn-actor that *calls* `girder:actor/host`
//! — `self-ref`, `log`, and fire-and-forget `send` (the non-suspending imports;
//! `call`/`recv` suspend the fiber and need routing, deferred). Unlike
//! `echo-actor` (which imports only the type-only `girder:actor/types`), this
//! component imports `girder:actor/host`, so it proves the browser host plugin
//! is wired and that host calls round-trip (the value flows back from JS).
#[allow(warnings)]
mod bindings;

use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};
use bindings::girder::actor::host;
use bindings::girder::actor::types::LogLevel;

struct Component;

impl Guest for Component {
    fn init(_args: Vec<u8>) -> Result<(), ActorError> {
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        // Observability sink (§11): proves `log` reaches the host plugin.
        host::log(LogLevel::Info, "greet: handling a message");
        // Host-assigned identity (§5.2): proves `self-ref` returns host data.
        let me = host::self_ref();
        // Fire-and-forget (§6.5): proves `send` reaches the host plugin.
        let _ = host::send(&me.name, "noticed", &msg.payload);
        // Return bytes derived from the host-provided name, so the gate can
        // prove the host call round-tripped (not a guest-fabricated value).
        Ok(format!("hello from {}", me.name).into_bytes())
    }
}

bindings::export!(Component with_types_in bindings);
