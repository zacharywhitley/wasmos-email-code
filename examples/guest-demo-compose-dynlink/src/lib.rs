//! Portable dynamic-linker demo guest.
//!
//! Imports `compose:dynlink/linker` from the WCO contract, resolves a
//! nested provider by id (mapped to a bootstrap-artifact name by the
//! adapter beneath us), and invokes its `handle` export with a fixed
//! `("echo", b"hello")` payload.
//!
//! Zero wasmtime references in this component's type graph. Zero
//! tegmentum references either — the whole runtime-management layer
//! is hidden behind `compose:dynlink/linker`. That's the whole point:
//! this guest would work identically on any adapter that satisfies
//! `compose:dynlink/linker`, regardless of what runtime is underneath.

#[allow(warnings)]
mod bindings;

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
