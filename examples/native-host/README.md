# Native host example — @wasmos/native-primitives smoke

Minimal Node host that drives the six `wasmos:native-*` routers
from `@wasmos/native-primitives` directly, verifying each router's
WIT contract round-trips cleanly through the byte-frame codec.

This is the companion to Phase 4.3's `@wasmos/native-primitives`
JS seam package.  The Rust `wasi-native-*` components in
`components/wasi-native-*` link into the same WIT contract on the
compiled wasm side.  Together they form the Node-host sibling of
the browser-side arc.

See `docs/browser-wasi-wit-components-plan-2026-10-01.md` (in the
cognition repo) and `wit/native-primitives/README.md` for the
full arc.

## Run

```bash
cd wasmos/examples/native-host
npm install
node smoke.mjs
```

Expected output: one line per primitive, verifying the router
echoes expected shapes.
