//! M2 fixture. `handle`:
//!   - payload `b"trap"` → panic (wasm32 panic=abort → `unreachable` trap),
//!     so the host classifies a `FailureClass::Trap` and the supervisor
//!     restarts the actor as a fresh incarnation (§8.4/§8.5).
//!   - anything else → echo the payload, proving the *restarted* incarnation
//!     serves normally (recovery from the persisted SpawnSpec).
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
        if msg.payload == b"trap" {
            panic!("faulty-actor: deliberate trap");
        }
        Ok(msg.payload)
    }
}

bindings::export!(Component with_types_in bindings);
