//! Minimal compose:dynlink provider — exports bare top-level
//! `handle: func(...) -> result<list<u8>, string>`. Exercises
//! adapter-wasmtime's value-channel v-canonical encode via the
//! variant return.

#![allow(unsafe_code)]

#[cfg(target_family = "wasm")]
mod component {

#[allow(warnings)]
mod bindings {
    include!("bindings.rs");
}

struct Component;

impl bindings::Guest for Component {
    fn handle(method: String, payload: Vec<u8>) -> Result<Vec<u8>, String> {
        match method.as_str() {
            "echo" => Ok(payload),
            "upper" => Ok(payload
                .into_iter()
                .map(|b| if b.is_ascii_lowercase() { b - 32 } else { b })
                .collect()),
            other => Err(format!("echo-provider: unknown method {other:?}")),
        }
    }
}

bindings::export!(Component with_types_in bindings);

} // mod component
