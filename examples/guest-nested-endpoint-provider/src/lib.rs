//! Endpoint-provider guest for the compose-dynlink demo.
//!
//! Exports `handle: func(method: string, payload: list<u8>) -> list<u8>`
//! echoing back `<method>:<payload>` bytes. Zero imports.

#[allow(warnings)]
mod bindings;

struct Component;

impl bindings::Guest for Component {
    fn handle(method: String, payload: Vec<u8>) -> Vec<u8> {
        // Real byte-forwarding round-trip. Concat method + ':' + payload.
        let mut out = method.into_bytes();
        out.push(b':');
        out.extend_from_slice(&payload);
        out
    }
}

bindings::export!(Component with_types_in bindings);
