//! S13 #2 (Tier A) fixture: a turn-actor that yields between chunks of work via
//! the reserved host target `@yield` (a `host.call` the runtime intercepts as a
//! reduction boundary, §5.4/§7.4). Unlike `spin-actor` (a CPU-bound no-yield
//! runaway that needs Tier W's `terminate()`), this actor yields, so the runtime
//! can interleave it (fairness) and kill it mid-turn (deadline) in a SHARED
//! context — the Tier-A capability. The yield calls are hand-written here; an
//! automatic binaryen pass inserting them at loop back-edges is the deferred
//! upgrade.
//!
//!   - `b"spin"` → yield forever (killable at a yield by the runtime deadline);
//!   - a decimal `N` → yield N times then reply `b"done"`.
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
        if msg.payload == b"spin" {
            loop {
                let _ = host::call("@yield", "y", &[]);
            }
        }
        let n: u32 = core::str::from_utf8(&msg.payload)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        for _ in 0..n {
            let _ = host::call("@yield", "y", &[]);
        }
        Ok(b"done".to_vec())
    }
}

bindings::export!(Component with_types_in bindings);
