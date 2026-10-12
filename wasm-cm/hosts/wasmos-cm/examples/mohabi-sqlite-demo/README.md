# Mohabi + WasmOS WIT integration demo

End-to-end proof that JavaScript running inside Mohabi's SpiderMonkey
engine can consume native WasmOS services through generated
`wit-js-bindgen` runtime-guest bindings, with no engine rebuild and
no service-specific JavaScript glue.

## Acceptance gates

| Gate | What it proves | Smoke |
|---|---|---|
| 1 | Generated .mjs loads unmodified in SpiderMonkey | `mohabi-smoke.mjs` |
| 2 | Mohabi connects to native driver through host boundary | `mohabi-smoke.mjs` |
| 3 | JS opens/creates/inserts/retrieves data | `mohabi-smoke.mjs` |
| 4 | Resource lifecycle crosses JS/WasmOS boundary cleanly | `mohabi-smoke.mjs` |
| 5 | Authorization denial — `ReadOnlySqlPolicy` denies mutation; follow-up SELECT confirms no mutation | `mohabi-gates-5-6-measure.mjs` |
| 6 | Per-instance isolation — handles minted in instance A cannot be used from instance B; A still intact after smuggle attempt | `mohabi-gates-5-6-measure.mjs` |
| 7 | A fresh WIT contract (`wasmos:greet`) requires only binding generation + Rust provider registration — same Mohabi engine, same base64 transport, same callback shape | `mohabi-gates-5-6-measure.mjs` |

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

# Final acceptance (gates 5-7 + base64 transport measurements).
cd ~/git/mohabi-wasm/browser-shim-host
node /path/to/wasm-cm/hosts/wasmos-cm/examples/mohabi-sqlite-demo/mohabi-gates-5-6-measure.mjs
```

Both smokes should print `GATE N: ✓` lines and exit 0.

## Baseline transport cost (base64 strings over stdio)

From a single 100-round-trip run of the `#open` free function:

```
Round-trips: 100
mean=0.3ms  p50=0ms  p95=1ms  p99=3ms
frame sizes: args=8 bytes, result=22 bytes
```

Measurement granularity is `Date.now()` (1 ms), so the sub-millisecond
mean falls below precision; adequate for the "transport is not the
bottleneck" check. Transport optimization is NOT part of this slice
— see "What this does NOT include" below.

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
| `mohabi-sqlite-bridge/src/main.rs` | Rust stdio JSON-RPC server exposing NativeDriver + SqliteService + GreetHost + `--readonly` policy flag |
| `mohabi-sqlite-demo/bridge-client.mjs` | Node-side driver proxy (spawns bridge, serializes calls, forwards CLI args) |
| `mohabi-sqlite-demo/plain-node-smoke.mjs` | Gates 1-4 via plain Node V8 |
| `mohabi-sqlite-demo/mohabi-smoke.mjs` | Gates 1-4 via Mohabi SpiderMonkey |
| `mohabi-sqlite-demo/mohabi-gates-5-6-measure.mjs` | Gates 5-7 via Mohabi SpiderMonkey + base64 transport RTT baseline |
| `mohabi-sqlite-demo/generated/sqlite.runtime-guest.mjs` | Byte-for-byte wit-js-bindgen output for the SQLite WIT |
| `mohabi-sqlite-demo/generated/greet.runtime-guest.mjs` | Byte-for-byte wit-js-bindgen output for the second-interface greet WIT (gate 7) |
| `mohabi-sqlite-demo/generated/greet-wit/greet.wit` | Minimal second WIT contract used for gate 7 |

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

If the greet WIT changes:

```sh
cd wasm-cm/hosts/wasmos-cm/examples/mohabi-sqlite-demo
cargo run -p wit-js-bindgen --release -- generated/greet-wit \
  --world greet --role runtime-guest --out generated
```
