//! M0 fixture: an echo `turn-actor` (wit/actor.wit). Validates that S0's WIT
//! is well-formed and that the host actor loop can round-trip a reply.
#[allow(warnings)]
mod bindings;

// wit/actor.wit rescope: exports moved from world-level `init`/`handle` into
// `interface turn` (see the comment on `interface turn` in wit/actor.wit for
// the wasm-cm runtime-guest driver). cargo-component regenerates the bindings
// path to match — pick up Guest from the interface-nested exports module.
use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};

struct Component;

impl Guest for Component {
    fn init(_args: Vec<u8>) -> Result<(), ActorError> {
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        // Echo the payload back. The host owns correlation and routes this as
        // the reply iff the inbound message carried one (S0 decision D2).
        Ok(msg.payload)
    }
}

bindings::export!(Component with_types_in bindings);
