//! S13 #2 (increment 10 / Tier W) fixture: a turn-actor that SPINS FOREVER on
//! `b"spin"` — a CPU-bound loop with no `recv`/await, so nothing can interrupt
//! it cooperatively. In a shared context (Tier C) it wedges the thread; the only
//! way to stop it is to run it in its own Web Worker and `terminate()` the worker
//! (D4a — `terminate()` is the browser's only kill primitive). Echoes otherwise,
//! proving a healthy turn still round-trips through the worker.
#[allow(warnings)]
mod bindings;

use bindings::girder::actor::types::{ActorError, Message};
use bindings::Guest;

struct Component;

impl Guest for Component {
    fn init(_args: Vec<u8>) -> Result<(), ActorError> {
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        if msg.payload == b"spin" {
            loop {
                core::hint::spin_loop();
            }
        }
        Ok(msg.payload)
    }
}

bindings::export!(Component with_types_in bindings);
