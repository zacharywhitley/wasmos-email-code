# Preemption and the lifecycle contract

## Motivation

The substrate today supports cooperative freeze: a workload exports
`lifecycle::freeze` and callers invoke it. This is enough for
migration (a caller drives the freeze at handoff time) and enough
for demo scenarios (a test drives freeze explicitly). It is not
enough for two categories of production use:

1. **Automatic durability.** A long-running workload should be
   snapshotted periodically so a crash loses at most N seconds. No
   human calls freeze; the substrate does, on a schedule.
2. **Snapshot-on-demand from outside the workload.** Debug tools,
   audit systems, backup pipelines, migration schedulers — all want
   to freeze a workload without asking the workload code to arrange
   it.

We call this "preemption" (from the OS/VM tradition). The word means
different things depending on how deep we intercept execution; both
readings are legitimate design points.

## Track #1: true preemption

**Definition.** The substrate can freeze the workload without the
workload's cooperation. The workload does not need to reach a safe
point voluntarily; the substrate finds one for it.

Wasm's execution model does not natively support external
preemption. Two implementation sub-paths exist:

### Track #1(a) — engine-level state snapshot

**Mechanism.** Use Wasmtime's epoch interrupt system to yield
control at engine-chosen boundaries. At the yield, capture the
`Store`'s full state: linear memory bytes, operand stack, resource
table indices, engine-internal metadata. Restore reconstructs a
byte-identical `Store`.

**What this buys.** Zero workload cooperation. Any Wasm workload
can be checkpointed — even one that never reaches a semantic safe
point, even one written before continuity existed.

**What this costs.** The snapshot only restores in a bit-compatible
substrate (same Wasmtime version, same host architecture, same
compilation options). This is CRIU semantics ported to Wasm.
Fundamentally at odds with the design brief's §30 "portable meaning,
not portable machinery" — we would be transporting machinery.

**When this matters.** Same-runtime durability (crash recovery on
the same host, same Wasmtime version). Debug-time state capture.
Not cross-runtime migration.

### Track #1(b) — Wasm-level safe-point injection

**Mechanism.** Instrument the guest's Wasm binary to inject safe-point
yields at every function-call boundary (or every N basic blocks).
The substrate can then trigger a freeze at any yield. The workload's
`lifecycle::freeze` still runs — the substrate just decides when.

**What this buys.** Zero *source-level* workload cooperation (the
guest's Rust/JS/Go code doesn't need to know it might be frozen).
Cross-runtime portability preserved — the instrumented Wasm runs on
any engine.

**What this costs.** Modifies the guest binary. Performance overhead
at every safe-point (currently unquantified; probably 5-20% for
call-heavy workloads). Requires a Wasm-transformation tool the
workload's build pipeline invokes.

**When this matters.** When you want preemptive checkpointing
without asking every workload author to opt in, but you still want
cross-runtime portability. This is the interesting design point.

### Track #1 decision framework

Path (a) is the CRIU analog. Path (b) is the "instrument everything"
analog. They are not exclusive — a substrate could offer both, with
policy choosing per workload.

**Recommendation for Track #1 research**: start with a read-only
investigation agent. Read Wasmtime's epoch/interrupt/Store-snapshot
surface, quantify the cost/benefit of both sub-paths, produce a
design plan naming the specific hooks each requires and estimated
engineering effort. Do not write code yet — the sub-path decision
is architecturally significant and should be made with a concrete
picture.

## Track #2: substrate-triggered cooperative freeze

**Status: shipped (Task #72).** `CheckpointScheduler` +
`CheckpointRestorer` live in
[`wasm-continuity-preemption`](../crates/wasm-continuity-preemption/src/lib.rs);
end-to-end durability round-trip at
[`tests/durability_e2e.rs`](../crates/wasm-continuity-preemption/tests/durability_e2e.rs).
The `thaw` verb addition described further down landed alongside as
an additive lifecycle extension.

**Definition.** The workload still exports `lifecycle::freeze` and
still reaches natural safe points. The substrate decides *when* to
trigger freeze — periodically, on external signal, or on policy.

This is a much smaller change from what we ship today. The workload
looks exactly the same. The caller that used to call
`substrate.begin_freeze` explicitly is replaced by a scheduler that
calls it on a timer or in response to signals.

**What this buys.**
- Automatic durability: periodic freeze + envelope-to-disk. Workload
  survives process kill.
- Crash recovery: on startup, restore from latest checkpoint.
- Snapshot on demand: external signal (SIGUSR1 handler, RPC call)
  triggers immediate freeze.
- Time travel: restore an earlier envelope to reproduce a bug from
  a specific state.

**What this costs.** Workloads must still cooperate — export freeze
and be able to reach safe points. Uncooperative workloads remain
outside.

**Effort estimate.** Small. `CheckpointScheduler` +
`CheckpointRestorer` primitives (~200 LOC), reuse of existing
`EnvelopeSink` for disk persistence, ~100 LOC demo, ~100 LOC
integration test. One agent, one round.

**Shipped structure** (see
[`wasm-continuity-preemption`](../crates/wasm-continuity-preemption/src/lib.rs)):

```rust
/// Periodically triggers freeze on a workload, writing envelopes
/// to a sink. Runs in a background thread; workload continues
/// normally between freezes (the freeze itself is a brief pause).
pub struct CheckpointScheduler {
    interval: Duration,
    sink: Arc<EnvelopeSink>,
    // Trait-object handle to substrate.begin_freeze / commit_fence,
    // so different workload shapes plug in without knowing about
    // the scheduler.
}

/// On process startup, look for latest checkpoint; if present,
/// restore. Called during workload construction.
pub struct CheckpointRestorer {
    sink: Arc<EnvelopeSink>,
    // Constructor closure that takes a restored envelope and returns
    // a rehydrated workload.
}
```

Demo: a counter that increments every 250ms, gets checkpointed every
1s, survives `kill -9` + restart with at most 1s of state lost.

## Comparing the tracks

|                       | Track #1(a) | Track #1(b) | Track #2 |
|-----------------------|-------------|-------------|----------|
| Workload cooperation  | none        | source-none | required |
| Cross-runtime         | no          | yes         | yes      |
| Guest binary change   | no          | yes         | no       |
| Substrate scope       | large       | large       | small    |
| Wasmtime-specific     | yes         | no          | no       |
| §30 principle         | violates    | preserves   | preserves|
| Effort                | months      | months      | days     |

**They are not mutually exclusive.** A production substrate might
offer Track #2 as the default and Track #1(b) as an opt-in for
uncooperative workloads. Track #1(a) is a same-runtime durability
optimization that could be added independently if the engine
provides byte-level snapshot APIs cheaply.

## The lifecycle WIT and the thaw gap

Current WIT (`crates/wasm-continuity-girder/wit/actor.wit`):

```wit
interface lifecycle {
    freeze: func() -> list<u8>;
    restore: func(bytes: list<u8>) -> result<_, string>;
    at-safe-point: func() -> bool;
}
```

Three verbs. But there is a fourth verb missing that both tracks
would benefit from.

**In OS/VM tradition:**
- **freeze** = pause execution + snapshot state.
- **restore** = build a FRESH instance from snapshot bytes.
- **thaw** = resume execution IN PLACE (same instance, state
  unchanged, just unpause).

We designed for migration where source and destination are different
instances, so `restore` was the only unfreeze verb we needed —
destroy source, construct fresh destination from bytes. That
consolidation drops the "resume in place" case.

**Why this matters for the two tracks:**

- **Track #2 (checkpoint-in-place):** substrate calls `freeze`, gets
  bytes, saves them, workload continues. Currently this "just works"
  because `freeze` is a normal Wasm export that returns and control
  falls through — but the workload has no explicit notification that
  it was captured. A `thaw` verb would give the workload a chance
  to react ("you were paused, cached data may be stale, in-flight
  work may be delayed").

- **Track #1 (true preemption):** engine or instrumentation pauses
  the workload at a safe point. If we snapshot state and then
  resume, that resume IS a thaw. Currently we conflate this with
  "the workload just continues"; making it an explicit WIT verb
  gives observability and a hook for workload-side handling.

**Proposed WIT extension:**

```wit
interface lifecycle {
    freeze: func() -> list<u8>;
    /// Called after a freeze whose snapshot bytes are being retained
    /// (checkpoint-in-place) — workload continues in the SAME
    /// instance. The workload may take this opportunity to
    /// invalidate caches, requeue in-flight work, etc.
    thaw: func();
    restore: func(bytes: list<u8>) -> result<_, string>;
    at-safe-point: func() -> bool;
}
```

`thaw` is optional in the sense that a workload with no
thaw-specific logic can implement it as a no-op. But making it a
first-class verb documents the "snapshot-and-continue" case
distinctly from "snapshot-and-migrate."

**Landed with the Track #2 work (Task #72)** as the immediate
consumer. The reference guest updated alongside. No breaking change —
the current lifecycle interface stayed; thaw is additive.

## Sequence (as delivered)

**Landed:**
- Track #2 + thaw WIT addition (Task #72) — delivered as
  [`wasm-continuity-preemption`](../crates/wasm-continuity-preemption)
  with runnable code and a checkpoint-recovery round-trip
  ([`durability_e2e.rs`](../crates/wasm-continuity-preemption/tests/durability_e2e.rs)).
- Track #1 investigation → Track #1(b) implementation. The full
  landed status (yield-injection MVP, follow-ups, trap-to-freeze
  pipeline, component-model runner, Girder actor preemption,
  coordinated graph freeze) is catalogued at the top of
  [`track1-preemption-investigation.md`](track1-preemption-investigation.md).
- Cross-track integration — Track #1(b) preemption envelopes are
  relocation-compatible with Track #2 cooperative envelopes; see the
  next section for the compatibility proof.

## Envelope compatibility across the two freeze paths

Preemption envelopes produced by `PreemptibleActorSupervisor::request_freeze`
are relocation-compatible with the cooperative-freeze envelopes
`GirderContinuity::relocate_with_continuity` builds — same
`ContinuityEnvelope` shape, same `workload_id_for_actor` derivation,
same `LogicalEncoding::Opaque` body, same integrity contract — so a
preemption envelope feeds cleanly into a fresh destination
`Substrate::restore` pipeline. Proven end-to-end by
`crates/wasm-continuity-girder/tests/preemption_envelope_relocates.rs`.
