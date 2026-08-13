//! B1 fixture: a long-running **loop** actor (§5.4). `run()` drives its own
//! receive/reply loop (the host suspends the fiber on `recv`). Echoes the
//! payload back to the request's correlation; panics on `b"trap"` so the
//! supervisor restart path can be exercised for loop actors too.
#[allow(warnings)]
mod bindings;

use bindings::exports::girder::actor::loop_lifecycle::{ActorError, Guest};
use bindings::girder::actor::host;

struct Component;

impl Guest for Component {
    fn init(_args: Vec<u8>) -> Result<(), ActorError> {
        Ok(())
    }

    fn run() -> Result<(), ActorError> {
        loop {
            let m = host::recv(); // host-async: suspends until a message
            if m.payload == b"trap" {
                panic!("loop-echo: deliberate trap");
            }
            if m.payload == b"spin" {
                // D2: a wedged tight loop with NO recv/reply. The host
                // liveness budget should trap this in bounded time
                // (`turn_slices` past `max_turn_slices`) →
                // `DeadlineExceeded`, supervised like any other fatal trap.
                // `black_box` prevents the optimizer from elision.
                loop {
                    std::hint::black_box(0u64);
                }
            }
            // Request/reply: answer the host-assigned correlation.
            // Fire-and-forget messages carry no correlation → nothing to do.
            if let Some(c) = m.correlation {
                let _ = host::reply(c, &m.payload);
            }
        }
    }
}

bindings::export!(Component with_types_in bindings);
