//! M1 fixture: a CPU-bound `turn-actor`. `handle` reads an 8-byte LE `u64`
//! iteration count and runs a deterministic hash loop, returning the 8-byte
//! LE result. No host imports → the guest runs to completion on its fiber,
//! so N such actors on N workers execute in genuine parallel (DESIGN.md §3.1).
#[allow(warnings)]
mod bindings;

use bindings::girder::actor::types::{ActorError, Message};
use bindings::Guest;

struct Component;

/// Deterministic, pure CPU work — same input always yields the same output,
/// so a parallel map/reduce is verifiable against a serial reference.
fn work(n: u64) -> u64 {
    let mut acc: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i: u64 = 0;
    while i < n {
        acc = acc.wrapping_mul(0x1_0000_0001_b3).wrapping_add(i);
        acc ^= acc >> 33;
        i += 1;
    }
    acc
}

impl Guest for Component {
    fn init(_args: Vec<u8>) -> Result<(), ActorError> {
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        if msg.payload.len() != 8 {
            return Err(ActorError::InvalidMessage(
                "expected 8-byte LE u64 iteration count".into(),
            ));
        }
        let mut b = [0u8; 8];
        b.copy_from_slice(&msg.payload);
        Ok(work(u64::from_le_bytes(b)).to_le_bytes().to_vec())
    }
}

bindings::export!(Component with_types_in bindings);
