# Chronos actor + component target dispatch

Status: partial-S5 landed. This doc describes the trait seam Chronos
exposes so an embedder can attach an actor runtime (e.g. girder) and a
component runtime (e.g. wasmos's component-manager) to the Chronos
dispatcher without patching Chronos itself.

Covers ADR-0015 §Rollout S5 first slice. Zenoh worker discovery and
`wasmos-machine::MachineGraph` placement matching remain follow-ups.

## Why a trait seam and not a direct wire

`wasmos-girder-provider` is documented (its own `src/lib.rs:1-45`) as a
**capability catalogue**, not an actor runtime — the crate publishes
`Provider` metadata rows (`execution.actors`,
`execution.supervision-tree`, `execution.mailbox`,
`execution.epoch-preemption`) for the resolver's rank pass. It spawns
no actors, instantiates no Wasmtime engine, and carries no Tokio
runtime by design (pinning Wasmtime 45.x into a `no_std` crate would
be a layering violation of the same kind `wasmos-security` avoids for
citadel / fortunecookie).

ADR-0015 §Rejected alternatives already ruled out an "All-Girder
dispatch or dedicated Zenoh protocol from day one" — "Girder runtime
is catalogue-only, Zenoh is absent from the workspace entirely.
Committing to either transport before its substrate exists is
speculative." The seam-first landing preserves that discipline:
Chronos commits to the shape (`ActorTargetDispatcher` + late-swap
slot) without committing to a substrate.

The consequence: Chronos accepts `actor` + `component` targets at
`create-job` today (same as pre-S5), and at dispatch time delegates
to the trait seam instead of hard-failing with `unsupported-target`.
Absent an installed backend, the default null dispatcher returns a
stable `<domain>-runtime-unavailable` `ExecutionError` — operator
grep contract, non-retryable, populated `details[]` for triage.

## The trait

```rust
// crates/wasmos-chronos/src/dispatcher.rs
pub trait ActorTargetDispatcher: Send + Sync {
    fn dispatch(
        &self,
        target: &ActorTarget,
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ExecutionError>;
}

pub trait ComponentTargetDispatcher: Send + Sync {
    fn dispatch(
        &self,
        target: &ComponentTarget,
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ExecutionError>;
}
```

Return type is `Result<ProcedureResult, ExecutionError>` (not
`ProcedureError` like `ProcedureDispatcher`) because the impl owns
runtime-specific failure classification — girder's `CallError`
variants (`Timeout`, `Rejected`, `Overloaded`, `Killed`, …) map
directly onto `ExecutionError`'s `retryable` + `domain` + `code` axes
without a shared vocabulary crate.

Chronos wraps every dispatch — service, actor, or component — with
the same retry / audit / capability-check / cancellation accounting.
The trait's contract is just "reach the runtime and return a reply".

## Chronos-side ownership

**Chronos owns:**

- Capability check (`CapabilityChecker`) before every dispatch.
- Cancellation flag polling (pre- and post-invoke) via
  `ChronosCancellationRegistry`.
- Retry classification via `RetryPolicy`.
- Audit emission (`wasmos.chronos.execution.blocked` on deny).
- Metrics bumps (`DenialCounter`).
- Occurrence + Execution state transitions.

**The dispatcher backend owns:**

- Reaching the runtime (transport, framing, correlation).
- Runtime-specific failure classification (setting `retryable`,
  `retry_after`, `domain`, `code` on the returned `ExecutionError`).
- Runtime-specific timeout enforcement (see below).

## Timeout enforcement

The service-target path in `Dispatcher::invoke_target` wraps the sync
`ProcedureDispatcher::dispatch` call in `tokio::task::block_in_place`
+ `spawn_blocking` + `tokio::time::timeout` so
`job.policies.timeout.execution_timeout` bounds the wall-clock
runtime. This machinery is service-specific — it exists because
`ProcedureDispatcher::dispatch` is sync-only inside a Tokio world.

The actor + component paths do NOT wrap the dispatch in the same
machinery. Rationale:

- The null defaults return immediately.
- A real girder-backed impl already has async internals (girder's
  `Actor::call` returns a `Future`) and knows how to bound them
  natively via `Actor::call_with_timeout` or the mailbox's reply lane
  timeout. Threading Chronos's timeout through the backend's own
  timeout is the honest wiring.
- Component-target impls similarly own their timeout story (wasmtime's
  epoch interruption for the component-manager path).

**Follow-up.** When the first real actor/component backend lands,
document the exact "how Chronos's `execution_timeout` translates to
the backend's timeout" contract. Options: (a) pass the timeout to the
trait via an extended signature; (b) let the backend read it from
`context` if we plumb a `deadline_at` field through
`InvocationContext`; (c) leave it as backend policy and document the
implication. Option (b) generalizes best but requires an
`InvocationContext` change that is out of scope for this landing.

## Installation

Three installation shapes, matching the existing
`ProcedureDispatcherSlot` convention:

**1. Backend available at Chronos boot** — supply via
`InstallOptions::actor_dispatcher`:

```rust
use wasmos_chronos::{install_all, InstallOptions};

let handles = install_all(
    store,
    clock,
    procedure_dispatcher,
    InstallOptions {
        actor_dispatcher: Some(Arc::new(MyGirderBackedDispatcher::new(cfg))),
        ..InstallOptions::default()
    },
);
```

**2. Backend attaches after Chronos boot** — late-swap via
`ChronosHandles::set_actor_dispatcher`:

```rust
let handles = install_all(store, clock, procedure_dispatcher,
    InstallOptions::default()); // ships with the null default

// Later, once the girder runtime is composed:
handles.set_actor_dispatcher(Arc::new(MyGirderBackedDispatcher::new(cfg)));
```

**3. Direct swap against the slot** — for callers holding the
`Dispatcher` directly rather than through `install_all`:

```rust
let slot = dispatcher.actor_dispatcher_slot();
{
    let mut inner = slot.lock().unwrap();
    *inner = Arc::new(MyGirderBackedDispatcher::new(cfg));
}
```

All three converge on the same `Arc<Mutex<Arc<dyn ActorTargetDispatcher>>>`
slot.

## Configuration surface

**Chronos itself carries no girder configuration.** A backend impl
that reads `chronos.girder.endpoint` (or an equivalent env var,
policy blob, etc.) is a concern of the backend crate — not Chronos —
because the concrete config surface belongs to whichever runtime the
backend targets. The seam here is deliberately runtime-agnostic:
girder-backed, wasmtime-native-actor, browser-postMessage-actor, or a
test stub all satisfy the same trait.

Sibling crate `crates/wasmos-chronos-girder-dispatcher/` (ADR-0015
§Rollout S5 follow-up (a), landed): isolated workspace, depends on
both `wasmos-chronos` (for the trait) and `girder-runtime` via the
sibling `~/git/girder` checkout, exposes `GirderActorTargetDispatcher`
plus a `girder_actor_dispatcher(Arc<Runtime>) -> Arc<dyn
ActorTargetDispatcher>` factory embedders wire in via any of the
three installation shapes above. Mapping of `girder_core::CallError`
variants to `ExecutionError` codes lives in the crate's `README.md`.

## Worker discovery

Landed as ADR-0015 §Rollout S5 follow-ups (b) + (c) in
[`crates/wasmos-chronos-zenoh-workers/`](../../crates/wasmos-chronos-zenoh-workers/).
The crate carries:

- **`WorkerRegistration`** — the record workers publish to the
  well-known Zenoh key-expression `wasmos/chronos/workers/<node_id>`
  (JSON serde encoding). Populate the `features` set from a local
  `wasmos_machine::MachineGraph` via
  `WorkerRegistration::from_machine_graph`.
- **`ZenohWorkerRegistry`** — subscribes to the wildcard
  `wasmos/chronos/workers/*`, maintains an in-memory registry keyed
  by `node_id` (sequence-number gated), and exposes
  `select(&PlacementPolicy) -> Option<WorkerRegistration>` that
  applies locality, required feature/label filters, and ranks by
  preferred-feature count plus weighted-label sum plus a
  `PreferLocal` bonus.
- **`ZenohRoutingActorDispatcher` / `ZenohRoutingComponentDispatcher`**
  — thin wrappers around an inner dispatcher that consult the
  registry before delegating; on no eligible worker they emit a
  stable `chronos.actor / no-eligible-worker` (resp.
  `chronos.component / no-eligible-worker`) `ExecutionError` whose
  `retryable` bit follows `PlacementFallback` (`Wait` → true).

See the crate's `README.md` for the wiring recipe (worker-side
publish loop + Chronos-side registry attach) and the exact
key-expression + ranking algorithm. Same isolation pattern as
`wasmos-chronos-girder-dispatcher` — Zenoh's compile is heavy, so
the crate is a `[workspace]`-excluded standalone that embedders opt
into.

### Landed: per-invocation `PlacementPolicy`

`ActorTargetDispatcher::dispatch` and `ComponentTargetDispatcher::dispatch`
now accept a `policy: &PlacementPolicy` argument (the existing
`PlacementPolicy` type from `wasmos-chronos::types`, not a wrapper).
The Chronos dispatcher threads `job.placement` through on every call
so backends see the job's own placement without a registry-side
default masking it. Backends that don't route across nodes (e.g.
`wasmos-chronos-girder-dispatcher`) accept the argument and ignore
it; routing backends (`ZenohRoutingActorDispatcher` /
`ZenohRoutingComponentDispatcher`) prefer the per-invocation policy
over their construction-time `default_policy`, falling back only
when the per-call policy is `PlacementPolicy::default()` (the "no
preferences" sentinel). See
`crates/wasmos-chronos-zenoh-workers/tests/dispatch.rs` for the
effective-policy contract.

## Migration from pre-S5 error codes

Any operator tooling grepping for
`domain: "chronos.dispatch" / code: "unsupported-target"` on actor or
component targets should update to grep for:

- `domain: "chronos.actor" / code: "actor-runtime-unavailable"` — no
  actor backend attached.
- `domain: "chronos.component" / code: "component-runtime-unavailable"` —
  no component backend attached.

The stable constants are exported from `wasmos_chronos::dispatcher` as
`ACTOR_RUNTIME_UNAVAILABLE_CODE` and
`COMPONENT_RUNTIME_UNAVAILABLE_CODE`.

Service targets are unaffected — the `unsupported-target` string is
gone from Chronos entirely as of this landing.
