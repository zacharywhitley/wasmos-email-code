# wasmos-chronos-browser-delegate

Browser-flavour Chronos client that delegates every mutating scheduler
call to a remote WasmOS node satisfying durability requirements. Closes
the browser-delegation half of **ADR-0015 §Rollout S7**, including the
real HTTP transport built on `wasi:http/outgoing-handler`.

## Why delegate

Chronos spec §16 pins at-least-once delivery and requires the store to
survive process restart. A Chronos instance running **inside a browser**
via `browser-wasi` Layer-2 cannot honour either on its own:

- `LocalStorage` / `IndexedDB` are per-origin and vanish on private-mode
  close or a device swap.
- There is no cluster to fence claims against.

Chronos spec §24 names four durability tiers (`ephemeral`,
`restart-durable`, `node-durable`, `cluster-durable`); only `ephemeral`
is safe to honour locally in a browser. For every other tier, the
browser flavour delegates to a remote node that DOES have the substrate
to satisfy the guarantee. This crate is the client-side seam.

## What ships

- `RemoteChronosBackend` — the client-side trait a browser embedder
  impls against whatever transport it has (WebSocket, HTTP fetch,
  postMessage, in-process channel). Semantic API matching Chronos
  scheduler surface (spec §28), one method per procedure.
- `BrowserChronosDelegate` — the facade Chronos-in-browser calls
  instead of hitting a local `ChronosStore`. Every mutation forwards
  to the backend.
- `InProcessBackend` — the smoke / dev mock, wrapping a real
  `wasmos_chronos::store::InMemoryStore`. Proves the delegation seam
  round-trips faithfully.
- `wire` — the JSON envelope schema (request + response types + HTTP
  status-code mapping) any remote-server implementation MUST honour.
  Pure serde types, no transport dep. Consumers writing the server
  side can pull this crate as a schema-only dep.
- `WasiHttpBackend` (feature `wasi-http`) — POSTs JSON envelopes over
  `wasi:http/outgoing-handler`. `browser-wasi` Phase 2 satisfies this
  interface via `browser:fetch/fetch@0.2.0`; a wasm-component built
  for `wasm32-wasip2` and linked against this crate runs in a browser
  verbatim.

## Feature flags

| Flag        | Default | Effect                                                                                                          |
| ----------- | ------- | --------------------------------------------------------------------------------------------------------------- |
| _(none)_    | on      | Ships the trait seam + facade + `InProcessBackend` + `wire`; no `wasi` bindings dep pulled.                     |
| `wasi-http` | off     | Adds the `wasi = "0.14"` dep and exposes `WasiHttpBackend`. Compiles on native (stub bindings); runs on WASI 0.2. |

Downstream browser embedders enable `wasi-http`; native host
embedders that only want the trait seam + mock keep the default.

## What's wired vs deferred

| Op                                                                       | Status                                                                                                            |
| ------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------- |
| `create-job`, `get-job`, `list-jobs`                                     | Real HTTP transport in `WasiHttpBackend`; wire envelope defined in `wire`.                                        |
| `update-job`, `pause-job`, `resume-job`, `delete-job`, `cancel-execution` | Trait defaults returning `SchedulerError::UnsupportedGuarantee` with the stable `browser-delegate: <op> not wired ...` message. |

Trait defaults are additive: extending `RemoteChronosBackend` in a
later landing (adding envelopes + HTTP methods for the mutating ops)
does not break existing impls. The delegate facade already forwards
each one.

## Wire format

`WasiHttpBackend` speaks JSON over HTTP. A remote WasmOS node that
wants to satisfy the browser-delegate contract MUST accept requests +
emit responses in the shape described here.

### Path convention

`POST <endpoint>/<procedure>`, `Content-Type: application/json`. The
endpoint is the base URL (`https://chronos.example.com/api/v1`);
`<procedure>` is the kebab-case procedure name (`create-job`,
`get-job`, `list-jobs`). Trailing slash on the endpoint is
idempotent — the client normalises to exactly one `/` between the two.

### Request bodies

Each request is the JSON serialisation of one of the following
`wasmos_chronos_browser_delegate::wire::*Request` structs. The shape
matches the trait method's argument tuple, one field per positional
argument.

| Procedure    | Request struct     | Fields                                                                                                     |
| ------------ | ------------------ | ---------------------------------------------------------------------------------------------------------- |
| `create-job` | `CreateJobRequest` | `spec: JobSpec`, `created_by: PrincipalRef`, `now: Datetime`                                               |
| `get-job`    | `GetJobRequest`    | `id: JobId`                                                                                                |
| `list-jobs`  | `ListJobsRequest`  | `namespace: Option<String>`, `state: Option<JobState>`, `page: Option<PageRequest>` (all omitted if `None`) |

### Response bodies (success, HTTP 2xx)

| Procedure    | Response struct     | Fields                                                              |
| ------------ | ------------------- | ------------------------------------------------------------------- |
| `create-job` | `CreateJobResponse` | `job: Job`                                                          |
| `get-job`    | `GetJobResponse`    | `job: Option<Job>` (null when the id is unknown)                    |
| `list-jobs`  | `ListJobsResponse`  | `jobs: Vec<JobSummary>`, `page: PageInfo`                           |

Wrapping the return in a struct (rather than serialising at the JSON
root) leaves headroom for the response to grow additional fields —
e.g. an `audit_id` reference in a later revision — without breaking
existing clients. Unknown fields are ignored on deserialise, so
forward-compat is symmetric: an old client can accept a new-server
response, and vice versa.

### Failure bodies (HTTP 4xx / 5xx)

The response body deserialises to `wasmos_chronos::types::SchedulerError`
directly — no envelope wrapper. Use the existing `SchedulerError`
serde derive on the server side:

```rust
let err = SchedulerError::Conflict("revision 3 != 4".into());
let body = serde_json::to_vec(&err)?;   // {"kind":"conflict","value":"revision 3 != 4"}
```

If the client cannot decode the body as a `SchedulerError`, it falls
back to `wire::error_from_status(status, body)` and surfaces a
`SchedulerError` variant projected from the HTTP status. See the
mapping table below.

### HTTP status → `SchedulerError` mapping

| Variant                                                                                          | Status |
| ------------------------------------------------------------------------------------------------ | ------ |
| `InvalidSchedule` / `InvalidTarget` / `InvalidPolicy`                                            | 400    |
| `Unauthorized` / `CapabilityRevoked`                                                             | 401    |
| `NotFound`                                                                                       | 404    |
| `Conflict`                                                                                       | 409    |
| `UnsupportedGuarantee` / `UnsupportedTarget` / `PlacementUnavailable` / `InterfaceHashMismatch`  | 422    |
| `StorageError` / `InternalError`                                                                 | 500    |

Both sides use the same table (`wire::status_for_error` for the
server, `wire::error_from_status` for the client fallback). Neither
side should invent a status outside this table.

### Body-size limits + timeouts

- Bodies are buffered end-to-end. `browser-wasi` Phase 2 caps at
  16 MiB — the client enforces the same cap on the response side to
  fail fast rather than exhaust browser memory.
- `wasi:http/request-options` timeouts are accepted-but-ignored under
  `browser:fetch` today (see `~/git/browser-wasi/README.md` §Phase 2
  notes). The client passes `None` for options — a caller wanting a
  cross-origin timeout must race the call against a
  `wasi:clocks/monotonic-clock.subscribe-duration` pollable in their
  own code today.

## Trait choice — why NOT impl `ChronosStore` directly

`ChronosStore` is a ~30-method persistence trait (jobs, occurrences,
executions, claims, retention). A browser flavour that stubbed all
thirty would be more scaffolding than substance. `RemoteChronosBackend`
mirrors the **caller-facing** scheduler surface (spec §28 / WIT
`interface scheduler`) — the surface a browser actually invokes.
`ChronosStore` is one layer down, at persistence; the browser delegate
lives one layer up, at the scheduler API.

When the real browser transport lands, wiring this crate into the
Chronos-in-browser dispatcher is a swap of the local Chronos handle
with a `BrowserChronosDelegate`-backed adaptor — not a 30-method
rewrite.

## Delegation posture

- **Mutations:** always delegated. The browser flavour never writes
  locally — durability requires crossing the wire.
- **Reads:** shape-baseline delegates all reads too. A read-through
  cache is a future landing; documented as a deliberate design intent
  so an operator investigating cache-freshness questions has the
  reasoning on record.
- **Transport failure:** surfaces as `SchedulerError::StorageError`
  with a `browser-delegate:` prefix carrying the underlying wasi
  error diagnostic. Retries are the caller's concern; this crate does
  not retry on their behalf.

## Wiring recipes

### In-process (tests, dev)

```rust,ignore
use std::sync::Arc;
use wasmos_chronos::store::InMemoryStore;
use wasmos_chronos_browser_delegate::{BrowserChronosDelegate, InProcessBackend};

let remote_store = Arc::new(InMemoryStore::default());
let backend = Arc::new(InProcessBackend::new(remote_store));
let delegate = BrowserChronosDelegate::new(backend);
let job = delegate.create_job(spec, principal, now)?;
```

### Real transport (browser / WASI 0.2 host)

```rust,ignore
use std::sync::Arc;
use wasmos_chronos_browser_delegate::{BrowserChronosDelegate, WasiHttpBackend};

let backend = Arc::new(WasiHttpBackend::new("https://chronos.example.com/api/v1"));
let delegate = BrowserChronosDelegate::new(backend);
let job = delegate.create_job(spec, principal, now)?;
```

Compile the containing crate for `wasm32-wasip2` with `--features
wasmos-chronos-browser-delegate/wasi-http` (or enable the feature on
your own crate's default set), then wrap the output as a component
and compose with `browser-wasi` via `wac plug`.

### Building the remote server

Server counterpart:
[`wasmos-chronos-http-server`](../wasmos-chronos-http-server/) —
axum-based, isolated-workspace, depends on this crate for the
`wire` types (single source of truth) so both sides stay in
lock-step. Backend is any `Arc<dyn ChronosStore>` (in-memory,
SQLite, OpenRaft-backed).

```rust
use std::sync::Arc;
use wasmos_chronos::store::InMemoryStore;

let store = Arc::new(InMemoryStore::new());
let listener = tokio::net::TcpListener::bind("0.0.0.0:9871").await?;
wasmos_chronos_http_server::serve(store, listener).await?;
```

See the [http-server crate's README](../wasmos-chronos-http-server/README.md)
for full wiring options (custom `axum::Router::layer` middleware,
routing composition, etc.).

If you'd rather roll your own HTTP handler against a different
framework (warp / hyper / cloudflare-worker), depend on this crate
without the `wasi-http` feature to pull in only the wire types +
`status_for_error`, and dispatch to your own `ChronosStore`.

## Browser smoke test

Three layers of smoke coverage, each proving a strictly larger
slice of the pipe:

1. **In-process seam** — `tests/browser_delegate_roundtrip.rs`
   drives the delegation seam + error-propagation contract using
   the `InProcessBackend`. No transport in the loop.
2. **Wasmtime wasi-http end-to-end** —
   [`tests/e2e-browser-delegate/`](../../tests/e2e-browser-delegate/)
   builds this crate's `WasiHttpBackend` as a wasm-guest,
   instantiates it under a real `wasi:http/outgoing-handler` host
   (wasmtime + `wasmtime-wasi-http`), and points it at a live
   `wasmos-chronos-http-server` on a random loopback port. Proves
   the wire path lights up through a real WASI 0.2 host — since
   both `wasmtime-wasi-http` and `browser:fetch` satisfy the same
   WIT contract, a green run covers the `browser-wasi` path
   modulo the backing transport.
3. **Real browser QA (deferred)** — a headless-Chrome / Playwright
   run against `browser-wasi` + a live `wasmos-chronos-http-server`
   is a separate QA follow-up. The wasmtime harness above already
   proves the wire round-trip is symmetric across the WIT
   boundary; the real-browser run is about `browser:fetch`'s own
   behaviour (CORS, private-mode quirks, service-worker
   interception), not the delegate's wire contract.

## Failure modes

| Symptom | Cause | Action |
|---|---|---|
| `SchedulerError::StorageError("browser-delegate: <op>: wasi:http/outgoing-handler error: ...")` | Transport-level error the wasi runtime raised (DNS, TLS, connection refused, timeout). | Operator investigation of the transport layer; retry from caller if transient. |
| `SchedulerError::StorageError("browser-delegate: <op>: decode success body: ...")` | Server returned HTTP 2xx with a body that does not match the `wire::*Response` shape. | Fix the server side. |
| `SchedulerError::InvalidPolicy("browser-delegate: <op>: endpoint ... is not a valid http(s):// URL")` | Backend constructed with a malformed URL. Constructor is infallible — the error only fires on the first RPC. | Fix the endpoint string. |
| `SchedulerError::UnsupportedGuarantee("browser-delegate: <op> not wired by this backend ...")` | Caller invoked a method whose backend impl is still the trait default. | Wait for the follow-up landing that wires the missing op, or override the trait method in your embedder's backend impl. |
| `SchedulerError::Conflict(_)` / `NotFound(_)` / other | Passed through verbatim from the remote's JSON error body. | Same handling as native Chronos — the browser flavour does not translate. |

## Operator-greppable error codes

- `browser-delegate: <op>: wasi:http/outgoing-handler error: ...` — transport-side error
- `browser-delegate: <op>: decode success body: ...` — server returned a 2xx with a bad envelope
- `browser-delegate: <op>: response exceeded 16777216-byte buffer cap` — response over the wasi buffer cap
- `browser-delegate: <op> not wired by this backend ...` — trait default (not-yet-wired op)
- `browser-delegate: remote returned HTTP <status>: <body>` — fallback when the server returns a non-2xx without a `SchedulerError`-shaped body

## Deliberate gaps (follow-ups)

- **Additional ops.** `update-job`, `pause-job`, `resume-job`,
  `delete-job`, `cancel-execution`, `trigger-now`, `list-occurrences`
  need wire envelopes + `WasiHttpBackend` overrides. Follows the
  same pattern this landing establishes; not blocked on a substrate.
- **`chronos-http-server` crate.** A native Rust HTTP server that
  terminates the wire format above and dispatches into
  `wasmos_chronos::procedures::ChronosProcedureProvider`. Would
  unlock an end-to-end smoke against the real HTTP path from a
  native integration test (and a real browser smoke against a live
  server).
- **Read-through cache.** A browser-side cache of `get-job` /
  `list-jobs` would trade freshness for latency. Documented as an
  intentional deferral; the delegate hands the tradeoff shape to the
  operator explicitly rather than presuming.
- **`RemoteChronosBackend` async companion.** Real browser transports
  are async under the hood. A future landing may introduce
  `RemoteChronosBackendAsync` alongside the sync trait so embedders
  can pick the shape that fits their transport without a mandatory
  block-in-place bridge.
- **Streaming bodies.** browser-wasi Phase 2.1 grows `stream<u8>`
  request/response bodies via `browser:fetch.request-body-stream`.
  When that lands, this backend can stop buffering + get lower
  round-trip latency for large job lists. Non-breaking swap.
- **WASI version alignment.** The `wasi` 0.14 crate imports
  `wasi:http/outgoing-handler@0.2.12`; browser-wasi vendors `@0.2.3`.
  Component-model composition tolerates minor-version drift on the
  0.2 line, but a `wac plug` on a mismatched pair may surface a
  version-conflict at composition time. If that fires, either bump
  browser-wasi's vendored WIT or pin the `wasi` dep to an earlier
  revision.
