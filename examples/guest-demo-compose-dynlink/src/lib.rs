//! Portable dynamic-linker demo guest.
//!
//! Imports `compose:dynlink/linker` from the WCO contract, resolves a
//! nested provider by id (mapped to a bootstrap-artifact name by the
//! adapter beneath us), and invokes its `handle` export with a fixed
//! `("echo", b"hello")` payload.
//!
//! Zero wasmtime references in this component's type graph. Zero
//! wasmos references either — the whole runtime-management layer
//! is hidden behind `compose:dynlink/linker`. That's the whole point:
//! this guest would work identically on any adapter that satisfies
//! `compose:dynlink/linker`, regardless of what runtime is underneath.

// Workspace [lints] deny `unsafe_code`; wit-bindgen's expansion in
// bindings.rs contains `unsafe extern` blocks. Match how every other
// cdylib in this workspace (adapter-{wasmtime,js,wamr},
// compose-dynlink-adapter) opts in.
#![allow(unsafe_code)]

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

    use bindings::compose::dynlink::linker;

    struct Component;

    impl bindings::Guest for Component {
        fn run() -> i32 {
            // Resolve by id — the adapter treats this as a bootstrap
            // artifact name in MVP. Real registry lookup would happen
            // in production trust-verified deployments.
            let instance = match linker::resolve_by_id(&"nested".to_string()) {
                Ok(i) => i,
                Err(_) => return -1,
            };

            // Send a message. compose:dynlink/endpoint contract:
            // `handle(method, payload) -> result<list<u8>, error>`. Bytes
            // are opaque to the linker — they're an application concern.
            let response = instance.invoke(&"echo".to_string(), b"hello");
            match response {
                Ok(bytes) => bytes.len() as i32,
                Err(_) => -2,
            }
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
