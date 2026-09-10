# guest-demo-fetch-async

Rust wasm-component that imports `browser:fetch-async@0.3.0` (from
[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit))
and exports a small `probe: func() -> u32`. Proof point that the
whole pipeline builds cleanly end-to-end:

- wit-bindgen 0.60 accepts the browser-wit resource-based reshape
- `wasm-tools component new` validates the resulting component
- The imports match what `wit-js-bindgen --world fetch-async-host
  --role implementer` expects on the host side
- `@tegmentum/wasmos-host-js`'s `makeFetchAsyncWireImpl` factory
  is the intended consumer glue

## Build

Bare cargo + `wasm-tools component new` — same pipeline as
`runtime/fixtures-p3/`, needed because cargo-component 0.21.1's
internal wit-bindgen 0.41 doesn't accept the browser-wit surface.

```sh
cd examples/guest-demo-fetch-async
cargo build --release --target wasm32-unknown-unknown
wasm-tools component new \
  target/wasm32-unknown-unknown/release/guest_demo_fetch_async.wasm \
  -o guest_demo_fetch_async.component.wasm
```

The componentized artifact `guest_demo_fetch_async.component.wasm`
lives beside this README as a checked-in fixture — inspect it with
`wasm-tools component wit`.

## What `probe()` does

Calls `send-open` on `browser:fetch-async/fetch-async@0.3.0` with a
hardcoded GET request, immediately drops the returned `in-flight`
resource, and returns 42. That's enough to exercise the whole import
surface — `send-open`, `[resource-drop]in-flight`, RequestHead
lowering — without needing to hold streams live across a host await
(which would need guest-side async scaffolding orthogonal to this
proof).

## Running through the wire adapter

The host-side loop closes via
[`@tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js)'s
`makeFetchAsyncWireImpl` composed into a wit-js-bindgen-emitted
`createImportBag`. See wasmos-host-js's README §Usage for the
wiring example. The full "instantiate this component in a JS host"
path needs a component-model runtime — wasmos-browser's
`bootRuntimeGuestFromUrl` scaffold is the intended runtime; the wire
adapter plugs into its import bag.
