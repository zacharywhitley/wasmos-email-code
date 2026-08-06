# wasmos-chronos-http-server

HTTP server counterpart to
[`wasmos-chronos-browser-delegate`](../wasmos-chronos-browser-delegate)'s
`WasiHttpBackend`. Serves the ADR-0015 §S7 wire format (defined in
`wasmos_chronos_browser_delegate::wire`) in front of any
`wasmos_chronos::store::ChronosStore` — swap in `InMemoryStore` for
tests, `SqliteStore` for single-node durability, or
`OpenRaftChronosStore` (from `wasmos-chronos-openraft-store`) for a
replicated cluster.

## Booting

```rust
use std::sync::Arc;
use wasmos_chronos::store::InMemoryStore;

let store = Arc::new(InMemoryStore::new());
let listener = tokio::net::TcpListener::bind("127.0.0.1:9871").await?;
wasmos_chronos_http_server::serve(store, listener).await?;
```

Or compose it with your own middleware / auth layer:

```rust
let router = wasmos_chronos_http_server::router(store)
    .layer(auth_middleware)
    .layer(request_id_middleware);
axum::serve(listener, router).await?;
```

## Wire spec

The wire types live entirely in
`wasmos-chronos-browser-delegate::wire` and are re-exported here as
`wasmos_chronos_http_server::wire`. That crate is the
single-source-of-truth — this crate is a pure server projection of
the same envelope. See
[the delegate crate's README](../wasmos-chronos-browser-delegate/README.md)
for the full spec (paths, JSON shapes, status-mapping table).

Summary:

| Path | Request | Response |
|---|---|---|
| `POST /create-job` | `wire::CreateJobRequest` | `wire::CreateJobResponse` |
| `POST /get-job` | `wire::GetJobRequest` | `wire::GetJobResponse` |
| `POST /list-jobs` | `wire::ListJobsRequest` | `wire::ListJobsResponse` |

`SchedulerError` in a failure body projects to the status from
`wire::status_for_error` — symmetric on both sides.

## Deferred

The delegate's `RemoteChronosBackend` trait defines `update-job`,
`pause-job`, `resume-job`, `delete-job`, and `cancel-execution` too,
but the wire types for those procedures aren't published in
`wasmos_chronos_browser_delegate::wire` yet. Requests to those
routes return `422 UnsupportedGuarantee` with a stable error body
until the delegate side ships their envelopes — extending the
handlers here is a one-line addition per procedure once that lands.

## Running the smoke

```
cargo test --manifest-path crates/wasmos-chronos-http-server/Cargo.toml
```

The smoke boots the server on a random loopback port with an
`InMemoryStore` backend and drives it via `reqwest` — no browser
dependency. Three sub-tests cover the golden path (create → get →
list), the duplicate-name failure (409 → `Conflict`), and the
deferred-procedure failure (422 → `UnsupportedGuarantee`).

## End-to-end smoke against the wasm-guest delegate

The reqwest-based smoke above only exercises the server side; the
full round-trip — a wasm-guest hitting `wasi:http/outgoing-handler`
under a real host, landing on this server — is covered by
[`tests/e2e-browser-delegate/`](../../tests/e2e-browser-delegate/).
That harness boots this server on a random loopback port with an
`InMemoryStore` backend, instantiates the browser-delegate guest
under `wasmtime` + `wasmtime-wasi-http`, and asserts on both the
guest's return value and the resulting store state. See its
README for the operator recipe.

## Isolation

Own `[workspace]` block plus a `Cargo.toml` `exclude` entry at the
repo root keep the axum + tokio + hyper compile out of
`cargo check --workspace`. Downstream embedders link this crate as
a normal path dep. Same isolation rationale as
`wasmos-chronos-admin-client` /
`wasmos-chronos-openraft-store` /
`wasmos-chronos-girder-dispatcher`.
