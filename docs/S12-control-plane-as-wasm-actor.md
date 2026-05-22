# S12 — control plane as a wasm actor (scoped: decision not code — NOT built)

A **new** design spike, not one of the pre-existing `IMPLEMENTATION.md`
rows. It was surfaced by the sibling **`~/git/webassembly-component-orchestration`**
project, whose orchestrator runs its *own logic inside a wasm component*
and reduces the native host to a tiny capability pass-through
(`compose:host` = `runner`/`invoker`/`runtime-info`). The question: can
girder follow the same design — implement the runtime in wasm and make
the native host a lightweight pass-through? Like S4–S11 this is a
**decision and a scoped plan, *not code***; unlike them it is **not yet
greenlit to build** — it is a forward architectural option *banked at
the design-decision stage*, parked behind a go decision. Section refs (§)
→ `DESIGN.md`.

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

**RESOLVED → SCOPED (decision + plan, NOT built, parked behind a go
decision).** Unlike S7–S11, this spike is *not* implemented and *not* on
a milestone — it is a forward architectural option, banked at the
design-decision stage, surfaced by the sibling orchestrator's
`compose:host` pattern.

- The reframing is recorded: **control-plane-in-wasm (in scope) vs
  runtime-in-wasm (anti-goal, D1)** — the orchestrator's "only a native
  runtime can own a wasm engine" finding holds for girder identically,
  and harder, because of epoch preemption.
- The decisive design line is the **frequency split (D2)**: girder's
  *cold* control decisions can move to wasm cheaply; its *hot* data path
  (which the orchestrator has no analogue of) stays native. This is the
  single judgement that makes the pattern fit girder rather than fight
  it.
- The plan is fully scoped to the **smallest gated increment (D5)** —
  one supervision decision behind two minimal WIT worlds — with the same
  gate shape as S7–S11, but **no code has been written**.

The **C1 distributed track remains closed** (S11, by decision); S12 is a
*different axis* — single-node factoring of the control plane — and does
**not** reopen distribution. `girder-core`, `girder-transport`, the
runtime data plane, and the C1 work are all **untouched**. Implementing
D5 awaits an explicit go decision; the standing operator-side gap is
still **A1** (green CI on a real runner).
