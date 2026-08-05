# wasmos-chronos-continuity

Bridge from Chronos's per-execution lifecycle to `~/git/wasm-continuity/`'s
state-continuity substrate. Preserves `execution_id` + `attempt_number`
(and the retry cursor + cancel flag) across worker migrations so a moved
execution continues without re-firing the target.

Closes the continuity-migration half of **ADR-0015 §Rollout S7**. Chronos
§26 (execution-migration protocol) has been "typed but unimplemented"
since the S0 landing; this crate ships the substrate wire-up. The
dispatcher-side accept-a-migrated-Execution path is the immediate
follow-up — see the crate root docs.

## Where the crate sits

- `wasmos-chronos` — the scheduler this crate serves.
- `wasm-continuity` / `wasm-continuity-driver` / `wasm-continuity-fencing`
  — sibling repo (`~/git/wasm-continuity/`) supplying `Snapshotable`,
  `Substrate::freeze_for_migration` / `Substrate::restore`, `FenceGuard`.
- `wasmos-continuity-provider` — separate crate that catalogues the
  continuity capability against `wasmos-capability`; this bridge is the
  runtime-attach point for Chronos, not the catalogue.

Isolated workspace root (own `[workspace]` block, excluded from the
top-level `crates/*` walk) — same isolation pattern as
`wasmos-chronos-girder-dispatcher`, `wasmos-chronos-admin-client`, and
`wasmos-audit-provider`.

## The migration record

`ChronosExecutionMigration` carries the fields the destination worker
needs to resume a moved execution:

| Field              | Chronos source                            |
|--------------------|-------------------------------------------|
| `execution_id`     | `Execution::id` — verbatim across boundary |
| `attempt_number`   | `Execution::attempt_count` — NOT reset     |
| `occurrence_id`    | `Execution::occurrence_id`                 |
| `job_id`           | `Execution::job_id`                        |
| `state`            | `Execution::state`                         |
| `next_attempt_at`  | `Execution::next_attempt_at` (retry cursor) |
| `cancel_requested` | live `ChronosCancellationRegistry` bit     |
| `frozen_at`        | wall-clock at freeze time (advisory)       |

Serialised as JSON in the envelope's `LogicalState`. Schema version
starts at `1`; bump alongside a shape change so an older destination
receives `WorkloadDecodeError::UnsupportedVersion` rather than a silent
decode. The destination compares `envelope.body.component.name` against
`chronos-execution` before hydrating — a stranger envelope is refused
with `BridgeError::UnexpectedComponent`.

`ExecutionId` maps to `wasm_continuity::WorkloadId` via
`WorkloadId::from_uuid(execution.id)` — same UUID on both sides.
`wasm_continuity::Generation` (a freeze/restore counter) is **distinct**
from Chronos `attempt_number` (a retry counter); Generation lives on the
envelope shell and fences the substrate, `attempt_number` lives inside
`LogicalState` and is Chronos-owned. Conflating them would silently
reset attempt-number on every re-fence, which spec §26 forbids.

## Wiring recipe

```rust,ignore
use std::sync::Arc;
use wasm_continuity::{Generation, ProfileRegistry, WorkloadId};
use wasm_continuity_driver::Substrate;
use wasm_continuity_fencing::FenceGuard;
use wasmos_chronos_continuity::ChronosContinuityBridge;

// Source worker: about to hand off a mid-flight execution.
let bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
let fence = FenceGuard::new(WorkloadId::from_uuid(execution.id), Generation::new(1));

let envelope = bridge.freeze_execution(
    &execution,
    cancel_registry.is_cancelled(execution.id),
    &fence,
)?;
// send `envelope` to the destination worker (out-of-band transport).

// Destination worker:
let bridge = ChronosContinuityBridge::new(Substrate::new(ProfileRegistry::new()));
let restored = bridge.restore_execution(&envelope, destination_generation, None)?;

// Hand `restored.migration` to Chronos's destination-side accept path
// (currently the follow-up landing) to insert the Execution row and
// seed the cancel registry.
```

## Failure modes / delegation posture

- **Fence rejection.** `freeze_execution` returns `BridgeError::Driver`
  wrapping `DriverError::FenceRejected` when the caller's fence is not
  `Active` at the source generation or names a different workload. The
  source worker is still authoritative; retry after fixing the fence.
- **Envelope integrity.** `restore_execution` fails with
  `BridgeError::Driver(DriverError::Envelope(IntegrityMismatch))` on
  tampered bytes. The destination refuses activation; the source keeps
  running until the operator resolves the transport corruption.
- **Generation regression.** `restore_execution` fails with
  `BridgeError::Driver(DriverError::GenerationRegression { .. })` when
  the destination is at a generation `>= envelope.source + 1` — i.e.
  the migration has already been applied. Idempotent on the destination
  by construction; safe to log and drop.
- **Component mismatch.** `restore_execution` fails with
  `BridgeError::UnexpectedComponent { name, version }` when the envelope
  is not a Chronos-execution migration. Non-fatal for Chronos; route the
  envelope to whichever handler DOES understand it.
- **Version mismatch.** `BridgeError::Decode(UnsupportedVersion(N))`
  when the schema version does not match this crate's build.

## Operator-greppable error codes

- `envelope logical-state decode: ...` — `BridgeError::Decode`
- `continuity driver: ...` — `BridgeError::Driver`
- `envelope is not a Chronos execution migration: got component ...` —
  `BridgeError::UnexpectedComponent`

## Smoke test

`tests/migration_roundtrip.rs`:

- `execution_id_and_attempt_number_survive_the_round_trip` — the
  load-bearing S7 invariant.
- `cancel_flag_survives_the_boundary` — in-flight cancel not dropped.
- `dispatch_counter_increments_exactly_once_across_migration` — a
  migrated execution does NOT re-fire the target.
- `destination_rejects_envelope_from_non_chronos_component` — route
  safety.

Run: `cd crates/wasmos-chronos-continuity && cargo test`.

## Deliberate gaps

- The dispatcher-side accept path — inserting the destination's
  Execution row from a `ChronosExecutionMigration`, seeding the cancel
  registry, resuming dispatch at the migrated `attempt_number` — is not
  in this crate. That is the Chronos-side wire-up follow-up; see
  ADR-0015 §Consequences.
- No effects are declared today (`ChronosExecutionMigration` does not
  hand a `Vec<EffectState>` to the substrate). Chronos executions do
  emit side effects, but reconciling them on the destination requires a
  `ResourceProfile` for each Chronos target class (service call, actor,
  component). Deferring to a later landing so the record shape lands
  first.
