//! M4 fixture. `handle`: the payload is a target actor name; the guest does
//! a host `call(target, "ping", b"ping")` and reports the outcome. The host
//! enforces §9 capabilities *before* routing (Managed) or not at all
//! (Unmanaged) — the guest source is identical either way (S2 MVP form).
#[allow(warnings)]
mod bindings;

use bindings::girder::actor::host;
use bindings::girder::actor::types::{ActorError, Message};
use bindings::Guest;

struct Component;

impl Guest for Component {
    fn init(_args: Vec<u8>) -> Result<(), ActorError> {
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        let target = String::from_utf8(msg.payload)
            .map_err(|_| ActorError::InvalidMessage("target must be UTF-8".into()))?;
        match host::call(&target, "ping", b"ping") {
            Ok(reply) => Ok([b"OK:".as_slice(), &reply].concat()),
            Err(e) => Ok(format!("ERR:{e:?}").into_bytes()),
        }
    }
}

bindings::export!(Component with_types_in bindings);
