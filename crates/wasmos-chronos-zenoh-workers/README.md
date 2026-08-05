# wasmos-chronos-zenoh-workers

Zenoh-based worker discovery + `wasmos-machine::MachineGraph`-driven
placement matching for Chronos. Closes ADR-0015 §Rollout S5 follow-up
**(b)** (Zenoh worker discovery) and **(c)** (`MachineGraph` feature
matching for placement).

## What this crate does

`wasmos-chronos` ships two trait seams for multi-node routing —
`ActorTargetDispatcher` and `ComponentTargetDispatcher` — that today
are only wired single-node in-process (the girder bridge in
`wasmos-chronos-girder-dispatcher` calls the runtime on the same
host). This crate carries the missing pieces:

- **Worker discovery.** Each worker publishes a `WorkerRegistration`
  on a well-known Zenoh key-expression; a Chronos node subscribes and
  maintains an in-memory index of live workers.
- **Placement matching.** Advertised worker features are compared
  against a `PlacementPolicy`'s `required_features` /
  `preferred_features` (plus label constraints and locality) to pick
  the best worker.

Chronos still owns capability-check, cancellation polling, retry
classification, audit emission, and metrics; this bridge only owns
"discover live workers and rank them against a policy".

## Zenoh key-expression convention

Workers publish at:

```
wasmos/chronos/workers/<node_id>
```

The registry subscribes to `wasmos/chronos/workers/*` (single-level
wildcard — `*`, not `**`). `<node_id>` is a caller-chosen unique
identifier; convention is a UUID or `hostname-<n>`. The payload is
JSON-encoded `WorkerRegistration`.

To force a worker off the registry, publish a Zenoh `Delete` sample
on the same key-expression — the subscriber path calls
`WorkerRegistry::remove` on `SampleKind::Delete`.

## `WorkerRegistration` schema

```json
{
  "node_id":  "worker-a",
  "features": ["core-wasm", "gc", "simd", "wit:wasi:cli/environment"],
  "labels":   { "zone": "us-east-1", "gpu-vendor": "nvidia" },
  "endpoints":["girder://worker-a:5555"],
  "sequence": 42
}
```

- `features` — set of advertised feature strings. Populate via
  `WorkerRegistration::from_machine_graph(...)` to derive from a local
  `wasmos_machine::MachineGraph`; the helper adds
  `MachineGraph::features_present` under their `WasmFeature::Display`
  form (`"gc"`, `"native-component-model"`, etc.), plus
  `host_features` verbatim, plus `native_interfaces` under a
  `wit:<interface>` prefix.
- `labels` — free-form kebab-case-keyed strings the policy's
  `required_labels` / `preferred_labels` compare against.
- `endpoints` — transport locators for the inner dispatcher. The
  registry never dials these; the dispatcher wrapper hands them to
  whichever backend an embedder has wired.
- `sequence` — a monotonically-increasing counter the worker bumps on
  each republish. The registry rejects incoming registrations with a
  strictly-lower sequence than the currently-stored one so a delayed
  stale sample cannot clobber a fresh advertisement.

## Feature-matching / ranking algorithm

`WorkerRegistry::select(&policy)` applies, in order:

1. **Locality filter.** `LocalOnly` restricts to workers whose
   `node_id == local_node_id`; `RemoteOnly` excludes it; `PreferLocal`
   and `Any` accept all.
2. **Hard filter.** Every string in `required_features` must appear in
   the worker's `features` set; every `required_labels` KV must
   key-value-match the worker's `labels` map.
3. **Score.** Sum:
   - `+1` per matched `preferred_features`
   - `+weight` per matched `preferred_labels`
   - `+1` on `PreferLocal` when the worker is local
4. **Order.** Sort descending by score, break ties by ascending
   `node_id`. `select` returns the top pick (or `None`).

When `select` returns `None`, the dispatcher wrappers emit a stable
`ExecutionError`:

- Domain: `chronos.actor` (or `chronos.component`)
- Code: `no-eligible-worker`
- `retryable`: `true` iff `policy.fallback == PlacementFallback::Wait`
  (a matching worker may arrive); `false` for `Fail` and `Delegate`.

Operator-greppable constants live in the crate root:
`CHRONOS_ACTOR_DOMAIN`, `CHRONOS_COMPONENT_DOMAIN`,
`CODE_NO_ELIGIBLE_WORKER`.

## Wiring recipe

### Worker side

```rust,ignore
use std::sync::Arc;
use std::time::Duration;
use wasmos_chronos_zenoh_workers::{publish_worker, WorkerRegistration};
use wasmos_machine::MachineGraph;
use zenoh::Config;

let session = Arc::new(zenoh::open(Config::default()).await?);
let graph: MachineGraph = /* built by your bootstrap */;
let mut reg = WorkerRegistration::from_machine_graph(
    "worker-a",
    &graph,
    vec!["girder://worker-a:5555".into()],
).with_label("zone", "us-east-1");

// Publish on a timer so a crashed worker's registration expires
// eventually (Zenoh doesn't ship TTLs; you own the freshness
// contract).
loop {
    reg.bump_sequence();
    publish_worker(&session, &reg).await?;
    tokio::time::sleep(Duration::from_secs(15)).await;
}
```

### Chronos-side

Wrap an existing `ActorTargetDispatcher` (or
`ComponentTargetDispatcher`) with the registry-aware wrapper and pass
it into `InstallOptions`:

```rust,ignore
use std::sync::Arc;
use wasmos_chronos::install::{install_all, InstallOptions};
use wasmos_chronos::types::PlacementPolicy;
use wasmos_chronos_girder_dispatcher::girder_actor_dispatcher;
use wasmos_chronos_zenoh_workers::{
    ZenohRoutingActorDispatcher, ZenohWorkerRegistry,
};
use zenoh::Config;

let session = Arc::new(zenoh::open(Config::default()).await?);
let zenoh_registry = ZenohWorkerRegistry::from_session(
    session, Some("chronos-node-1".into())
).await?;

let inner = girder_actor_dispatcher(runtime.clone());
let wrapped: Arc<dyn wasmos_chronos::dispatcher::ActorTargetDispatcher> =
    Arc::new(ZenohRoutingActorDispatcher::new(
        zenoh_registry.registry(),
        inner,
        // Fallback policy applied only when a job carries no
        // placement preferences of its own (i.e. its
        // `job.placement` equals `PlacementPolicy::default()`).
        // Otherwise the per-invocation `job.placement` wins.
        PlacementPolicy::default(),
    ));

let handles = install_all(
    store,
    clock,
    procedure_dispatcher,
    InstallOptions {
        actor_dispatcher: Some(wrapped),
        ..InstallOptions::default()
    },
);
```

Late-swap is symmetric via `handles.set_actor_dispatcher(...)`.

## Per-invocation vs. construction-time `PlacementPolicy`

`ActorTargetDispatcher::dispatch` / `ComponentTargetDispatcher::dispatch`
now carry a `policy: &PlacementPolicy` argument (ADR-0015 §S5
follow-up). Chronos threads `job.placement` through it on every call.
The wrapper prefers this per-invocation policy over the
construction-time `default_policy`; the default only kicks in when the
per-invocation policy equals `PlacementPolicy::default()` — the
"no preferences" sentinel Chronos passes for jobs that don't specify
placement of their own. That lets an operator wire a deployment-wide
default without preventing per-job overrides.

Call shape at the dispatch site (what the outer Chronos dispatcher
does today for you):

```rust,ignore
wrapped.dispatch(&actor_target, &invocation_context, &job.placement)?;
```

## Why an isolated workspace

Same rationale as
[`wasmos-chronos-girder-dispatcher`](../wasmos-chronos-girder-dispatcher/):
Zenoh's compile is heavy (upstream 1.9.0 pulls tokio, quinn, futures,
socket2, and the full `zenoh-transport` stack). Letting the top-level
`members = ["crates/*"]` glob pick this crate up would drag those
into every `cargo check --workspace` for anyone who never touches
worker discovery.

The `[workspace]` block in this crate's `Cargo.toml` plus the
matching `exclude` in the top-level `Cargo.toml` keep the two builds
independent. Downstream embedders link this crate as a normal path or
git dep.

Explicitly **not** a dep of `wasmos-chronos` itself. This crate is
opt-in: only embedders that want Zenoh-driven worker discovery pull
it, and they wire it in via the same late-swap slot API
`wasmos-chronos-girder-dispatcher` uses.

## Zenoh sibling-repo dep

The `zenoh` dep is a path dep into
`../../../zenoh-wasm/upstream/zenoh/zenoh/` — the same submodule the
`~/git/zenoh-wasm/crates/zenoh-wasm-m4a-demo/` binary consumes.
Feature set is `default-features = false, features = ["link-memory"]`,
mirroring m4a-demo's choice: smallest feature set that keeps
`zenoh::open` working through the `transport_external` path without
pulling the full TCP/TLS/QUIC transport stack. Deployments that need
network transports (real inter-node discovery) enable the
corresponding zenoh features in the embedder's Cargo.toml.

## Test recipe

Two suites, both self-contained (no external `zenohd` required):

- `tests/discovery.rs` — three sub-tests that open a peer-mode Zenoh
  session with scouting disabled, publish + subscribe on the same
  session (Zenoh delivers samples locally without a router), and
  exercise the registry's ranking + locality-filter path.
- `tests/dispatch.rs` — three sub-tests for the routing wrapper's
  per-invocation `PlacementPolicy` contract: per-invocation policy
  overrides the construction-time default, the `PlacementPolicy::default()`
  sentinel falls back to the default, and error path reports the
  effective policy. Pure logic — no Zenoh session, no async runtime.

```sh
cargo test --manifest-path crates/wasmos-chronos-zenoh-workers/Cargo.toml
```
