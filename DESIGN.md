# Girder Design Document

**A Multicore Execution Substrate for WebAssembly** *(actor-structured, BEAM-influenced)*

Version 0.10 Draft

---

## 0. Changelog

### v0.9 → v0.10 (this revision)

| Change | Why | Section |
|---|---|---|
| **Leaf-crate dependency discipline amended (same shape as the §11 stance): minimal-by-default, opt-in QUIC.** `girder-transport` stays *serde + postcard + tokio* in the default build; the C1 phase-3 **QUIC** transport (`quinn` + `rustls`/ring + `rcgen`) is admissible **behind an off-by-default `quic` cargo feature** — not compiled unless explicitly enabled, justified per surface. QUIC's mandatory **TLS 1.3 is adopted as wire *substrate* only** (ephemeral per-listener self-signed cert, verification disabled for the `127.0.0.1` gate — the QUIC analogue of loopback/TCP having no auth); this narrowly amends S4's "transport TLS/auth out of first cut" for *encryption substrate*, **not** authentication — real PKI/mTLS/peer-identity stays deferred. | C1 phase 3 needs QUIC; QUIC has no std/tokio-native impl and mandates TLS. Spiked not hacked (S7): the feature gate keeps the dep-minimal common path byte-for-byte unchanged (same intent as §11's minimal-by-default), and substrate-only TLS keeps S4's *auth* deferral honest. **Built & gated:** `QuicEnd` (a `TcpEnd` twin reusing the phase-2 `Envelope` framing/demux/`closed`-fast-fail over one bi-stream), third `PeerLink::Quic` variant, `c1_two_nodes_request_reply_over_quic` + transport unit tests, scoped `--features quic` CI leg after the unchanged default gate. Pure-Rust crypto (ring) keeps the A1 CI runner C-toolchain-free. | §10.1, §12; spike S7 / `docs/S7-quic-transport.md` |
| **§15.2 partially promoted: cross-node failure *detection* v1 (observation-only) is done; cross-node *supervision* stays deferred.** A node may now `monitor_peer(NodeId)` and receive a node-scoped `PeerDown { node }` when a peer link dies. This is **observation only** — *not* transparent distribution (§2.3): no remote restart, no remote `link`, `girder-core`'s local fault taxonomy (`FailureClass`/`MonitorEvent`) and `supervise` loop are **untouched**. Per-remote-*actor* `Down` while its node lives (a wire-push protocol) — the genuine "cross-node supervision" item — remains deferred. | You cannot supervise/migrate a remote actor you cannot detect dead; detection is the foundational primitive after C1 ph.1–3 (S8). Reuses the already-built-and-gated phase-2/3 `serve_next→None` substrate — no new wire format, no heartbeat. The §2.3 non-transparency line fixes the shape (observation-only); the deferred wire-`Down` protocol is what "cross-node supervision" actually means. **Built & gated:** `PeerDown` + `Runtime::monitor_peer` + emit-on-link-end hook in `connect()`, gate `c1_peer_down_observed`, full `ci-local` ALL GREEN (default + `--features quic`). | §8.4, §12, §15.2; spike S8 / `docs/S8-cross-node-failure-detection.md` |
| **§15.2 further promoted: cross-node *actor monitor* is done; remote restart/`link`/supervision-trees stay deferred.** A node may now `monitor_remote(NodeId, ActorName)` and receive that *specific remote actor's* `MonitorEvent`s (`Restarted`/`Down` with the real `FailureClass`) while its node stays up — the finer-grained successor to S8's peer-granularity `PeerDown`. Still the **BEAM `monitor` subset, never `link`** (§2.3): the remote node's *own* supervisor owns restart; this only *observes*. | S8 detects coarse peer/node loss; supervising/migrating a remote actor needs its actual lifecycle events (S9). Mechanism is a runtime `@sub`/`@evt` control vocabulary over the *existing* request/reply — `girder-transport` and `girder-core` byte-for-byte untouched (a runtime-local serde mirror keeps core dep-free); lifetime bounded by the already-built S8 peer-liveness (no new heartbeat). The §2.3 line keeps it observation-only; remote restart/`link`/supervision-*trees* (transparent distribution) stay deferred. **Built & gated:** `Runtime::monitor_remote` + `@sub`/`@evt` serve-loop intercepts, gate `c1_remote_actor_down_observed`, full `ci-local` ALL GREEN (default + `--features quic`). | §8, §12, §15.2; spike S9 / `docs/S9-cross-node-actor-monitor.md` |
| **"Migration" reframed: transparent live-state migration is an explicit *anti-goal*; *supervised relocation* is the in-scope primitive (built).** Moving a running actor's linear memory / in-flight work across nodes is **out of model** — the §2.3 non-goal verbatim (§2.3, §165 "actors never observe migration"; §5.3 forbids silent retarget), doubly blocked even if wanted (§15.2 persistent state-snapshots deferred — §8.5 *discards* memory; cluster-wide transparent re-addressing = §15.2 distributed clustering), and not what BEAM does (§20). What *is* done: `Runtime::relocate_on_down` — failure-driven respawn of the persisted `SpawnSpec` on another node (new `IncarnationId`, **no state transfer**), §8.5 restart pointed across the node boundary, triggered by the S9 detector. Addressing stays explicit (relocated = a new incarnation on a new node; old refs `StaleReference`, no silent rebind). | S8/S9 detect failure; the natural next question "then move it" conflates a non-goal with a primitive. Drawing the line *before* code (spike S10) prevents drift into transparent distribution under the word "migration"; BEAM hot-standby (restart-from-spec on a standby, code pre-loaded) is the precedent. Pure composition of §8.5 + S9 — no new wire/core/state mechanism; `girder-core` untouched. **Built & gated:** `relocate_on_down` + gate `c1_relocation_respawns_on_target`, full `ci-local` ALL GREEN (default + `--features quic`). | §2.3, §8.5, §15.2; spike S10 / `docs/S10-actor-relocation.md` |
| **Cluster membership split (cf. S10): explicit failure-detector is *in-scope* and built; transparent clustering stays anti-goal-adjacent. The C1 distributed arc is complete.** Transparent clustering — gossip dissemination, quorum, location-independent naming, auto re-addressing — stays **anti-goal-adjacent** (§2.3 "not a transparent distributed system"; §5.3 explicit addressing): **not built**. The in-scope half *is* done: an opt-in, fixed-interval `@ping` heartbeat (`join_membership`/`monitor_membership`) giving a per-peer `Up→Suspect→Down` view that **drives the already-built `PeerDown`/`relocate_on_down`** — it adds **no new `girder-core` failure surface**. `signal_peer_down` is now the single idempotent "peer gone" funnel (S8 link-close *and* S11 heartbeat-timeout → `PeerDown` + membership `Down`; first-caller-wins). One node reports a partition *as* `Down` (cannot disambiguate without quorum — stated, deferred). | S8/S9/S10 each deferred heartbeat / partition-vs-death / automatic-failover; S11 consolidates exactly those, and *only* those. Same control-vocabulary mechanism as S9 (`@ping` pong = the empty `Ok` reply) — transport + core untouched; φ-accrual deferred (fixed miss-count is the testable floor, no measured need §18). This is the **principled boundary of C1**: past it (gossip/quorum/transparent clustering, remote `link`/restart-trees) is anti-goal-adjacent or needs a real deployment. **Built & gated:** gate `c1_membership_detects_wedged_peer` (catches a wedged-but-connected peer link-close alone cannot), full `ci-local` ALL GREEN (default + `--features quic`). | §2.3, §12, §15.2; spike S11 / `docs/S11-cluster-membership.md` |
| **Control plane as a wasm actor — *built, incl. the acting control plane* (spike S12).** Surfaced by the sibling component-orchestration project (its orchestrator runs its own logic in wasm over a tiny `compose:host` pass-through). Reframed: **control-plane-in-wasm is in scope; runtime-in-wasm is an anti-goal** — only a native runtime can own the engine and epoch-preempt, so the *data plane stays native* and the *cold control decisions* move into a wasm control-actor. **Built — advising (D5):** a wasm control-actor governs the supervisor's restart-vs-escalate decision (class-aware, all flavors) via `Runtime::set_control_actor`; the host keeps the mechanism. **Built — acting (#2a/#2b):** `Runtime::stop_actor`/`restart_actor` (external control → `SupervisorKilled` / incarnation cycle), then the **`girder:host`** pass-through (`wit-control/`, `ctl.restart`/`ctl.stop`) the control-actor *imports and calls* to drive **one-for-all**. Opt-in; the host shrinks toward a **microkernel**. **Single-node, control-plane-only; does not reopen C1.** | Girder already runs *application* logic in wasm (`girder:actor/host`); S12 extends that inward to the *control plane*. The decisive line is **frequency** (D2): the hot data path stays native while rare failure decisions cross the boundary cheaply. **Smaller than the label:** D5 needed only `girder:control` (a *decision*); `girder:host` (the *drive* inversion) was then built deliberately for one-for-all (a richer return could also have expressed it). Supervision *topology* (the group) lives in the wasm policy; the runtime stays flat one-for-one. The full `girder:host` surface is realized: restart/stop/is-up/set-timer/deliver/instantiate (advise, drive, observe, schedule, notify, create). **Built & gated:** thirteen `c12_*` gates incl. `c12_one_for_all_restarts_siblings` (crash only `a`, healthy `b`/`c` restart — provable only if the wasm drove the host) and `c12_control_instantiates_from_template`; full `ci-local` ALL GREEN (default + `--features quic`); `girder-core`/`girder-transport` untouched. | §8, §15.2; spike S12 / `docs/S12-control-plane-as-wasm-actor.md` |

### v0.8 → v0.9

| Change | Why | Section |
|---|---|---|
| **§11 stance amended: a typed host WIT surface is admissible.** The absolute "Girder actors import **no `wasi:*`**" softens to: *no ambient OS authority; a typed host WIT surface — `wasi:*` used as typed capabilities, and sibling substrates such as `tvm:memory` (spike S5) — is admissible, minimal-by-default and justified per surface.* SIR (§13.3) is unchanged; tvm-wasm is **complementary**, the planned §19.2 data-plane substrate (>4 GB, tiering/spill, component-clean). | User direction: `~/git/tvm-wasm` and Girder are both deep infrastructure; upgrade-cadence coupling accepted; wasi is a legitimate core-Wasm interface to depend on. Determinism scoping (§11.1) is now **conditional** on which imports a world takes (importing `wasi:clock`/`wasi:random` reintroduces nondeterminism). **Phases 1–6 built & gated (milestone T1):** the `tvm-actor` world wires `tvm:memory/{manager,bytes}` into a Girder turn-actor; cross-actor region sharing via one runtime-owned `SharedTvmHost`, a disk-backed `spill`/`load` lifecycle (SIR cannot do this), §8.4-aligned **graceful** fault taxonomy (a tvm fault is not incarnation-fatal — the substrate outlives the incarnation), region-to-region bulk movement that skips guest linear memory, (S6-B) a trusted **core-module raw-imports** flavor (no canonical ABI, 1 host copy; parallel to SIR), and (S6-C) **imported-memory true zero-copy** (a host-filled tvm `ImportedRegion` read in place, parallel to SIR) are integration-tested. Spike S6 resolved the fast-path question; its engine-config experiment was run (committed regression test) and confirmed a single unified engine viable (no separate engine, no SIR regression, §7.4 preemption intact). | §11, §11.1; spikes S5/S6 / `docs/S5-tvm-wasm.md`, `docs/S6-tvm-fast-path.md` |

### v0.7 → v0.8

| Change | Why | Section |
|---|---|---|
| **Parallelism goal/criterion stated honestly for heterogeneous cores.** The target is *near-linear scaling across physical performance cores*, judged by a scaling **sweep** — not "ideal = logical-core count". On a heterogeneous SoC (e.g. Apple P+E cores) or under SMT, `available_parallelism()` over-counts usable CPU-bound throughput, so a flat logical-core target is misleading. *No design change* — corrects a measurement/framing risk; the implementation confirmed near-linear scaling across the performance cores with **no software serial bottleneck** (the prior "7.2x/12" was 8 P + 4 E cores; near-linear to 8, the +1.2x to 12 is the slow E-cores). | §2.1, §17, §18 |

### v0.6 → v0.7

| Change | Why | Section |
|---|---|---|
| **§19 made prescriptive**: added the *two-plane data-system pattern* (control plane → actors; data plane → SIR/`Arc`, off the message path) — the architecture every production BEAM database converged on — with the routing-bulk-through-mailboxes anti-pattern called out. *No design decision changes*; build guidance for the §19 vision. | "Fold that in." | §19.2 (new) |
| Added `persistent_term` as the closest BEAM analogue to SIR (zero-copy read of write-once shared immutable data). | Strengthens the SIR precedent. | §20 |

### v0.5 → v0.6

| Change | Why | Section |
|---|---|---|
| **Added §20 — Prior Art: BEAM's message-copy model.** *No design decision changes*; this is rationale that validates the shared-nothing stance (§2.3), the honest boundary copy (§6.4), and SIR (§13.3). BEAM also copies messages between per-process heaps; its one zero-copy exception (refc binaries) is exactly what SIR reproduces — the only differences being address space (BEAM shares the VM's; Wasm does not) and immutability enforcement (BEAM language/VM vs SIR cooperative). | "Fold the BEAM prior art note into the doc." | §20 (new); pointers in §2.3, §6.4, §13.3 |

### v0.4 → v0.5

| Change | Why | Section |
|---|---|---|
| **Shared Immutable Regions (SIR) added as a first-class MVP mode**: a `wasmtime::SharedMemory` exposed (via multi-memory) as a read-only second linear memory to trusted **core-module** actors, giving true zero-copy fan-out of large read-only datasets (Arrow/columnar) — no boundary copy, **no atomics, no wasi-threads**. | "Elevate to an MVP mode." Resolves the §6.4 copy cost for the §19 query-engine case. | §13.3 (new) |
| **Actor model now has two MVP flavors**: component actors (default, WIT-typed, shared-nothing) and core-module SIR actors (trusted, custom ABI, shared read-only memory). Doubles the Wasmtime-integration/test surface. | Consequence of elevating SIR; stated honestly. | §5.4, §10.2, §16 |
| Non-goals / principles / success criteria reworded for **precision**: the no-shared-memory stance is the *default component path*; SIR is the opt-in shared-**immutable** exception, consistent with the always-`mutable` wording of §2.3. | Avoid contradiction; surface the confined-fault-domain and cooperative-immutability limits. | §2.3, §3.1, §6.4, §15, §18 |

### v0.3 → v0.4

| Change | Why | Section |
|---|---|---|
| **Capability model restructured to two modes**: `Unmanaged` (no host-side capability code at all — a guest-side convention; the MVP zero-overhead default for trusted parallel compute) and `Managed` (host-side manager + enforcement; opt-in, incremental). Replaces the v0.3 `Static`/`Full` framing where *both* had a host manager. | "One should have a host-side manager and the other shouldn't have anything host side." Memory/fault isolation is mode-independent (Wasmtime, free); only inter-actor *authority* enforcement differs. | §9 |
| Cross-references updated (`Static`/`Full` → `Unmanaged`/`Managed`). | Consistency. | §4, §8.4, §12, §13.2, §15, §18 |

### v0.2 → v0.3

| Change | Why | Section |
|---|---|---|
| **Primary goal reframed** to *robust multicore Wasm execution as an alternative to the poorly-supported wasi-threads / shared-memory model.* Fault isolation and supervision demoted to valued *consequences*, not the reason for being. | The actual motivation is a working threading alternative; BEAM was the vehicle, not the point. | §1, §2, §3 |
| **Capability model is dual-mode**, operator-selected (`Static` \| `Full`), one system with a policy flag. `Static` is the MVP critical path; `Full` lands incrementally behind the same enum. | "Support both, user chooses." Same guest contract in both modes makes it one implementation. | §9 |
| **WASI section collapsed** to an interface-only stance: Component Model / WIT for typed boundaries, **no `wasi:*` surface at all**. | WASIp2 is used only for component interfaces; there is no ambient OS authority to wrap or deny. | §11 |
| **Dependencies shrink** to ≈ `wasmtime` + `tokio` (drop `wasmtime-wasi`, `wasmtime-wasi-io`). | No `wasi:io` streams/poll; async imports are custom `component::Linker` host fns. | §10.1 |
| Supervision kept but **lighter for MVP**. | Recovery is secondary to parallelism for MVP. | §8 |

### v0.1 → v0.2 (carried forward)

Hybrid execution model (turn-based default + opt-in loop, §5.4) · mandatory
epoch preemption as the reduction equivalent (§7.4) · per-instance memory &
instantiation section (§10.4) · honest cross-boundary copy guarantee (§6.4) ·
new `IncarnationId` per restart + stable `ActorName` registry + stale-reference
detection (§5.2–5.3) · explicit failure taxonomy (§8.4) · restart =
re-instantiate from persisted Spawn Spec (§8.5) · bounded two-lane mailbox with
non-blocking overflow (§6.1, §6.5) · cancellation semantics (§6.6) · 4-crate
MVP incl. `girder-core` (§16) · patch-flexible version pin (§10.1) · host-side
async only, guest-observable component-model async is an explicit MVP
non-dependency (§10.3).

---

## 1. Overview

Girder is a host-side runtime that executes many isolated WebAssembly instances
**in parallel across CPU cores**, coordinating them with asynchronous
scheduling and message passing.

Its purpose is to provide robust multicore execution of WebAssembly **without
relying on the immature, poorly-supported wasi-threads / shared-memory
threading model**. Girder achieves parallelism the way the substrate actually
supports it well: independent instances, each single-threaded internally, run
concurrently on a multi-threaded async runtime — true multicore execution with
no shared linear memory and no atomics.

The actor model (mailboxes, supervision, capabilities) is the *structure*
Girder uses to organize that parallel execution. It is influenced selectively
by BEAM/Erlang, but Girder is not a BEAM clone and fault isolation is not its
reason for being — it is a valued property that falls out of running each unit
of work in its own instance.

Targets: Wasmtime 44.x · Component Model / WIT (interfaces only) · Tokio.

---

## 2. Goals

### 2.1 Primary Goals (ordered)

1. **Robust multicore Wasm execution** as a working alternative to wasi-threads
   / shared-memory threading.
2. **Scalable parallelism**: throughput scales near-linearly across physical
   *performance* cores — measured by a scaling sweep, not against
   `available_parallelism()` (heterogeneous SoCs / SMT make a flat
   logical-core target misleading; §17, §18).
3. **Async message-passing concurrency** above the Wasm substrate.
4. **Reusable orchestration infrastructure** for parallel/compute systems.
5. **Composable execution graphs.**

### 2.2 Valued Consequences (not primary objectives)

These come *for free* from the per-instance model and are kept, but MVP does
not over-invest in them:

- **Fault isolation** — a trap aborts one instance, not the runtime.
- **Supervised recovery** — restart of failed instances.
- **Capability-oriented structure** — explicit, scoped rights.

### 2.3 Non-Goals

Not a pthread/wasi-threads wrapper, distributed-Erlang clone, POSIX-process
emulator, shared-memory runtime, guest GC, or transparent distributed system.
Avoids shared **mutable** memory, guest-visible locks, TLS execution
semantics, synchronous cross-instance execution, hidden global state.

**MVP exception (consistent with the above):** Shared Immutable Regions
(§13.3) give trusted core-module actors shared **read-only** memory — no
atomics, no wasi-threads, no shared *mutable* memory. BEAM kept this same
shared-nothing copy tradeoff (§20).

**MVP non-dependency:** guest-observable component-model async (WIT
`stream`/`future`); host-side async only (§10.3).

---

## 3. Architectural Principles

### 3.1 Parallelism Through Isolated Instances, Not Shared-Memory Threads
The core mechanism. A `wasmtime::Store` is `Send`; N independent instances run
on N OS threads via a multi-thread Tokio runtime — genuine multicore execution
with zero shared memory and zero atomics **on the default component path**.
This is the wasi-threads alternative. It trades shared-memory zero-copy for a
threading stack that actually works (§6.4 states the resulting data-movement
cost honestly). The opt-in SIR mode (§13.3) adds shared **immutable** memory
for trusted read-only fan-out — still no atomics, no wasi-threads.

### 3.2 Instance Isolation First
Each actor executes in its own isolated instance; no cross-instance memory
access; all communication is explicit message passing. Isolation is the
mechanism that *enables* §3.1 — and yields fault isolation as a dividend.

### 3.3 Async Over Threads
Concurrency is modelled via async scheduling, not shared-memory
multithreading. Actors never observe thread/core/worker/migration.

### 3.4 Runtime-Owned Concurrency
*Host-managed* = **Girder-controller-managed**. The Wasm host provides only
infrastructure (instantiation, import resolution, memory access, component
wiring, capability exposure). Concurrency semantics belong to Girder.

### 3.5 Failure Isolation (consequence, not driver)
Actors are disposable; failure is expected; recovery is supervisor-managed.
Kept, but MVP supervision is minimal (§8).

---

## 4. Runtime Architecture

```
Girder Runtime
├── Scheduler            (placement, fairness, epoch-driven preemption)
├── Actor Controller     (per-actor host loop; hybrid driver)
├── Mailbox System       (two-lane bounded; reserved reply lane)
├── Supervision          (restart; spawn-spec persistence) [MVP: minimal]
├── Resource Manager     (budgets, ResourceLimiter, leases)
├── Shared Region Mgr    (SIR: shared-immutable; core-module only)
├── Capability Manager   (Managed mode only; absent in Unmanaged)
├── Transport Layer      (single-node local; cap-handle xlat in Managed)
├── Placement Engine     (MVP: least-loaded worker)
├── Observability         (counters + tracing spans)
└── Wasmtime Integration (pooling allocator, CoW, epochs)
```

---

## 5. Actor Model

### 5.1 Actor Definition

```
Actor = Wasm Instance
      + Mailbox (two-lane)
      + Execution Context (mode: Turn | Loop)
      + Identity (Incarnation + Name binding)
      + Capability Set
      + Supervision Metadata
      + Spawn Spec (persisted, for restart)
```

### 5.2 Actor Identity

- **`IncarnationId`** — random `u128` (or UUIDv7). Unique within the runtime,
  stable for one instance's life, opaque, non-memory-derived. **A restart
  produces a new `IncarnationId`.**
- **`ActorName`** — stable runtime-registry binding. Callers address by
  `ActorName`; the registry resolves to the current incarnation. A restarted
  actor keeps its name, is a new incarnation.

### 5.3 References, Monitors, Stale Detection

- **`ActorRef`** captures `(ActorName, IncarnationId)` at acquisition.
- A send via a stale `ActorRef` (name now bound to a different incarnation)
  fails with `StaleReference { name, expected, current }` — never silently
  retargeted.
- A **monitor** delivers `Down { name, incarnation, reason }` and
  `Restarted { name, old, new }`. Reply correlation (§6.2) is
  incarnation-scoped; a late reply from a dead incarnation is dropped.

### 5.4 Execution Model (Hybrid)

One host-side **actor loop** (one Tokio task per actor) drives every actor.
Modes differ only in fiber-stack lifetime; they share one scheduler, mailbox,
preemption path (§7.4), and supervision path — one branch + one budget knob,
not a second runtime.

- **Turn-based (default).** Guest exports
  `handle: func(msg: list<u8>, meta: message-meta) -> result<reply, actor-error>`.
  Host calls it per message via `call_async`; guest returns; loop repeats.
  Yield points: between turns + epoch preemption within a turn. **Stack
  released after each turn** → thousands of idle actors cost ~0 stack.
- **Long-running loop (opt-in).** Guest exports `run: func()`, imports async
  `recv: func() -> message` (suspends the fiber to the host loop). Yield
  points: each `recv` + epoch preemption. **Stack retained for actor life**;
  bounded by `max_resident_loop_stacks` (§10.4) — overflow fails spawn with
  `ResourceExhausted`.

- **SIR actors (core-module flavor, §13.3).** Core Wasm + custom host ABI +
  a shared-immutable memory-1 import instead of WIT exports. Driven by the
  *same* actor loop over a parallel core-module entry contract; turn/loop
  modes still apply.

Mode/flavor is in the Spawn Spec (component vs core-module; turn vs loop).
Restart is identical for all (§8.5).

### 5.5 Lifecycle

`CREATED → INITIALIZING → READY → RUNNING → WAITING → {FAILED → RESTARTING →
READY | STOPPING → TERMINATED}`. `RESTARTING` always transits through fresh
`INITIALIZING` with a new `IncarnationId`.

---

## 6. Mailbox System

### 6.1 Design
Per-actor **two-lane bounded** mailbox: a bounded **request lane**
(`mailbox_capacity`, FIFO within priority class) and a reserved-capacity
**reply lane** drained ahead of requests. Both async, cancellation-aware.

### 6.2 Message Structure
```
Message { source: ActorRef, destination: ActorName, correlation_id,
          message_type, payload, metadata, timestamp, lane }
```

### 6.3 Payload Types
Inline primitives · small structured messages · shared immutable buffer /
**SIR handles (§13.3)** · host-side stream handles (§10.3) · capability
references (§9) · Arrow IPC buffer handles · leased resource handles ·
serialized messages.

### 6.4 Large Payloads — the honest guarantee (the price of §3.1)

Choosing isolation over shared-memory threads has one cost, and Girder states
it plainly rather than hiding it:

- **Host-side: zero-copy.** Large payloads are `Arc`-backed handles; routing,
  requeue, fan-out, lease transfer never copy bytes.
- **Guest boundary: exactly one copy** — incurred only when guest code reads
  the bytes, materialized into that instance's linear memory at consumption —
  **or** avoided via a chunked streaming pull (a host import) where the guest
  copies bounded chunks and never holds the whole payload.

Arrow buffers are the worst case: keep heavy columnar scans host-side behind
guarded imports and pass *handles* between actors, not bytes. This boundary
copy is the inherent tax of robust multicore-without-shared-memory; the
streaming-pull path is the mitigation for the **default component path**.

**SIR exception (§13.3):** for large **read-only** datasets on the trusted
**core-module** path, the boundary copy is eliminated entirely via a Shared
Immutable Region — true zero-copy fan-out, the answer to the §19 query-engine
case. The component path remains shared-nothing. (BEAM copies messages too;
SIR is the faithful analogue of its sole zero-copy exception — §20.)

### 6.5 Overflow Policy (deadlock-free)
`send` is **non-blocking**: a full request lane returns `Err(MailboxFull)`;
sender chooses load-shed / retry-with-backoff / escalate. Replies use the
reserved reply lane and never block on request-lane pressure → the A→B/B→A
cyclic-backpressure deadlock is structurally impossible while honoring §13.2
budgets.

### 6.6 Cancellation
- **Mailbox-level:** queued / not-yet-delivered messages cancel cheaply;
  sender's correlation resolves to `Cancelled`.
- **Running-guest-level:** an executing turn cannot be safely unwound (no
  resumable Wasm trap). Cancel = *finish-and-discard* (default for bounded
  turns) or *trap + restart* via epoch deadline (turns exceeding their
  deadline, §8.4).

---

## 7. Scheduling

### 7.1 Responsibilities
Placement · fairness · async wake · work stealing · mailbox polling · timeout
handling · restart scheduling · backpressure observation.

### 7.2 Model
Above physical resources (Tokio pools; later NUMA/distributed). Actors never
observe placement. Mobility, where supported, occurs **only at yield points**
(§5.4) — never mid-fiber (the BEAM "migration at reduction boundary"
property).

### 7.3 Work Stealing
MVP optional; long-term required. Stealable unit = an actor task at a yield
point.

### 7.4 Preemption / Reduction Model (mandatory)

Wasm is not preemptible by default; without preemption one CPU-bound actor
starves its worker and parallel fairness is fiction. Girder **requires
`Config::epoch_interruption(true)`**: an epoch timer ticks; every *N* epochs
the fiber yields to Tokio and is re-scheduled. This is the reduction-count
equivalent — turns and `run` are chopped into bounded epoch-slices.

- `scheduler_latency` (§14.1) = yield→resume time, now well-defined.
- An epoch **deadline** detects hangs / logical deadlocks (Wasmtime alone
  cannot) → `DeadlineExceeded` (§8.4).
- **Fuel** (`consume_fuel`) is optional/orthogonal — deterministic CPU
  metering only (§13.2), never the primary preemption mechanism.

---

## 8. Supervision (minimal for MVP)

### 8.1 Trees
Hierarchical; supervisors may supervise supervisors.

### 8.2 Restart Policies
`ONE_FOR_ONE` (MVP) · `ONE_FOR_ALL` · `REST_FOR_ONE` · `ESCALATE` · `IGNORE`
(post-MVP policies as needed).

### 8.3 Constraints
Restart limits, exponential backoff, crash-loop prevention, failure telemetry.

### 8.4 Failure Taxonomy

| Class | Source | Notes |
|---|---|---|
| `Trap` | Wasm trap (`Err` from `call_async`) | Unrecoverable; instance discarded. |
| `ResourceExhausted` | `ResourceLimiter` / fuel / mailbox / spawn / stack budget | Pre-trap rejection or trap. |
| `DeadlineExceeded` | Epoch deadline (§7.4) | Hangs and logical deadlocks. |
| `SupervisorKilled` | Policy-driven / shutdown / (Managed revocation cascade) | Intentional. |

Normal return = `Completed` (not a failure).

### 8.5 Restart Semantics
Restart = discard the failed instance (linear memory + in-flight request-lane
messages lost) and re-instantiate from the **persisted Spawn Spec**:
`{ module_or_component_id, exec_mode, init_args, capability_grants, budgets,
supervisor }`. New `IncarnationId`; `ActorName` rebinds; monitors get
`Restarted`. Persistent actor *state* snapshots remain deferred (§15.2).
**Cross-node (S10):** the same restart-from-persisted-Spec model, pointed
at *another* node, is **supervised relocation** (`relocate_on_down`,
failure-driven via S9) — a fresh incarnation on a new node, no state
carried. Transparent live-state migration is an explicit anti-goal
(§2.3 / §15.2), not this.

---

## 9. Capability Model (two modes: Unmanaged | Managed)

What a "capability" guards — send, spawn, buffer-lease — are operations that
*must* be host imports regardless (only the host can cross the isolation
boundary; the irreducible floor). The two modes differ in whether the host
**checks a token** on those imports. Either way there is no ambient OS
authority (§11); capabilities are purely Girder-level inter-actor rights.

### 9.1 The Two Modes

- **`Unmanaged` (MVP default; the parallel-compute fast path).** **No
  host-side capability code at all** — no table, no enforcement, no hot-path
  lookup. The send/spawn/buffer imports are *unguarded*: they accept any
  well-formed request. "Capabilities" are a purely **guest-side structuring
  convention** (a library type the guest holds and disciplines itself with);
  the host never sees them. For **trusted** actor graphs — your own parallel
  compute kernels, query operators — where there is no adversary to enforce
  against.
- **`Managed` (opt-in; incremental).** A **host-side capability manager**:
  opaque `CapabilityId`s with a validity/ownership check on every guarded
  import, and — delivered incrementally — delegation (transport-mediated
  scope-narrowed child minting) and DFS revocation (`CapabilityRevoked` soft,
  or actor terminated `SupervisorKilled` hard). For **mutually-untrusted**
  actors (sandboxed plugins, multi-tenant) where least-authority must be
  *enforced*, not merely conventional.

### 9.2 What Each Mode Does and Does Not Give You

The Wasm **sandbox is mode-independent**: Wasmtime guarantees memory isolation
and fault isolation in *both* modes, for free. `Unmanaged` is still
memory-safe and fault-isolated — a buggy actor cannot read or corrupt
another's memory. What `Unmanaged` omits is only **inter-actor authority
control**: a buggy/hostile actor can send to, or spawn, anything. Acceptable
for trusted parallel compute (the primary goal, §2.1); precisely *not*
acceptable for untrusted plugins → use `Managed`.

| | `Unmanaged` | `Managed` |
|---|---|---|
| Host capability code | none | manager + enforcement |
| Hot-path overhead | zero | O(1) token check / guarded import |
| Memory & fault isolation | yes (Wasmtime) | yes (Wasmtime) |
| Inter-actor authority enforced | **no** (convention) | **yes** |
| Delegation / revocation | n/a | incremental |
| Use for | trusted compute kernels | untrusted / multi-tenant |

### 9.3 Portability Across Modes
Import *sets* differ (`send(dst,msg)` vs `send(cap,dst,msg)`), so components
are **not binary-portable** across modes. Mitigation: a thin **guest-side
capability library** that compiles tokens/checks to no-ops + unguarded imports
under an `Unmanaged` build, and to real `CapabilityId`s + guarded imports
under a `Managed` build → **source-portable, not binary-portable** (same
source, two build targets). This is the recommended contract.

### 9.4 Selection & Sequencing
Mode is fixed at **runtime construction** (operator choice); runtime-global
(per-subtree refinement deferred). **Delivery:** `Unmanaged` is the MVP
critical path — it is the zero-overhead parallel default and requires *no*
capability subsystem at all. `Managed` is opt-in and incremental (enforced
grants first, delegation/revocation later).

---

## 10. Wasmtime Integration

### 10.1 Baseline & Dependencies
```
wasmtime = "~44.0.1"   # features: component-model, async, pooling allocator
tokio    = "1"
```
`~44.0.1` admits `44.0.x` patch fixes. **`wasmtime-wasi` /
`wasmtime-wasi-io` are not MVP dependencies** — no `wasi:*` imports, no
`wasi:io` streams/poll. Re-add only if a future need imports `wasi:io`.
`Config` enables shared-memory + multi-memory **for the SIR mode only**
(§13.3); component/`Unmanaged` actors import no shared memory and the default
path stays shared-nothing.

`girder-transport` (§12, C1) is *serde + postcard + tokio* in the **default
build**. The C1 phase-3 **QUIC** transport adds `quinn` + `rustls` (ring,
pure-Rust) + `rcgen`, all `optional` behind the **off-by-default `quic`
cargo feature** (`girder-runtime`'s `quic` forwards into it). Not compiled
unless `--features quic`; the dep-minimal common path is byte-for-byte
unchanged. QUIC-TLS is wire substrate only — see the v0.9→v0.10 changelog
and spike S7 (`docs/S7-quic-transport.md`).

### 10.2 Component Model
Target: WIT + Component Model (interfaces only) — the default actor flavor.
The core-module lane is **no longer a mere fallback**: it is the first-class
home of SIR actors (§13.3) — trusted, custom-host-ABI, shared-read-only
compute. Two supported flavors, chosen per actor in the Spawn Spec.

### 10.3 Async — which async
MVP uses **host-side async**: Tokio futures behind custom `component::Linker`
imports (`recv`, guarded calls, streaming pulls) — stable in Wasmtime 44.
Guest-observable component-model async (WIT `stream`/`future`) is an explicit
MVP non-dependency (§2.3); §6.3 stream handles are host-mediated.

### 10.4 Instance Memory & Instantiation (enables §18)
Mandatory:
- **`Module`/`Component` vs `Instance` separation** — compile once, share
  immutably (`Send + Sync`); per-actor cost is instantiation only.
- **Pooling allocator** (`PoolingAllocationConfig`) with configured limits —
  cheap spawn/churn (§17), bounded total memory.
- **CoW memory init** (`memory_init_cow(true)`) — near-O(1) fresh
  instantiation on spawn/restart.
- **Fiber-stack accounting** — turn-based holds a stack only during a turn (N
  idle actors ≈ 0 stack); loop actors hold a stack for life, bounded by
  `max_resident_loop_stacks` + small pooled stacks. Overflow → `ResourceExhausted`.

---

## 11. Interface Model (replaces "WASI Position")

Girder uses the **Component Model / WIT purely as the typed interface layer**
between guest and host (the actor's `handle`/`run`/`recv` and Girder's guarded
imports). The **default** actor world imports **no `wasi:*` packages** — no
filesystem, sockets, clocks, random, or `cli/command` world.

**Amended in v0.9 (spike S5).** The stance is *no ambient OS authority*, not
*no host WIT*. A **typed** host WIT surface is admissible where it is a
justified, per-surface capability rather than ambient authority: `wasi:*`
interfaces used as explicit typed capabilities, and sibling substrates such
as `tvm:memory` (`~/git/tvm-wasm`, the planned §19.2 data-plane substrate —
complementary to SIR §13.3, see `docs/S5-tvm-wasm.md`). Minimal-by-default
holds: a world takes such imports only when the capability is needed, and
each is reviewed on its own merits. tvm-wasm integration **phases 1–4 are
built & gated** (milestone T1, IMPLEMENTATION.md): a `tvm-actor` world
imports `tvm:memory/{manager,bytes}`; the runtime owns one `SharedTvmHost`
cloned into tvm-flavored actors, so a region written by one actor is
readable by another (cross-actor data plane); a disk-backed `spill`/`load`
lifecycle lets a region outlive memory — the differentiator SIR (§13.3)
structurally cannot provide; tvm faults surface in **§8.4 vocabulary**,
**gracefully** — a tvm fault is never incarnation-fatal because
`SharedTvmHost` outlives the incarnation (a restart cannot remediate it,
contrast §13.2 where killing the actor frees its linear memory); and
region-to-region bulk movement (`copy-region`) skips guest linear memory
entirely; and a trusted **core-module raw-imports** flavor (S6-B; module
`tvm`, no canonical ABI, one host scratch copy; parallel to SIR, host-owned
per-actor region) is built & gated. Spike **S6** resolved the fast-path
question, and the **S6-C engine-config experiment** has now been run
(committed regression test `s6c_engine_config_experiment`): a single
unified engine satisfies both Girder (epoch §7.4, SIR `SharedMemory`,
pooling) and tvm imported-region (`memory_may_move(false)`, multi-memory,
custom page sizes) — no separate engine, no SIR regression, preemption
intact. **S6-C is built & gated** (T1 phase 6): an `ImportedRegion`-backed
core-module actor, host-filled, the guest XOR-reduces it in place — true
zero-copy, parallel to SIR. The `memory_may_move(false)` (+ multi-memory
+ custom-page-sizes) **perf tuning is now applied to `GirderEngine`**
(experiment-de-risked; full suite green across every flavor) so hot loops
over imported regions get base-pointer LICM; `examples/tvm_zerocopy` is
the observed artifact — `docs/S6-tvm-fast-path.md`.

Consequences:
- **No ambient OS authority by default** → §9 capabilities remain pure
  Girder constructs; the v0.2 WASI-reconciliation tension is gone. A world
  that opts into a typed host WIT surface scopes that authority explicitly.
- **WASIp1 is irrelevant** — it was never a target; it is the threading model
  Girder *replaces* (§1, §2).
- Async `recv` / guarded imports are custom host functions on
  `component::Linker` with async support (no `wasi:io`).

### 11.1 Determinism — scoped precisely
Guaranteed: **per-mailbox FIFO within a priority class**, and **deterministic
guest computation given fixed inputs and no nondeterministic imports**. With no
`wasi:clock`/`wasi:random` in the actor world, residual nondeterminism is
global message arrival order (explicitly **not** ordered across actors —
impossible under multi-thread Tokio + work stealing) and float NaN bits.
Downstream systems must not assume a globally deterministic substrate.
Post-v0.9 (§11): this guarantee is **per-world conditional** — it holds for
worlds whose imports are deterministic; a world that opts into
`wasi:clock`/`wasi:random` (or any nondeterministic host WIT) forfeits it
*for that world only*. The default world is unchanged and still deterministic.
A pure data substrate like `tvm:memory` (S5) does not affect it.

---

## 12. Transport (single-node, MVP)
In-process routing. Resolves `ActorName` → current incarnation, enforces lane
selection (§6.1), applies non-blocking overflow (§6.5), and (in `Managed` mode
only) performs capability-handle translation on delegation (§9). Distributed
transport (TCP/QUIC/WebTransport) is **not** MVP; the name/incarnation
indirection is designed so distribution needs no redesign.

---

## 13. Resource Management

### 13.1 Ownership
Exclusive · leased · **shared-immutable (realized by SIR, §13.3)** ·
supervisor-owned · runtime-owned.

### 13.2 Budgeting
Linear memory (`ResourceLimiter`) · fiber-stack (`max_resident_loop_stacks`) ·
optional CPU (fuel, §7.4) · mailbox limits · spawn limits · restart limits ·
buffer/lease quotas · (Managed) delegation-graph size · SIR count & total
shared bytes (§13.3). Breach → `ResourceExhausted`.

### 13.3 Shared Immutable Regions (SIR) — MVP zero-copy mode

**Purpose.** Eliminate the §6.4 boundary copy for large **read-only**
datasets (Arrow/columnar) fanned out to many actors computing in parallel —
the §19 query-engine case. SIR is the concrete realization of the
"shared-immutable" ownership model (§13.1); BEAM's reference-counted-binary
mechanism is the direct precedent (§20).

**Mechanism.** A SIR is a `wasmtime::SharedMemory` exposed to consumer actors
as a dedicated **second linear memory** (multi-memory: memory 0 = private
per-instance, memory 1 = the shared region). It is **core-module only** — the
component model has no cross-instance shared linear memory — so SIR actors are
core Wasm with a custom host ABI, not WIT components, driven by the same actor
loop (§5.4).

**Lifecycle (write-once).** Allocate → a single trusted *producer* fills it →
**seal** (no further writes) → publish a `SharedRegionId` → grant to consumers
via the Spawn Spec, which wires the `SharedMemory` as their memory-1 import.
`Arc`-refcounted host-side; freed when no consumer holds it.

**No atomics, no wasi-threads.** Parallelism remains Girder's host scheduler
across instances; SIR uses the shared-memory *type* only — never atomics,
never guest thread spawning. Consistent with the precise §2.3 non-goal
(shared **mutable** memory).

**Honest limitations (the price of this mode):**
1. **Cooperative immutability, not engine-enforced.** Wasm linear memory has
   no per-region read-only attribute; the engine cannot block a write to
   memory 1. Immutability is a trust-boundary contract (same philosophy as
   `Unmanaged`, §9). A buggy writer corrupts the shared bytes **for all
   readers**.
2. **Confined fault domain, not a sandbox escape.** A bad write damages only
   the shared region's bytes — never host memory or another actor's *private*
   memory. Fault isolation degrades from *total* to *private-memory isolated;
   shared region is shared-fate*.
3. **Splits the actor model.** SIR actors are a distinct core-module flavor,
   doubling the Wasmtime-integration/test surface. Use SIR only where the
   zero-copy win justifies it.
4. **Requires shared-memory enabled in `Config`** (§10.1); the default
   component path stays shared-nothing (§3.1).

---

## 14. Observability

### 14.1 Metrics (MVP)
Actor counts per state · mailbox depth per lane · `scheduler_latency`
(yield→resume) · restart counts by failure class · resource usage · message
throughput · **core/worker utilization & parallel speedup** (primary-goal
metric) · crash telemetry · capability grant/revoke counts (Managed).

### 14.2 Tracing
MVP: structured spans on `correlation_id` + actor/incarnation ids. Full causal
message-lineage/ancestry graphs are **deferred** (§15.2); MVP records enough
span context to reconstruct lineage offline.

---

## 15. MVP Scope

### 15.1 Requirements
**Core:** registry (`ActorName`→incarnation), two-lane mailbox,
epoch-preemptive async scheduler, Wasmtime integration (pooling + CoW),
lifecycle, failure taxonomy + minimal `ONE_FOR_ONE` supervisor with persisted
Spawn Spec.
**Execution:** many isolated instances running in **true multicore parallel**;
spawning; turn-based **and** opt-in loop actors; **two actor flavors**
(component default + core-module SIR); request/reply with incarnation-scoped
correlation; supervised restart with new incarnation ids.
**Data:** SIR zero-copy read-only fan-out for trusted core-module actors
(§13.3).
**Capabilities:** `Unmanaged` mode (zero host capability code) is the critical
path / default; `Managed` mode (host manager) opt-in and incremental.
**Infra:** Tokio multi-thread runtime; single-node transport; bounded two-lane
mailboxes with non-blocking overflow; metrics + spans incl. parallel-speedup.

### 15.2 Deferred
Distributed clustering *(transparent half — gossip / quorum /
location-independent naming — is **anti-goal-adjacent** §2.3, not a
backlog item; the in-scope half, an **explicit opt-in failure detector**
`join_membership`/`monitor_membership` with a per-peer Up/Suspect/Down
view driving `PeerDown`/`relocate_on_down`, is **done**, spike S11)* ·
transparent live-state migration *(an explicit **anti-goal** §2.3, not a
backlog item — see S10; the in-scope **supervised relocation**
`relocate_on_down`, respawn-from-Spec on another node with no state
transfer, is **done**)* · hot reload ·
cross-node supervision *(remote **restart / `link` / supervision-trees**
— note: cross-node **observation** is **done**: peer-loss `PeerDown` via
`monitor_peer` (spike S8) and per-remote-actor `MonitorEvent` via
`monitor_remote` (spike S9); cross-node **relocation** done (S10); only
remote **control** — `link`/trees, i.e. transparent distribution (§2.3)
— remains deferred)* · shared-**mutable**-memory / wasi-threads execution ·
network-transparent messaging ·
guest-visible threads · cross-instance GC · persistent actor state snapshots ·
full message-lineage graphs · guest-observable component-model async ·
per-subtree `CapabilityMode` · `Managed`-mode delegation/revocation delivery ·
control plane as a wasm actor *(single-node factoring of the **cold**
control plane into a wasm control-actor; the hot data plane stays native
and **runtime-in-wasm is an anti-goal**. **Done (spike S12):** a wasm
control-actor both *advises* — governs restart-vs-escalate, class-aware,
across all supervisor flavors (`Runtime::set_control_actor`) — and *acts*:
external `stop_actor`/`restart_actor` plus the `girder:host` pass-through
it imports and calls to drive **one-for-all** and **rest-for-one** (group
topology in the wasm policy; the runtime stays flat one-for-one), reads
live topology via `ctl.is-up` (runtime-info), is **hot-swappable** at
runtime, acts **proactively** on a `set-timer` cadence (a host-driven
`tick`), **notifies** actors (`deliver`), and **creates** actors from
registered templates (`instantiate`). The `girder:host` surface
(restart/stop/is-up/set-timer/deliver/instantiate) is fully realized.
**Deferred:** anything cross-node (that is C1, §2.3))*.

---

## 16. Crate Layout
**MVP (4 crates):**
```
girder-core      // ActorName, IncarnationId, ActorRef, Message,
                 // CapabilityId, failure taxonomy, budgets
girder-runtime   // scheduler, hybrid actor loop, mailbox, supervisor,
                 // capability manager (Unmanaged/Managed), transport
girder-wasmtime  // Config (epochs, pooling, CoW, shared-mem/multi-mem),
                 // instantiation, WIT worlds + core-module SIR path,
                 // custom async host imports
girder-cli       // operator entry point
```
**Post-MVP split:** scheduler / mailbox / supervisor / transport /
capabilities / observability / wit extracted as interfaces stabilize.

---

## 17. Initial Benchmarks
**Parallel speedup vs core count** (primary goal validation) · parallel
map/reduce · message throughput · per-lane mailbox contention · actor spawn
rate (validates §10.4) · restart throughput · scheduler fairness (validates
§7.4) · buffer-lease overhead · (Managed) delegation/revocation cost ·
**SIR zero-copy fan-out vs boundary-copy** (validates the §13.3 win).

**Methodology.** Report parallel speedup as a *sweep* (1, 2, 4, …, N
workers), not a single 1-vs-N number, and judge it against **physical
performance cores** — not `available_parallelism()`. On heterogeneous SoCs
(Apple P+E) or SMT hosts the latter over-counts CPU-bound throughput and
makes a flat "ideal = logical" target misleading; the sweep shows the true
saturation point. (Observed: near-linear to the performance-core count, then
flattening — that flattening is hardware, not software serial overhead.)

---

## 18. Success Criteria
Girder MVP succeeds when:
- **Throughput scales near-linearly across physical performance cores** under
  parallel map/reduce — judged by a scaling sweep, not a fixed "ideal =
  logical-core count" (heterogeneous SoCs / SMT make that misleading, §17);
  the default component path requires no shared memory or wasi-threads
  (primary goal). SIR is opt-in (§13.3).
- A single CPU-bound actor cannot starve its worker (epoch preemption, §7.4).
- Thousands of isolated actors run within pooling/stack budgets (§10.4).
- Failures stay isolated and correctly classified (§8.4); minimal supervision
  recovers actors via fresh incarnations from persisted Spawn Specs (§8.5).
- No cyclic-backpressure deadlock under churn (§6.5).
- Scoped determinism of §11.1 holds.
- `Unmanaged` capability mode adds zero host overhead and is the default;
  `Managed` mode, when selected, enforces inter-actor authority unforgeably,
  with source-portable actor code across modes (§9.3).
- SIR delivers measurable zero-copy read-only fan-out for trusted core-module
  actors (no boundary copy, no atomics, no wasi-threads) with confined
  shared-fate; the default component path stays shared-nothing (§13.3).

---

## 19. Long-Term Vision

### 19.1 Substrate
A reusable multicore execution substrate for parallel compute, query execution
engines, stream processing, sandboxed plugin systems, resilient orchestration,
agentic runtimes, and edge execution — aligned with WebAssembly isolation,
capability-oriented structure, portable runtimes, and the scoped determinism of
§11.1, rather than retrofitting POSIX/wasi threading onto WebAssembly.

### 19.2 Two-Plane Data-System Pattern (prescriptive)

Data-intensive systems on Girder (query engines, stream processors, stores)
**must** split into two planes — the architecture every production BEAM
database (CouchDB, Riak, Mnesia, RabbitMQ) independently converged on. This is
prescriptive build guidance, not aspiration:

- **Control plane → actors.** Operator/stage orchestration, parallelism
  scheduling, sharding & placement, backpressure, fault isolation,
  supervision, distribution. Girder's primary strength (§2.1) — where the
  actor model earns its keep.
- **Data plane → off the message path.** Bulk records / columnar batches /
  scan buffers live in host-side `Arc` buffers (§6.4) and **SIR** (§13.3);
  heavy scans run host-side behind guarded imports. Actors exchange
  *handles*, never bulk bytes.

**Anti-pattern:** routing bulk data through mailboxes as payloads. The §6.4
boundary copy then dominates — the same mistake as shipping large terms
between Erlang processes instead of using binaries / `persistent_term` / NIFs.

**Why this is a strength, not a workaround.** BEAM's data-plane escape is the
NIF — native code that, if buggy, segfaults the *entire node*. Girder's is
SIR: a bad write is confined to that region's bytes, no node-kill, private
memories still isolated (§13.3, limitation 2). Girder inherits BEAM's proven
two-plane database architecture with a strictly better-isolated data plane.

---

## 20. Appendix: Prior Art — BEAM's Message-Copy Model

Validates §2.3, §6.4, and §13.3. **BEAM does not avoid the cross-isolation
copy — it makes the same tradeoff Girder does**, and SIR is the faithful
analogue of BEAM's one zero-copy exception.

- **BEAM copies messages.** Each process has a private heap; `send`
  deep-copies the term into the receiver's heap (shared-nothing, like our
  per-instance linear memory). The copy is the deliberately-chosen price of
  independent per-process GC and fault isolation — not a defect BEAM solved.
- **Precedent for §2.3.** BEAM shipped experimental *shared-heap* /
  *hybrid-heap* variants to eliminate the copy; they were abandoned for
  reintroducing global GC coordination and breaking isolation. Our "no shared
  **mutable** memory" non-goal repeats a lesson BEAM already learned.
- **BEAM's one exception = refc binaries.** Binaries >64 B are off-heap,
  immutable, reference-counted; `send` copies only the small handle (ProcBin),
  sharing the payload by reference; sub-binaries are offset/length views.
  (≤64 B binaries are copied — BEAM also says "keep small messages small".)
- **Closest SIR analogue = `persistent_term`.** Returns the term to the reader
  **without copying** — zero-copy read of shared immutable data; write-once /
  write-rarely, read-by-many, expensive to mutate. SIR's exact contract
  (§13.3 lifecycle).
- **Girder already mirrors it.** `Arc`-backed buffer handles (§6.4) ≈ ProcBin;
  shared compiled `Module`/`Component` (§10.4) ≈ BEAM's shared, never-copied
  literal/code pool; **SIR (§13.3) ≈ a refc binary the Wasm guest can
  address**.
- **The real difference is address space, not algorithm.** BEAM processes
  share the VM's single OS-process address space, so a shared refc binary is
  directly dereferenceable by the consumer's code. Wasm enforces address-space
  isolation in the memory model, so host-held bytes are unreachable by guest
  code → the residual boundary copy. SIR recovers BEAM's trick by mapping the
  shared immutable bytes *into the consumer guest's addressable space*
  (memory-1). The only gap: BEAM enforces binary immutability via the
  language/VM; SIR's is cooperative (Wasm has no read-only linear memory —
  §13.3, limitation 1). Same optimization, weaker enforcement — the cost of a
  stricter isolation boundary.

| Data | BEAM | Girder |
|---|---|---|
| Small messages | copied (per-heap) | copied (per-instance) — same tradeoff |
| Large immutable data | shared by ref (refc binary) | `Arc` handle host-side; **SIR** for guest-addressable zero-copy |
| Immutability enforcement | language / VM | cooperative trust boundary (SIR) |

**Conclusion:** Girder reproduces BEAM's actual model rather than
underperforming it. The plain message copy is the same conscious tradeoff;
SIR is the faithful adaptation of BEAM's sole zero-copy mechanism to Wasm's
harder isolation boundary.
