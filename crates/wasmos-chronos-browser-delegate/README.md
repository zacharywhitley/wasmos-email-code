# wasmos-chronos-browser-delegate

Browser-flavour Chronos client that delegates every mutating scheduler
call to a remote WasmOS node satisfying durability requirements. Closes
the browser-delegation half of **ADR-0015 §Rollout S7**.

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

## Shape-baseline landing

**The real browser transport is not wired here.** `browser-wasi`'s
Phase 1 primitives (stdio + fs + crypto + fetch) do not yet expose a
message-channel primitive suitable for outbound RPC to a wasmos node.
See "Deliberate gaps" below for the follow-up plan.

What ships today:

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

## What's wired vs shape-baseline

| Op | Status |
|---|---|
| `create-job` | wired through the trait method (real forwarding) |
| `update-job`, `pause-job`, `resume-job`, `delete-job`, `cancel-execution` | trait default returns `SchedulerError::UnsupportedGuarantee` with a stable `browser-delegate: shape-baseline covers create-job only ...` message |

Trait defaults are additive: extending `RemoteChronosBackend` in a later
landing (real transport, real update/delete) does not break existing
impls. The follow-up landing overrides each default; the delegate
facade already forwards each one.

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
  with a `browser-delegate:` prefix. Retries are the caller's concern;
  this crate does not retry on their behalf.

## Wiring recipe

```rust,ignore
use std::sync::Arc;
use wasmos_chronos::store::InMemoryStore;
use wasmos_chronos_browser_delegate::{BrowserChronosDelegate, InProcessBackend};

// Substrate the "remote node" would use. In production this is a real
// WasmOS node reachable over the transport of your choice.
let remote_store = Arc::new(InMemoryStore::default());
let backend = Arc::new(InProcessBackend::new(remote_store));
let delegate = BrowserChronosDelegate::new(backend);

// From the browser: call the same scheduler surface as any Chronos
// caller. The delegate ships the request across the wire and returns
// whatever the remote node produced.
let job = delegate.create_job(spec, principal, now)?;
```

## Failure modes

| Symptom | Cause | Action |
|---|---|---|
| `SchedulerError::StorageError("browser-delegate: ...")` | Transport-level error (network, server crash, RPC timeout). Backend impl surfaces details. | Operator investigation of the transport layer; retry from caller if the transport is transient. |
| `SchedulerError::UnsupportedGuarantee("browser-delegate: shape-baseline covers create-job only; \`<op>\` is a follow-up landing ...")` | Caller invoked a method whose backend impl is still the trait default. | Wait for the follow-up landing that wires the missing op, or override the trait method in your embedder's backend impl. |
| `SchedulerError::Conflict(_)` / `NotFound(_)` / other | Passed through verbatim from the remote. | Same handling as native Chronos — the browser flavour does not translate. |

## Operator-greppable error codes

- `browser-delegate: backend rejected {op}: ...` — transport-side error
- `browser-delegate: shape-baseline covers create-job only ...` — not-yet-wired op

## Smoke test

`tests/browser_delegate_roundtrip.rs`:

- `create_job_round_trips_through_the_delegation_seam` — proves the
  call crosses the seam (via a call-counting backend), lands the
  correct row on the remote, and hands it back to the caller.
- `browser_delegate_result_equals_direct_remote_call` — a delegated
  create_job is indistinguishable from a direct one on the remote.
- `browser_delegate_surfaces_remote_error_verbatim` — remote-side
  `Conflict` surfaces as `Conflict` to the browser caller, not wrapped.
- `shape_baseline_ops_error_surface_is_stable` — the not-yet-wired ops
  error surface is pinned.

Run: `cd crates/wasmos-chronos-browser-delegate && cargo test`.

## Deliberate gaps (follow-ups)

- **Real transport.** `browser-wasi` needs a Phase 2 primitive suitable
  for outbound RPC — either a streaming `browser:fetch` body pair
  (request + response) or a purpose-built `browser:rpc`. Until then,
  the crate exposes the trait seam + mock; embedders with a bespoke
  transport can already impl `RemoteChronosBackend` today.
- **Shape-baseline op wiring.** `update-job`, `pause-job`,
  `resume-job`, `delete-job`, `cancel-execution`, `trigger-now`,
  `get-job`, `list-jobs`, `list-occurrences` are all trait defaults
  today. Real forwarding waits on the transport landing so the wire
  format decision is made once, not per-method.
- **Read-through cache.** A browser-side cache of `get-job` /
  `list-jobs` would trade freshness for latency. Documented as an
  intentional deferral; the delegate hands the tradeoff-shape to the
  operator explicitly rather than presuming.
- **`RemoteChronosBackend` async companion.** Real browser transports
  are async under the hood. A future landing may introduce
  `RemoteChronosBackendAsync` alongside the sync trait so embedders
  can pick the shape that fits their transport without a mandatory
  block-in-place bridge.
