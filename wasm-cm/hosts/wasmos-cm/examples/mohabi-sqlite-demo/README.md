# Mohabi + WasmOS SQLite integration demo

End-to-end proof that JavaScript running inside Mohabi's SpiderMonkey
engine can consume the native WasmOS `SqliteService` through the
generated `wit-js-bindgen` runtime-guest bindings, with no engine
rebuild and no SQLite-specific JavaScript glue.

## Architecture

```
Application JavaScript (inlined into mohabi.run)
         |
   wit-js-bindgen runtime-guest bindings  (sqlite.runtime-guest.mjs)
         |
   Mohabi / SpiderMonkey  (createMohabi)
         |
   Generic host callback  (__sqlite_call_export via registry.registerAsync)
         |
   Base64 framed stdio transport  (bridge-client.mjs)
         |
   WasmOS native driver  (wasmcm_cmhost_wasmos::native_driver::NativeDriver)
         |
   AuthorizedHostCall  (runtime_api::policy)
         |
   Native SqliteService  (wasmos_sqlite::SqliteService)
```

The *same* driver proxy pattern works for:
- `plain-node-smoke.mjs` — baseline, no SpiderMonkey.
- `mohabi-smoke.mjs` — identical bindings running inside Mohabi.

Both use the identical generated `.mjs` + identical Rust bridge. The
only difference is which JavaScript engine evaluates the bindings.

## Running

Prerequisites: Rust toolchain + Node 20+ + Mohabi checked out at
`~/git/mohabi-wasm/browser-shim-host/` with `npm install` + built
engine-core.component.wasm.

```sh
# Build the bridge binary.
cd wasm-cm/hosts/wasmos-cm/examples/mohabi-sqlite-bridge
cargo build --release

# Plain-Node smoke (gates 1-4 via plain Node V8).
cd ../mohabi-sqlite-demo
node plain-node-smoke.mjs

# Mohabi SpiderMonkey smoke (gates 1-4 via Mohabi).
cd ~/git/mohabi-wasm/browser-shim-host
node /path/to/wasm-cm/hosts/wasmos-cm/examples/mohabi-sqlite-demo/mohabi-smoke.mjs
```

Both smokes should print `GATE N: ✓` lines and exit 0.

## What this does NOT include

- A production daemon — the Rust bridge is a stdio-driven test fixture.
- A general transport — base64 strings are the Phase-3 shape, pending
  measurement before deciding on binary callbacks.
- A WasmOS build-system integration — the smokes run as Node scripts;
  there is no `cargo test` entry yet (that would require spawning Node
  from Rust, which the base integration tests under
  `tests/native_driver_sqlite.rs` already cover at the Rust level).

## Files

| File | Purpose |
|---|---|
| `mohabi-sqlite-bridge/src/main.rs` | Rust stdio JSON-RPC server exposing NativeDriver + SqliteService |
| `mohabi-sqlite-demo/bridge-client.mjs` | Node-side driver proxy (spawns bridge, serializes calls) |
| `mohabi-sqlite-demo/plain-node-smoke.mjs` | Gates 1-4 via plain Node V8 |
| `mohabi-sqlite-demo/mohabi-smoke.mjs` | Gates 1-4 via Mohabi SpiderMonkey |
| `mohabi-sqlite-demo/generated/sqlite.runtime-guest.mjs` | Byte-for-byte wit-js-bindgen output; not modified |

## Regenerating the bindings

If the SQLite WIT changes:

```sh
cd wit-js-bindgen
# Set up a wit tree with the sqlite + data deps:
WD=/tmp/sqlite-wit; rm -rf $WD; mkdir -p $WD/deps/wasmos-data
cp ../wit/deps/wasmos-sqlite/sqlite.wit $WD/
cp ../wit/deps/wasmos-data/*.wit $WD/deps/wasmos-data/
cargo run --bin wit-js-bindgen -- $WD --world sqlite --role runtime-guest \
  --out ../wasm-cm/hosts/wasmos-cm/examples/mohabi-sqlite-demo/generated
```
