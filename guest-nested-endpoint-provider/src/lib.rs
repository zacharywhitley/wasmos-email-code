//! Minimal endpoint-provider guest for the compose-dynlink demo.
//!
//! Exports one top-level function: `run: func() -> list<u8>`, returning
//! the ASCII bytes of `"hello from nested provider"`. Zero imports.
//!
//! See wit/world.wit for why this is `run` rather than the more
//! natural `handle(string, list<u8>) -> list<u8>`.

#[allow(warnings)]
mod bindings;

struct Component;

impl bindings::Guest for Component {
    fn run() -> Vec<u8> {
        // Canned response bytes. The compose-dynlink demo guest checks
        // the length matches this string (26 bytes) as proof the
        // round-trip completed.
        b"hello from nested provider".to_vec()
    }
}

bindings::export!(Component with_types_in bindings);
