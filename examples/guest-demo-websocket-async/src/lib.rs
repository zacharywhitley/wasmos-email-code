//! Guest for `guest:demo-websocket-async` (see `wit/world.wit`).
//!
//! Build (bare cargo, no cargo-component):
//!
//! ```sh
//! cargo build --release --target wasm32-unknown-unknown \
//!     -p guest-demo-websocket-async
//! wasm-tools component new \
//!     target/wasm32-unknown-unknown/release/guest_demo_websocket_async.wasm \
//!     -o examples/guest-demo-websocket-async/guest_demo_websocket_async.component.wasm
//! ```

#![allow(missing_docs, unsafe_op_in_unsafe_fn, dead_code, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "websocket-async-guest",
        path: "wit",
        generate_all,
    });

    use browser::websocket_async::websocket_async::connect;

    struct Component;

    impl Guest for Component {
        /// Call `connect` on a hardcoded URL. On ok, drop the
        /// connection resource and return 42. On err, return 0.
        /// Either arm exercises the wire — the ok arm additionally
        /// exercises `[resource-drop]connection`.
        fn probe() -> u32 {
            let subprotocols: Vec<String> = vec![];
            let headers = vec![];
            match connect(&"wss://example.test/probe".to_string(), &subprotocols, &headers) {
                Ok(_conn) => 42,
                Err(_) => 0,
            }
        }
    }

    export!(Component);
}
