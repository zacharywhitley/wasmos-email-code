# wasmos-chronos-girder-dispatcher

Real [girder-runtime](../../../girder/crates/girder-runtime/)-backed
`ActorTargetDispatcher` for Chronos. Follow-up (a) of ADR-0015
§Rollout S5 — the seam that `wasmos-chronos` shipped in S5 with a
null default now has a live actor-runtime backing.

## What this crate does

`wasmos-chronos` accepts `InvocationTarget::Actor` targets at
`create-job` and routes them to whatever
`wasmos_chronos::dispatcher::ActorTargetDispatcher` an embedder has
installed. Absent an installed impl the shipped
`NullActorTargetDispatcher` returns a stable
`chronos.actor / actor-runtime-unavailable`
`ExecutionError` — deployment is up, the target is typed, no runtime
was attached.

This crate implements the trait against a live
`girder_runtime::Runtime`: the dispatcher takes an `Arc<Runtime>`,
turns each `ActorTarget` into an `ActorName`, invokes
`Runtime::call`, and maps every `girder_core::CallError` variant to a
stable `chronos.actor / <code>` `ExecutionError`.

Chronos still owns capability-check, cancellation polling, retry
classification, audit emission, metrics — this bridge only owns
"reach the runtime and return a reply". Same discipline
`docs/design/chronos-actor-targets.md` documents.

## Why an isolated workspace

Same rationale as
[`wasmos-chronos-admin-client`](../wasmos-chronos-admin-client/):
`girder-runtime` transitively pins Wasmtime 47.x + Tokio + Cranelift.
Letting the top-level workspace pick this crate up via
`members = ["crates/*"]` would drag those into every
`cargo check --workspace` run for anyone who never touches actor
targets.

The `[workspace]` block in this crate's `Cargo.toml` plus the
matching `exclude` in the top-level `Cargo.toml` keep the two builds
independent. Downstream embedders link this crate as a normal path
or git dep.

Explicitly **not** a dep of `wasmos-chronos` itself. The chicken-and-
egg (Chronos boots before girder is composed) is resolved via
Chronos's late-swap slot API, same as the `ProcedureDispatcherSlot`
pattern.

## Wiring recipe

Three installation shapes, mirroring
[`docs/design/chronos-actor-targets.md`](../../docs/design/chronos-actor-targets.md)'s
"Installation" §:

**1. Backend available at Chronos boot** — via
`InstallOptions::actor_dispatcher`:

```rust
use std::sync::Arc;
use wasmos_chronos::install::{install_all, InstallOptions};
use wasmos_chronos_girder_dispatcher::girder_actor_dispatcher;

let girder = Arc::new(girder_runtime::Runtime::new()?);
// ... embedder wires girder actors, transports, supervisors ...

let handles = install_all(
    store,
    clock,
    procedure_dispatcher,
    InstallOptions {
        actor_dispatcher: Some(girder_actor_dispatcher(girder.clone())),
        ..InstallOptions::default()
    },
);
```

**2. Backend attaches after Chronos boot** — via
`ChronosHandles::set_actor_dispatcher`:

```rust
let handles = install_all(store, clock, procedure_dispatcher,
    InstallOptions::default()); // ships with the null default

// Later, once girder is composed and actors are spawned:
handles.set_actor_dispatcher(girder_actor_dispatcher(girder.clone()));
```

**3. Direct swap against the slot** — for callers holding the
`Dispatcher` directly:

```rust
let slot = dispatcher.actor_dispatcher_slot();
{
    let mut inner = slot.lock().unwrap();
    *inner = girder_actor_dispatcher(girder.clone());
}
```

All three converge on the same
`Arc<Mutex<Arc<dyn ActorTargetDispatcher>>>` slot Chronos owns.

## `CallError` → `ExecutionError` mapping

Every variant maps to `domain = "chronos.actor"`. Constants
exported from `wasmos_chronos_girder_dispatcher::{CODE_*}` — grep on
these for operator alerts.

| Girder `CallError`   | `code`                 | `retryable` | Rationale                                                        |
| -------------------- | ---------------------- | ----------- | ---------------------------------------------------------------- |
| `MailboxFull`        | `mailbox-full`         | **true**    | Non-blocking send (§6.5); lane drains on the actor's next turn.  |
| `NoSuchActor`        | `actor-not-found`      | false       | Name never bound; retrying won't spawn the actor.                |
| `StaleReference`     | `stale-reference`      | false       | Captured `ActorRef` outlived its incarnation (§5.3).             |
| `CalleeFailed(msg)`  | `callee-failed`        | false       | Guest returned an error; same call would re-trigger.             |
| `Timeout`            | `timeout`              | **true**    | Transient callee latency is the common case.                     |
| `Cancelled`          | `cancelled`            | false       | Reply channel dropped mid-call; retrying doesn't fix a dead ref. |
| `Unauthorized`       | `unauthorized`         | false       | Managed-mode grant missing; not a transient state.               |
| `Revoked`            | `revoked`              | false       | Grant was revoked mid-flight; symmetric with unauthorized.       |

Plus one non-`CallError` case:

| Cause                       | `code`             | `retryable` | Rationale                                                     |
| --------------------------- | ------------------ | ----------- | ------------------------------------------------------------- |
| No ambient tokio runtime    | `no-tokio-runtime` | false       | Configuration bug; operator must attach a runtime.            |

`retry_after` is unset on every variant — girder does not surface a
Retry-After hint on `CallError`, and this bridge does not synthesize
one (a synthetic hint would mask the real backoff Chronos's
`RetryPolicy` already computes).

`details[]` on every variant carries the operator-triage pair
`("actor", <name>) ("message-type", <type>)` — same shape
`wasmos_chronos::dispatcher::NullActorTargetDispatcher` uses, so
tooling grepping either dispatcher's output sees a consistent frame.

## Timeout enforcement

`docs/design/chronos-actor-targets.md`'s "Timeout enforcement" §
documents three options for how Chronos's `execution_timeout` should
reach an actor backend:

- **(a)** Extend the trait signature to pass the timeout in.
- **(b)** Plumb a `deadline_at` field through `InvocationContext` so
  backends read it opportunistically.
- **(c)** Leave it as backend policy and document the implication.

**This crate takes option (c).** `GirderActorTargetDispatcher` does
**not** observe `job.policies.timeout.execution_timeout`.
`Runtime::call` awaits until the actor replies, dies, or is dropped —
girder's own `CallError::Timeout` is the only timeout signal, and it
comes from girder-internal policy (`Actor::call_with_timeout` if the
embedder chose to wire that; otherwise unbounded).

Option (b) is the honest long-term answer because it generalizes
across every backend (component, actor, browser postMessage), but it
requires an `InvocationContext` change out of scope for this landing.
Filed as a follow-up in the design doc's "Timeout enforcement" §.

Dropping our `dispatch` frame mid-call does not leak the girder
actor: girder's request/reply is `mpsc::send` + `oneshot::recv`;
dropping our receiver drops the oneshot and any late reply the actor
produces is discarded cleanly on send. The actor keeps processing
subsequent messages normally.

## Embedder prerequisites

The bridge only holds an `Arc<Runtime>` — every runtime-shaping
concern is the embedder's:

- **Runtime construction.** `girder_runtime::Runtime::new()` succeeds
  standalone (no config); `new_managed()`, `new_pooled()`,
  `with_engine(...)` for tuned setups. The embedder chooses.
- **Actor lifecycle.** Every actor an `ActorTarget` can address must
  already be `spawn()`ed against the runtime, with the wasm module
  compiled and available on disk (`ModuleRef::Path`) or precompiled
  (`ModuleRef::CompiledId`). Supervision, restart, capability grants
  — all the embedder's concern.
- **Transport wiring.** Multi-node setups need `connect(...)` calls
  linking peers. Single-node in-process deployments need none.
- **Tokio runtime.** `Runtime::call` is async; the bridge uses
  `Handle::try_current` + `block_in_place` + `block_on` to bridge
  Chronos's sync trait. **A multi-thread tokio runtime must be
  ambient at dispatch time** (single-thread flavor cannot support
  `block_in_place`). Absent that, `dispatch` returns a
  `chronos.actor / no-tokio-runtime` `ExecutionError` rather than
  panicking.

## Running the smoke

```
cd crates/wasmos-chronos-girder-dispatcher
cargo test
```

The smoke has two sub-tests, both against a live `Runtime`:

1. `echo_round_trip_via_slot` — spawn the girder `echo-actor`
   fixture, install this bridge into a Chronos slot, dispatch through
   the slot, assert the payload round-trips byte-for-byte.
2. `no_such_actor_maps_to_stable_operator_code` — dispatch against a
   name that was never spawned, assert the returned `ExecutionError`
   carries `chronos.actor / actor-not-found` with `retryable: false`
   and the operator-triage `details[]` shape.

Both require:

- **`cargo-component`** on `PATH` (`cargo install cargo-component`)
  — the smoke builds girder's `fixtures/echo-actor` on first run.
  Incremental rebuilds are near-instant.
- **`~/git/girder`** as a sibling of `~/git/wasmos` — same sibling-
  clone convention `wasmos-chronos` uses for `~/git/sqlink`. If the
  sibling checkout is absent the smoke panics with an actionable
  message rather than silently `#[ignore]`ing.

Neither test is `#[ignore]`d. Every ADR-0015 §Rollout S5 (a) run
exercises the real girder path.
