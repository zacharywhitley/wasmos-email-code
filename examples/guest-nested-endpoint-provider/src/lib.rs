//! Endpoint-provider guest for the compose-dynlink demo.
//!
//! Exports `handle: func(method: string, payload: list<u8>) -> list<u8>`
//! echoing back `<method>:<payload>` bytes. Zero imports.

// Everything below only exists on the wasm target — the crate is a
// cdylib whose sole output is the wasm32 component. On native hosts
// (macOS / Linux workspace builds) `bindings.rs` doesn't exist because
// `cargo component build` isn't part of `cargo build --workspace`.
// Gating the whole surface produces an empty native cdylib. Mirrors
// the pattern in crates/adapter-{wasmtime,js,wamr}.
#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        // include! is relative to this source file (lib.rs), so it picks up
        // src/bindings.rs even though we're nested inside `mod component`.
        include!("bindings.rs");
    }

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
} // mod component
