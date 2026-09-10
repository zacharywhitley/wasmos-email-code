# guest-demo-websocket-async

Sibling of [`guest-demo-fetch-async`](../guest-demo-fetch-async/). Rust
wasm-component that imports `browser:websocket-async@0.3.0` (from
[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit))
and exports a small `probe: func() -> u32`. Proof point that the
websocket wire adapter's shape (`@tegmentum/wasmos-host-js`'s
`makeWebsocketAsyncWireImpl`) lines up with what wit-bindgen 0.60 +
`wasm-tools component new` produce for a real cargo-built guest.

## Build

```sh
cd examples/guest-demo-websocket-async
cargo build --release --target wasm32-unknown-unknown
wasm-tools component new \
  target/wasm32-unknown-unknown/release/guest_demo_websocket_async.wasm \
  -o guest_demo_websocket_async.component.wasm
```

## What `probe()` does

Calls `connect` on `browser:websocket-async/websocket-async@0.3.0`
with a hardcoded `wss://` URL. Returns 42 on the ok arm (dropping
the returned `connection` resource in the same statement) or 0 on
the err arm. Either arm exercises the wire — the ok arm additionally
exercises `[resource-drop]connection`.
