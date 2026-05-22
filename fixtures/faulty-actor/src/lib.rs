//! M2 fixture. `handle`:
//!   - payload `b"trap"` → panic (wasm32 panic=abort → `unreachable` trap),
//!     so the host classifies a `FailureClass::Trap` and the supervisor
//!     restarts the actor as a fresh incarnation (§8.4/§8.5).
//!   - payload `b"oom"` → allocate far past the actor's linear-memory budget,
//!     so the host's `ResourceLimiter` denies the grow and classifies a
//!     `FailureClass::ResourceExhausted` (a *distinct* class from a trap —
//!     S12 uses it to exercise a class-aware control policy).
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
        if msg.payload == b"oom" {
            // Grow well past any sane per-actor budget. The host's
            // ResourceLimiter denies the grow → alloc fails → abort, and the
            // host classifies ResourceExhausted (mem_tripped), distinct from a
            // trap. The spawn budget in the test guarantees denial.
            let mut big: Vec<u8> = Vec::new();
            big.resize(64 * 1024 * 1024, 0xab);
            std::hint::black_box(big.len());
            panic!("faulty-actor: oom path did not trip the memory budget");
        }
        Ok(msg.payload)
    }
}

bindings::export!(Component with_types_in bindings);
