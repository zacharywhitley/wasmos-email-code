# kv-store — "the app is a bucket name and an initial JSON"

Round 12 of the WasmOS pivot. The pitch:

> **The application is a bucket name plus (optionally) an initial JSON.
> No app code.**

Where the earlier rounds paired a shared server component with a
capability grant —

- round 10: `wasmos-app-static` + `--preopen ./www:/www`
  → the app is a directory
- round 11: `wasmos-app-proxy` + `--env WASMOS_PROXY_UPSTREAM=…` +
  `--allow-outbound …`
  → the app is an upstream URL

— round 12 pairs `wasmos-app-kv` with `--kv-bucket NAME[:INITIAL_JSON]`:

    wasmos http serve wasmos_app_kv.wasm \
        --listen 127.0.0.1:9300 \
        --env WASMOS_KV_BUCKET=default \
        --kv-bucket 'default:{"greeting":"hello"}'

The guest imports `wasi:keyvalue/store@0.2.0-draft`; the host provides
an in-memory multi-bucket implementation registered on the linker
alongside `wasi:http` and `wasi:filesystem`. Every request opens the
bucket named by `WASMOS_KV_BUCKET`, dispatches to the matched route,
and returns. Keys and values live in a shared `HashMap` for the
process lifetime — no persistence, no distribution, no TTL.

## Routes exposed by `wasmos-app-kv`

| method   | path            | behavior                                                   |
|----------|-----------------|------------------------------------------------------------|
| `GET`    | `/kv/{key}`     | 200 + `application/octet-stream` body, or 404              |
| `PUT`    | `/kv/{key}`     | writes request body verbatim; 204 No Content               |
| `DELETE` | `/kv/{key}`     | 204 on delete, 404 if the key wasn't present               |
| `GET`    | `/kv`           | 200 + `application/json` array of keys                     |

## Running the demo

    bash demos/kv-store/smoke.sh

The script builds the CLI + the guest component, boots a server on
`127.0.0.1:9300` with a seeded bucket, exercises every route, and
tears the server down on exit. On success it prints
`kv-store demo OK`.

## Trying it by hand

    # In one terminal — boot the server with a seeded bucket
    cargo build --release -p wasmos-cli
    cargo build --release -p wasmos-app-kv --target wasm32-wasip2
    ./target/release/wasmos http serve \
        ./target/wasm32-wasip2/release/wasmos_app_kv.wasm \
        --listen 127.0.0.1:9300 \
        --env WASMOS_KV_BUCKET=default \
        --kv-bucket 'default:{"greeting":"hello"}'

    # In another terminal
    curl http://127.0.0.1:9300/kv/greeting          # -> hello
    curl -X PUT --data 42 http://127.0.0.1:9300/kv/counter
    curl http://127.0.0.1:9300/kv/counter           # -> 42
    curl -X DELETE http://127.0.0.1:9300/kv/greeting
    curl http://127.0.0.1:9300/kv                   # -> ["counter"]

## Scope cuts

- **In-memory only.** Process restart drops every bucket. A persistent
  backend (redb, sqlite, redis, etcd) is a later-round concern.
- **No TTL, no atomics, no batch, no watch.** The `store` WIT is the
  only interface the host implements; `atomics`, `batch`, and
  `watcher` are deferred.
- **Single-process.** Two `wasmos http serve` instances see disjoint
  buckets. Distribution is out of scope.
- **No auth, no per-key ACLs.** Every request that reaches the guest
  can touch any key in the bucket named by `WASMOS_KV_BUCKET`. If you
  want per-tenant isolation, give each tenant its own `--kv-bucket
  <tenant-id>` and route requests accordingly.

## Where the code lives

- Host binding: `crates/cli/src/kv.rs` (multi-bucket in-memory store,
  from-scratch impl — see the module docstring for the "why not
  wasmtime-wasi-keyvalue" tradeoff).
- CLI flag: `--kv-bucket NAME[:INITIAL_JSON]` on both
  `wasmos http serve` and `wasmos http gateway`.
- WIT: `crates/cli/wit-keyvalue/` and `crates/app-kv/wit/`, vendored
  from `wasi:keyvalue@0.2.0-draft` (just the `store` interface).
- Guest: `crates/app-kv/src/main.rs`, ~200 lines of axum handlers
  atop wit-bindgen'd `wasi:keyvalue` calls.
