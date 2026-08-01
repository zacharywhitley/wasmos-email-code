# What we built, what it means, what it doesn't

## The substrate in one paragraph

The wasm-continuity substrate lets a WebAssembly workload declare a
portable notion of its own state, freeze that state into a
`ContinuityEnvelope`, transport the envelope elsewhere, and restore
the workload's logical identity in a fresh execution substrate. The
workload's code is a Wasm component (portable by construction). The
workload's *running state* is portable too — but only the parts the
workload chose to declare portable. Native handles (file descriptors,
sockets, GPU shader state, browser DOM references, engine-internal
resource-table indexes) are not transported; they are reconstructed
at the destination according to the workload's declared per-resource
disposition (Reconnect / Revalidate / Recreate / Reject / Reauthorize).

The substrate is 25 crates in the wasm-continuity workspace, 240
tests, cross-runtime demos across five substrate paths, integrated
with WasmOS and Girder, and shipping upstream fixes to wasm-cm.

## The principle: portable meaning, not portable machinery

Design brief §30 states this as the central rule. The consequence
runs deep: the substrate does not, and cannot, transport the
workload's execution machinery. What it transports is the workload's
declared *interpretation* of its own state.

This is a deliberate choice against the CRIU / VM-snapshot
alternative, which transports every byte of process memory and every
native handle. That alternative works only across bit-compatible
substrates (same OS, same architecture, same runtime version). Ours
works across any substrate the workload's Wasm code + declared
resource requirements can execute in.

We chose portability over transparency. The choice has consequences,
and they should be named explicitly.

## What this substrate can do

**Cross-runtime migration.** A workload's logical identity survives
moving between fundamentally different Wasm engines. We proved
V8 (interpreted via wasm-cm's runtime-guest) → Wasmtime/Cranelift
via wit-js-bindgen, at ~1.5s end-to-end. Same guest binary on both
sides; different engines, different Component Model implementations,
different host processes.

**Cross-substrate migration.** A workload runs in a browser tab, then
in a native server process. Proven end-to-end (browser demo passes
in ~5s cold, dominated by bundle build). The design brief §12
"browser/server execution offload" is not a future vision — it is
running code.

**Rolling upgrades.** Workload state migrates across code versions
via a `MigrationRegistry` that chains v_N → v_{N+1} transforms.
Reference: `wasm-continuity-example-versioned-counter` demonstrates
v1 → v2 restore where the workload code is a NEWER version than the
frozen envelope.

**Whole-graph migration.** N workloads compose into a single
migratable unit — one graph-level fence, one envelope carrying all
members' state, atomic-abort semantics if any member fails. Reference:
`wasm-continuity-graph-girder` moves multi-actor graphs across Girder
runtimes.

**Placement-driven relocation.** A `PlacementPolicy` decides *where*
a workload should run based on capability requirements, membership
snapshots, or arbitrary policy inputs. Reference:
`wasm-continuity-placement` + `wasmos-girder-continuity` bridges to
Girder's membership stream.

**Durable continuation.** A workload's envelope can be persisted to
disk (atomic temp+rename) and survive process death. Reference:
`wasm-continuity-example-durable-continuation` — freeze, kill -9,
restart, restore from disk, state matches. Envelope integrity is
verified on read via blake3.

**Actor mobility across nodes.** A real Girder actor migrates across
two Runtime instances at 434ms cold with state preserved. Source
`ActorRef`s become stale (get `NoSuchActor`) — Girder's §5.3
convention holds. The IncarnationId is fresh on the destination; the
ActorName is stable.

## What this substrate cannot do

**Preempt.** A workload that never reaches a safe point cannot be
frozen. The substrate can escalate to termination (drop the workload
and its state), but there is no forcible checkpoint. Guests that
export `at-safe-point: func() -> bool` polling-false in a tight loop
are un-migratable by construction. This is a cooperation model, not
a coercion model.

**Migrate legacy binaries.** Any code that does not export
`lifecycle::{freeze,restore}` (or the Rust-side equivalent
`SafePoint`/`Freeze`/`Restore` traits) cannot be moved. Third-party
components, adversarial code, existing non-continuity-aware Wasm
binaries — all outside. This is a real adoption cost, not a technical
oversight.

**Transfer live machinery.** In-flight TCP bytes on a socket, GPU
shader state, browser DOM refs, engine-internal resource-table
indexes — these die on the source and are reconstructed at the
destination via profile disposition. Sometimes reconstruction is
trivial (a KV connection URL). Sometimes it is impossible (a DOM
node holding user scroll position). The `Disposition::Reject` outcome
is a valid answer, not a failure mode.

**Universally exactly-once effects.** When the source cannot prove
whether an operation completed, the destination often cannot either.
`ReconciliationOutcome::Indeterminate` is a first-class result. This
reflects distributed-systems reality, not a limitation of our
implementation. Workload authors must write code that gracefully
handles "I don't know if my last write succeeded."

**Transparency to third parties.** Anyone holding a reference to the
workload on the source is affected by the migration. Girder makes
stale `ActorRef`s error with `NoSuchActor`. There is no
substrate-transparent redirection of in-flight calls — that would
require carrying reply-continuation identity across the substrate
boundary, which is a separate infrastructure we do not have.

**Hostile-host confidential migration.** If the destination substrate
is untrusted, the substrate cannot defend the workload's semantic
invariants. Design brief §28 non-goal. Enclave / confidential-computing
integration is a separate research direction.

**Thaw-in-place a preempted component instance on the same store.**
The Track #1(b) yield-injection preemption path shipped a
[`PreemptibleComponentRunner`](../crates/wasm-continuity-preemption-wasmtime/src/lib.rs),
but Wasmtime's component runtime marks a component instance as
"trapped" on any trap that unwinds out of it — including the
controlled `YieldPreemptionTrap` the runner raises to preempt the
guest — and refuses further `wasmtime::component::Func::call` on
the same instance with `Trap::CannotEnterComponent`. Consequence:
`ResumePolicy::ThawInPlace` is unusable for component workloads on
current Wasmtime; only `ResumePolicy::ReturnEnvelope` (produce
envelope, commit fence, rebuild elsewhere) is viable. The
core-module `PreemptibleRunner` is unaffected. See the doc-comment
on `PreemptibleComponentRunner` for the platform-limitation
discussion. Relatedly, the instrument crate excludes canonical-ABI
helpers (`cabi_realloc`, `cabi_post_*`) from yield injection via
`compute_abi_skip_set` — injecting a yield at the top of the
allocator breaks the component runtime's linear-memory invariant
(Wall 11).

## The design decisions that shape this

These are load-bearing choices; changing them would produce a
different substrate:

**Cooperation over preemption.** The workload participates in its
own freeze. We chose this because Wasm's execution model does not
natively support external preemption without engine cooperation, and
we did not want to tie the substrate to a specific engine's interrupt
mechanism. See `docs/design-preemption-and-lifecycle.md` for a
discussion of what changing this would look like.

**Envelope is opaque bytes at the substrate level.** The substrate
does not inspect logical state or profile state — it treats them as
byte blobs owned by the workload and profile respectively. This
keeps the substrate substrate-agnostic and lets workloads evolve
their internal encodings without envelope-schema changes. Integrity
via blake3 protects against transit tampering.

**Profiles are the extensibility axis.** New resource types
(HTTP request, DB session, persistent service) plug in as new
`ResourceProfile` implementations without changing the substrate.
Six profiles ship today; adding a seventh requires a new crate
plus a `conformance::assert_conformant` call. The trait boundary
has proven stable across our 25-crate expansion.

**Substrate is runtime-agnostic; adapters are runtime-specific.**
The substrate consumes traits (`ResourceProfile`, `AuditSink`,
`PlacementPolicy`). Runtime-specific integration lives in adapter
crates (`wasmos-continuity-provider`, `wasmos-girder-continuity`,
`wasm-continuity-girder`). Adding a new host (WAMR, embedded MCU)
means writing a new adapter — the substrate proper is untouched.

**One `Substrate` can host multiple workloads with distinct
`WorkloadId`s (Task #86).** `Substrate` itself carries no
per-workload state — only a `ProfileRegistry` and an audit sink.
Identity lives on each workload's `FenceGuard` (fence-side) and on
each `ContinuityEnvelope`'s body (envelope-side); freezes are
per-workload and do not interfere. Coordinated multi-workload
freezes are the graph-level fence's job (see
[`wasm-continuity-graph-girder`](../crates/wasm-continuity-graph-girder)),
not a substrate concern. Proof:
[`wasm-continuity-driver/tests/multi_workload_coexistence.rs`](../crates/wasm-continuity-driver/tests/multi_workload_coexistence.rs).

**Guest-owned vs host-owned Substrate — both legitimate.** The
substrate can live in the same address space as the workload (a
single-process demo or the `service-runner` binary) or in a
different one entirely (Girder's actor-per-runtime shape, the
Cloudflare Workers demo where the substrate primitives ride inside
each isolate). Neither pattern is privileged — the
`Substrate`/`ProfileRegistry`/`AuditSink` trait boundary is
identical either way, and the same envelope moves between them
unchanged. This has been proven across the multi-workload
coexistence test (host-owned), the Girder actor-mobility path
(distributed), and the Workers/Deno deploys (JS-hosted).

**Effect state is a first-class envelope element.** In-flight
operations get an explicit `EffectStatus::Indeterminate` variant so
reconciliation can happen on the destination. Contrast VM snapshots
that either replay all operations blindly or silently drop them.
Our approach makes the uncertainty visible in the type system.

## Where this points

The substrate itself is comprehensive. What remains are two arcs:

1. **Standards alignment.** WASI issue #946 (State Continuity
   Profiles) is the emerging spec. Our implementation is
   independent-of-vISA reference evidence that the abstraction is
   real. Contributing lived experience to the CG positions the
   project to move at the pace of the ecosystem. See
   `docs/design-adoption-strategy.md`.

2. **Adoption ergonomics.** We built primitives. The layer above
   (workload templates, framework integrations, testing DSLs,
   observability) is minimal. If someone wants to write a real app
   on top, most of the work is not the substrate — it is the
   ergonomics story. See `docs/design-adoption-strategy.md`.

Both arcs can proceed in parallel; they inform each other. The
standards work reveals what shapes are worth stabilizing publicly;
the ergonomics work reveals what shapes real workloads actually want.
