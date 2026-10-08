# Async lifecycle contract

**Scope.** Task-level state machine for the Component Model async
seams in `wasm-cm/crates/wasmcm-runtime` (`runtime_instance/futures_ops.rs`,
`streams.rs`, `waitable_sets.rs`). Safety + liveness invariants under
cancellation, completion, suspension.

**Observation envelope.** `contracts/observations.md`. Async
transitions emit `Call(task.create|cancel)`, `Return(task.result)`,
`Trap(task.cancelled)` observations plus internal state changes that
are only observable if a user-visible call outside the task sees
their consequences.

**Specification.** `tla/AsyncLifecycle.tla`.

**Manifest.** `manifests/async-lifecycle.yaml`.

## 1. State dimensions

Per-task state:

```text
Task state   : "created" | "runnable" | "running" | "suspended"
             | "completing" | "completed" | "cancelled" | "failed"
Parent task  : Task ∪ {NONE}
Owned resrcs : SUBSET Resources
Borrowed     : SUBSET Resources
Pending ops  : counter (approximation of in-flight host calls)
Cancellation : "none" | "requested" | "observed"
```

## 2. Transitions

| Transition          | Guard                                                    |
| ------------------- | -------------------------------------------------------- |
| `CreateTask`        | parent is running                                        |
| `MakeRunnable`      | state = created                                          |
| `BeginRun`          | state = runnable, scheduler picks it                     |
| `Suspend`           | state = running, pending > 0 (host call outstanding)    |
| `Resume`            | state = suspended, pending drained to 0                 |
| `Complete`          | state = running, no borrows outstanding                 |
| `Fail`              | state = running                                         |
| `RequestCancel`     | state ∈ {created,runnable,running,suspended}            |
| `ObserveCancel`     | cancellation = requested, state = running or suspended  |
| `Finalize`          | state ∈ {completed, failed, cancelled}, pending = 0    |

## 3. Safety invariants

**I1 — ResourceLifetimeAcrossTask.** A borrowed resource of a task
cannot be invalidated while the task is in `running` or `suspended`.
Enforced structurally: the resource contract's `BorrowLifetime`
holds across tasks because the task's borrows are a subset of a
borrow scope.

**I2 — CancellationIsIdempotent.** `RequestCancel` can be invoked
multiple times without changing the cancellation state after the
first (`requested`).

**I3 — NoDoubleCleanup.** A task reaches a terminal state at most
once per lifecycle instance; cleanup fires exactly once.

**I4 — NoCancelReusesOwnedResources.** When a task transitions to
`cancelled`, its owned resources are freed. The invariant is that
no later task observation reads an owned-but-cancelled resource.

**I5 — ChildTaskCompletionOrdering.** A parent task cannot
`Finalize` while a child task is still active (not in a terminal
state). Expressed as: `Finalize(parent)` requires every child to
be terminal.

**I6 — AuthorityNotBypassed.** Task creation inherits authority
from the parent subject to the capability-authority contract.
Encoded as an invariant pointer to `cm.capability-authority:*`
rather than reproduced here.

## 4. Liveness properties

Under weak fairness:

**L1 — EventualCompletionOrCancellation.** A runnable task
eventually reaches a terminal state, assuming no external input
block.

**L2 — CancellationReachesTerminal.** `RequestCancel` → eventually
`cancellation = observed` → eventually a terminal state. If the
host blocks delivery forever, this liveness property fails and the
counterexample names the stuck step.

Liveness is checked under PROPERTY (not INVARIANT); the cfg uses
TEMPORAL PROPERTY for L1/L2. Small cfg checks liveness under WF
of all actions.

## 5. Verification tiers

| Tier     | Tasks | Resources | Scopes | Use              |
| -------- | ----- | --------- | ------ | ---------------- |
| `small`  | 2     | 2         | 2      | PR tier          |
| `medium` | 3     | 3         | 3      | CI               |
| `stress` | 4     | 4         | 4      | Nightly          |

## 6. Known limitations

- The model treats "pending host call" as a counter; the real
  host-call-return pairing lives in `wasmcm-runtime`'s dispatcher.
- No cross-component async yet — Phase 5 covers single-component
  task lifecycle. Cross-component async opens with a follow-on
  slice.
- Streams and futures are abstracted to the same `Task` shape;
  the fine-grained distinction between a stream's readable + writable
  halves is not modeled.
