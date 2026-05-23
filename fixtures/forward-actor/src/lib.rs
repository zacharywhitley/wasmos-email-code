//! S13 #2 (increment 3) fixture: a turn-actor that forwards each inbound
//! message to a *target* actor via fire-and-forget `host.send`. The target name
//! is supplied at spawn through `init` args (the host owns addressing, §5.3 — a
//! guest never synthesizes an actor name, only relays one it was configured
//! with). Exercises the Tier-C scheduler: A's `send` must land in B's mailbox
//! and the scheduler must then run B's turn.
#[allow(warnings)]
mod bindings;

use std::sync::Mutex;

use bindings::girder::actor::host;
use bindings::girder::actor::types::{ActorError, Message};
use bindings::Guest;

/// The forward target, set once from `init` args (UTF-8 actor name).
static TARGET: Mutex<String> = Mutex::new(String::new());

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), ActorError> {
        if let Ok(name) = String::from_utf8(args) {
            *TARGET.lock().unwrap() = name;
        }
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        let target = TARGET.lock().unwrap().clone();
        if !target.is_empty() {
            // Non-blocking relay (§6.5): enqueue into the target's mailbox.
            let _ = host::send(&target, "forwarded", &msg.payload);
        }
        Ok(b"forwarded".to_vec())
    }
}

bindings::export!(Component with_types_in bindings);
