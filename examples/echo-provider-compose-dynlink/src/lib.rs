//! Minimal compose:dynlink provider — exports compose:dynlink/endpoint
//! with the proper `result<list<u8>, sys:compose/types.error>` return.
//! Exercises the interface-subinstance lookup + value-channel
//! v-canonical round-trip end-to-end.

#![allow(unsafe_code)]

#[cfg(target_family = "wasm")]
mod component {

    #[allow(warnings)]
    mod bindings {
        include!("bindings.rs");
    }

    use bindings::exports::compose::dynlink::endpoint::Guest;
    use bindings::sys::compose::types::{Error, ErrorCode};

    struct Component;

    impl Guest for Component {
        fn handle(method: String, payload: Vec<u8>) -> Result<Vec<u8>, Error> {
            match method.as_str() {
                "echo" => Ok(payload),
                "upper" => Ok(payload
                    .into_iter()
                    .map(|b| if b.is_ascii_lowercase() { b - 32 } else { b })
                    .collect()),
                other => Err(Error {
                    code: ErrorCode::InvalidInput,
                    message: format!("echo-provider: unknown method {other:?}"),
                    context: None,
                }),
            }
        }
    }

    bindings::export!(Component with_types_in bindings);
} // mod component
