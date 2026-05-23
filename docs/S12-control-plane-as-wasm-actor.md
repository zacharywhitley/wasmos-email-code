# S12 — control plane as a wasm actor (BUILT & gated, incl. the acting control plane)

A **new** design spike, not one of the pre-existing `IMPLEMENTATION.md`
rows. It was surfaced by the sibling **`~/git/webassembly-component-orchestration`**
project, whose orchestrator runs its *own logic inside a wasm component*
and reduces the native host to a tiny capability pass-through
(`compose:host` = `runner`/`invoker`/`runtime-info`). The question: can
girder follow the same design — implement the runtime in wasm and make
the native host a lightweight pass-through? Like S4–S11 this began as a
**decision and a scoped plan**; it is now **built**, in two arcs: **D5** —
a wasm control-actor *advises* (governs restart-vs-escalate, class-aware,
across all supervisor flavors); and **#2a/#2b** — the control plane *acts*
(external `stop_actor`/`restart_actor`, then the **`girder:host`**
pass-through so a wasm control-actor *drives* **one-for-all**). Throughout,
the hot data plane stays entirely native. Section refs (§) → `DESIGN.md`.

## The reframing: control-plane-in-wasm ≠ runtime-in-wasm

"Implement the runtime in wasm" splits into two very different things:

1. **Runtime-in-wasm** — a wasm component that itself *instantiates and
   preempts other wasm*. This needs Wasmtime-inside-wasm (interpreter,
   no JIT in the sandbox) and destroys the two things that justify a
   native runtime at all: **epoch/fuel preemption** (one wasm component
   cannot preempt another — only the engine can) and the
   isolation/throughput of native instantiation. **Anti-goal / out of
   model** for girder. The orchestrator reached the *same* conclusion
   from the other direction and wrote it down: *"only a native runtime
   can own a wasm engine. That's this package's entire reason to exist"*
   (`compose:host` README). The data plane is irreducibly native.
2. **Control-plane-in-wasm** — the supervision / placement / membership
   *decision* logic runs as a wasm component (itself a girder actor);
   the native host stays a **microkernel** that owns the engine,
   preemption, mailboxes, the reactor, and transport. This is the
   honest, in-discipline half, and it is the faithful analogue of
   `compose-core`-in-wasm + `compose:host`. **S12 scopes only this.**

## What exists / the precise gap

- Girder **already** does "logic in wasm, host provides capability" — for
  the *application*: actors are wasm components, `girder:actor/host` is
  the import they call. So the pattern itself is proven in-tree.
- But that split today is **application-only**. Everything *about running
  actors* — both mechanism *and* policy — is native Rust in
  `girder-runtime`: the supervisor loop, restart/backoff (§8.3),
  placement / `relocate_on_down` (S10), the membership state machine
  (S11). The *policy* is baked into the native host.
- The gap S12 names: those **policy decisions are not host-agnostic, not
  hot-swappable, not sandboxed/replayable as a unit**, and they make the
  trusted native core larger than it needs to be. There is no
  `girder:host` pass-through world (the analogue of `compose:host`'s
  `runner`/`invoker`/`runtime-info`) and no `girder:control` world a
  control-actor would export.

The gap is **factoring the control plane out of the native host into a
wasm actor** — *without* touching the data plane. Nothing more.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| **D1** | **Split mechanism (native, stays) from policy (movable); only the policy plane is in scope. Runtime-in-wasm is an anti-goal.** Mechanism = engine ownership, component instantiation, epoch/fuel preemption, the mailbox queues, the Tokio reactor, the C1 transport. Policy = supervision strategy, restart/backoff, placement/relocation, membership transitions. | Only a native runtime can own the engine and preempt (the orchestrator's own irreducible finding). The data plane is girder's *reason to be native* and where its perf + fault-isolation live; pushing it into wasm would make it an interpreter-in-a-sandbox. Faithful to `compose:host`'s "instantiation is irreducibly host-side". |
| **D2** | **Draw the line by *frequency*, not by subsystem: cold/coarse decisions may cross the wasm boundary; the hot/fine path stays native.** Cross-OK (cold): on-child-exit decision, on-peer-down, restart-vs-escalate, placement, membership tick — they fire on failure/topology change, *rarely*. Native (hot): per-message mailbox enqueue/dequeue, per-turn scheduling, message routing — *constant*. | This is the **one place girder differs from the orchestrator**. The orchestrator can put *all* its logic in wasm because every operation it does (validate, compose, exec) is coarse and infrequent — the boundary cost is noise. Girder has a hot path it does not; taxing the hottest loop with a boundary crossing per message regresses the core value for no measured need (§18). The control plane is cold by nature, so the cost lands where it is cheap. |
| **D3** | **Two new WIT contracts mirroring `compose:host`. `girder:host`** (the pass-through the microkernel implements): `instantiate`/`terminate` an actor instance, `deliver` a control directive, `set-timer`, `runtime-info`. **`girder:control`** (the world the control-actor exports): `on-child-exit(child, class) -> decision`, `on-peer-down(node)`, `tick`. Everything with a standard-WASI analogue (clocks, random, fs, net) comes from `wasi:*` exactly as `compose:host` does — **not** redeclared. | Smallest irreducible surface; substitutability is the payoff (`compose:host`'s stated goal: any embedder implementing the host world + standard WASI can run the *same* control logic). Keeps `girder-core` dep-free — the contract lives at the runtime seam, not in core, exactly as the C1 node-scoping does. |
| **D4** | **The control-actor is itself a girder actor — but the root is bootstrapped *natively* (microkernel, not zero-kernel).** "The supervisor is a process" (BEAM) made real, one level up: the host shrinks to engine + scheduler + reactor + `girder:host` and **spawns the root control-actor natively**; that root cannot be supervised by a peer (chicken-and-egg). | Honest about bootstrapping: the native runtime does **not** vanish, it becomes a *microkernel*. Matches BEAM (native kernel + application controller above it) and the orchestrator precisely (`hosts/wasmtime` shrank to engine + `compose:host` impl; the brains moved up into `compose-core`-in-wasm). |
| **D5** | **Smallest gated increment (when/if greenlit): move *one* policy decision — supervision restart-vs-escalate — into a wasm control-actor, leaving everything else native.** Define the minimal `girder:host` + `girder:control`, a control-actor fixture exporting `on-child-exit -> {restart \| escalate}`, and a native shim that routes a child trap to it and *executes* the returned decision. **Gate** `c12_wasm_supervisor_restart_decision`: a faulty child traps; the **wasm** control-actor (not native code) returns `restart` up to the limit then `escalate`; the native host carries it out; observable behaviour is identical to today's native supervisor. | Same gate shape as every S-series increment; the assertion is precisely the *new* power — *a wasm component made a supervision decision the host executed* — at minimal surface. The coldest, simplest decision proves the seam end-to-end while the hot path and all other policy stay native. If the seam proves out, placement (S10) and membership (S11) follow the same shape; if not, nothing else moved. |

## Deliberate omissions (deferred / anti-goal — explicit)

| Item | Status | Why |
|---|---|---|
| **Runtime-in-wasm / wasm instantiating + preempting wasm** | Anti-goal (D1) | Only a native runtime can own the engine; kills epoch-preemption fairness and native-instantiation perf. The orchestrator's own conclusion. |
| **Hot-path policy in wasm** (per-message routing, per-turn scheduling) | Out of scope (D2) | Boundary cost on the hottest loop in the system; no measured need (§18). The line is drawn by frequency. |
| **Whole-control-plane migration in one step** (supervision + placement + membership at once) | Deferred | D5 moves *one* decision; the rest follow the same shape *only if* the seam proves out. |
| **Live policy hot-swap / multiple competing control-actors / per-subtree control policy** | Deferred | Genuine wins of the pattern, but they all need the seam to exist first. |
| **Distributed control plane** (a control-actor driving *remote* nodes' mechanism) | Anti-goal-adjacent | §2.3; that is past the C1 boundary S11 closed. S12 is **single-node** control-plane factoring only. |

## Status

**RESOLVED → BUILT & gated, including the *acting* control plane.** The
reframing (D1) and the decisive frequency line (D2) are banked; the
advising control plane (D5) and the acting control plane (#2a/#2b) are
implemented and gated (seven `c12_*` gates). D5 landed in three gated
steps:

- **D5a** (`feat(s12/d5a)`) — `wit/control.wit` (world `control`:
  `on-child-exit(child-exit{name, failure, restarts}) -> decision`),
  the `control-actor` fixture (a stateless bounded-restart policy; limit
  via `init` args; `supervisor-killed` always escalates), and the
  `girder-wasmtime` seam (`bind_control` + `ControlActorInstance` +
  `ControlDecision`; empty linker, `()` store data, always-yield epoch
  deadline because trusted cold-path code is not deadline-killed). Gate
  `c12_control_actor_decides` proves the wasm component returns the
  decision in isolation.
- **D5b** (`feat(s12/d5b)`) — `Runtime::set_control_actor` installs one
  shared control-actor; `supervise()` gains an `Option<ControlHandle>`
  and, on a child failure, asks `on_child_exit(name, class, restarts)`
  for the decision (fail-safe: any control error escalates). Gate
  `c12_wasm_supervisor_restart_decision` sets the **native** limit to
  1000 but the **wasm** policy limit to 2, so `Down` after exactly two
  restarts proves the *wasm* decision — not the native limit — is
  authoritative.
- **D5c** (`feat(s12/d5c)`) — the *payoff*: policy the native flat,
  class-blind `restart_limit` structurally **cannot** express. The
  control-actor policy becomes class-aware (traps retryable up to the
  limit; `resource-exhausted` / `deadline-exceeded` / `supervisor-killed`
  escalate at once); `faulty-actor` gains an `oom` path
  (`FailureClass::ResourceExhausted`). Gate `c12_class_aware_policy`: one
  control-actor governs two actors with the native limit set high (50) —
  traps go `Down` after exactly 2 restarts, a resource blowout after 0.
  Different outcomes per `FailureClass` from one policy is precisely the
  thing a single native knob cannot do. Full `ci-local` ALL GREEN
  (default + `--features quic`).

**Smaller than the label (a genuine D3 finding).** D3 proposed *two* new
WIT worlds — `girder:host` (instantiate/terminate/deliver) **and**
`girder:control`. D5 needed **only `girder:control`**: restart-vs-escalate
is a *decision*, and the host already owns instantiation, so the
control-actor never had to *act*, only *choose*. The `girder:host`
pass-through is therefore deferred to the first increment where the
control plane must **drive mechanism** (e.g. placement: "spawn this on
that node"), not merely advise it. The host stays the owner of the
restart count (it needs it for backoff), which also makes the
control-actor a **stateless** policy function — per-child correct for
free (D2).

**All supervisor flavors covered.** `set_control_actor` initially governed
only the *component* supervisor; that consistency gap is now closed — a
shared `supervisor::should_escalate` helper routes the decision for the
component, SIR, raw-tvm, imported-tvm, and shared-raw-tvm supervisors
alike (gate `c12_control_governs_sir_supervisor` proves it on the
non-component SIR path: native limit 50 but wasm policy limit 2 ⇒ `Down`
after exactly 2 restarts).

**The control plane *acts* — external control + `girder:host` (#2a/#2b).**
Until now the control plane only *advised* (decide restart/escalate).
Letting it *act* needed a primitive the runtime never had: stopping or
restarting an actor from *outside* its own supervisor
(`FailureClass::SupervisorKilled` was defined but never produced). Built
in two steps, then the inversion:

- **#2a** `Runtime::stop_actor(name)` — cooperative terminal stop
  (per-binding stop flag in the registry + mailbox close → the supervisor
  maps the completion to a non-restartable `SupervisorKilled`); all
  flavors; gate `c12_stop_actor_supervisor_killed`. **#2b-i**
  `Runtime::restart_actor(name)` — cycle an incarnation (deliberate, no
  backoff / limit charge), via a generalized registry *signal*
  (none/stop/restart) and a shared `rebind` helper; gate
  `c12_restart_actor_cycles_incarnation`.
- **#2b-ii** the **`girder:host` pass-through** (`wit-control/`, interface
  `ctl.restart`/`ctl.stop`): the control-actor now *imports* it and
  *calls* it. The host impl routes through a `ControlDriver` to
  `restart_actor`/`stop_actor` (a **sync** import — a fast, non-blocking
  registry call, so no fiber and no re-entrancy hazard while a supervisor
  holds the control lock). Gate `c12_one_for_all_restarts_siblings`: a
  control-actor configured with group `{a,b,c}`; crashing **only `a`**
  restarts healthy `b` and `c` too — provable only if the wasm
  control-actor drove the host. The **group topology lives in the wasm
  policy**; the runtime stays flat one-for-one — the strongest statement
  of S12 (supervision *topology* in wasm).
- **#2c** rounds `girder:host` toward the D3 surface with **runtime-info**
  (`ctl.is-up(name)`): the control-actor *reads* the live topology, not
  just drives it. Gate `c12_policy_queries_liveness` — a `requires=dep`
  policy escalates instead of restarting when a dependency is down.
- **#2d** **rest-for-one**: a second group strategy in the wasm policy
  (`strategy=rest-for-one` over the ordered group restarts only the failed
  member's *successors*). Gate `c12_rest_for_one_restarts_successors`.
- **#2e** **live policy hot-swap**: supervisors read the control *slot*
  per failure (not a clone captured at spawn), so `set_control_actor`
  replaces the policy for already-running actors. Gate
  `c12_control_actor_hot_swap` (swap `limit=10`→`limit=1` mid-run; the
  running actor then escalates).
- **#2f** **`set-timer`** — the first *proactive* (non-reactive) path. The
  control-actor requests a cadence in `init` (`host.set-timer`); the
  runtime drives its `tick` export on that interval (a background task per
  control-actor, aborted+respawned on hot-swap so at most one runs). The
  requested interval rides in the control store data — `set_timer` records
  it, the runtime reads it post-init (`requested_timer`), so no shared
  cell and no task spawned re-entrantly from inside the wasm call. Gate
  `c12_proactive_tick_restart`: a never-failing actor is restarted purely
  by the timer (`tick` → `host.restart`), then a no-timer hot-swap stops
  it. This is the control plane acting on a schedule (rolling restarts,
  health sweeps), not just on failure.
- **#2g** completes D3's `girder:host` surface: **`deliver`** (the control
  plane sends a fire-and-forget message to an actor — gate
  `c12_control_delivers_message`: crashing only `trigger` makes `victim`
  trap from a delivered message) and **`instantiate`** (it *creates* an
  actor from an operator-registered `SpawnSpec` template — gate
  `c12_control_instantiates_from_template`: a `standby` the test never
  spawned comes into being). `instantiate` reuses one shared
  `spawn_component`; the driver holds a **`Weak`** to the control slot so
  an instantiated actor is control-governed *without* a `Runtime`↔control
  Arc cycle. `girder:host` is now `restart`/`stop`/`is-up`/`set-timer`/
  `deliver`/`instantiate` — fully realized.

**On the D3 finding, revisited.** D5 showed `girder:host` wasn't needed to
*decide*; the finding still stands that one-for-all could be expressed by
a richer *return value* without the import. The faithful **inversion**
(the control-actor *calls* `girder:host`) was chosen deliberately for #2b,
realizing the second WIT world D3/D4 envisioned — value (the true
"control plane drives mechanism") over minimalism, an explicit call.

**Scope, held honestly:** S12 is **single-node, control-plane-only**: the
hot data plane (message routing, per-turn scheduling) never crosses the
boundary, and `girder-core` / `girder-transport` are **untouched** (the
seam lives in the runtime, like C1 node-scoping). The **C1 distributed
track remains closed** (S11) — S12 is a different axis and does **not**
reopen distribution. D3's `girder:host` surface is now **fully realized**;
the only remaining S12-adjacent directions are genuinely new scope (a
*distributed* control plane is C1/§2.3; richer policies are the user's to
write). The standing operator-side gap is still **A1** (green CI on a real
runner).
