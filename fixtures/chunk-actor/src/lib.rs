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

use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};
use bindings::girder::actor::host;

struct Component;

impl Guest for Component {
    fn init(_args: Vec<u8>) -> Result<(), ActorError> {
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        if msg.payload == b"spin" {
            loop {
                // Propagate rejection: past the deadline the runtime rejects
                // this yield to kill the turn (§7.4). Without this the guest
                // would keep spinning even after the runtime tries to kill
                // it, wedging the JS event loop in a tight wasm-JSPI-wasm
                // loop. `unwrap()` traps → `handle` rejects → the runtime's
                // `tierAKilled` path fires and the actor goes Down.
                host::call("@yield", "y", &[]).unwrap();
            }
        }
        let n: u32 = core::str::from_utf8(&msg.payload)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        for _ in 0..n {
            host::call("@yield", "y", &[]).unwrap();
        }
        Ok(b"done".to_vec())
    }
}

bindings::export!(Component with_types_in bindings);
