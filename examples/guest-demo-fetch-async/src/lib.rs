//! Guest for `guest:demo-fetch-async` (see `wit/world.wit`).
//!
//! Build (bare cargo, no cargo-component):
//!
//! ```sh
//! cargo build --release --target wasm32-unknown-unknown \
//!     -p guest-demo-fetch-async
//! wasm-tools component new \
//!     target/wasm32-unknown-unknown/release/guest_demo_fetch_async.wasm \
//!     -o examples/guest-demo-fetch-async/guest_demo_fetch_async.component.wasm
//! ```
//!
//! Native builds are gated out — the wit-bindgen macro emits
//! wasm-only externs, so `cargo build --workspace` on macOS/Linux
//! must skip the module entirely.

#![allow(missing_docs, unsafe_op_in_unsafe_fn, dead_code, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "fetch-async-guest",
        path: "wit",
        generate_all,
    });

    use browser::fetch_async::fetch_async::{
        send_open, Method, RequestHead,
    };

    struct Component;

    impl Guest for Component {
        /// Kick off a GET against a hardcoded URL, drop the in-flight
        /// immediately, and return a sentinel. The point isn't to
        /// consume the response — it's to prove the whole
        /// send-open → in-flight resource → resource-drop cycle
        /// crosses the wire cleanly under wit-bindgen 0.60 and the
        /// wit-js-bindgen impl side.
        fn probe() -> u32 {
            let req = RequestHead {
                method: Method::Get,
                url: "https://example.test/probe".to_string(),
                headers: vec![],
                timeout_ns: None,
            };
            let _in_flight = send_open(&req);
            // `_in_flight` drops here — that emits `[resource-drop]in-flight`
            // on the wire, closing the round-trip.
            42
        }

        /// Extended sibling — additionally invokes `.head()` on the
        /// in-flight and returns the response status if the head
        /// resolved, or 999 if `head()` returned none. Exercises the
        /// `[method]in-flight.head` wire path end-to-end.
        fn probe_head() -> u32 {
            let req = RequestHead {
                method: Method::Get,
                url: "https://example.test/probe-head".to_string(),
                headers: vec![],
                timeout_ns: None,
            };
            let in_flight = send_open(&req);
            match in_flight.head() {
                Some(head) => head.status as u32,
                None => 999,
            }
        }
    }

    export!(Component);
}
