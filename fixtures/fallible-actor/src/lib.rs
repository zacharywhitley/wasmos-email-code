//! S13 #2 (increment 7) fixture: a turn-actor that returns a GRACEFUL
//! `actor-error` (the guest reporting a handled error) on `b"fail"`, and echoes
//! otherwise. Distinct from `faulty-actor`, which *traps* (panic -> unreachable).
//! Per §8.4 a returned Err is not incarnation-fatal: the supervisor must NOT
//! restart it — the actor is alive and replied with an error.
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
        if msg.payload == b"fail" {
            return Err(ActorError::Internal("deliberate graceful error".into()));
        }
        Ok(msg.payload)
    }
}

bindings::export!(Component with_types_in bindings);
