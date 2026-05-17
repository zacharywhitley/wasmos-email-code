//! M3 copy-baseline. The slice arrives *by value* in `payload` — wasmtime
//! copies it into this instance's linear memory on every call (the §6.4
//! boundary copy SIR eliminates). XOR-reduce the u64s and return 8 bytes.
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
        if msg.payload.len() % 8 != 0 {
            return Err(ActorError::InvalidMessage("payload not u64-aligned".into()));
        }
        let mut acc: u64 = 0;
        for chunk in msg.payload.chunks_exact(8) {
            acc ^= u64::from_le_bytes(chunk.try_into().unwrap());
        }
        Ok(acc.to_le_bytes().to_vec())
    }
}

bindings::export!(Component with_types_in bindings);
