# S10 — actor "migration" (resolved: the spike reframes the question)

Resolves design spike **S10** from `IMPLEMENTATION.md`. Like S4–S9 this
is a *decision and a scoped plan, **not code***. Its primary deliverable
is a **reframing**: "migration" as usually meant is the §2.3 non-goal and
is doubly blocked; the honest in-scope primitive is something narrower
and BEAM-consistent. Section refs (§) → `DESIGN.md`. Builds on the S8/S9
observation substrates (`monitor_peer`/`monitor_remote`).

## The spike's finding: "migration" splits into a non-goal and a primitive

"Migrate an actor to another node" conflates two very different things:

1. **Transparent live-state migration** — move a *running* actor's
   linear memory + in-flight work to another node, callers unaware.
   **This is rejected, not deferred-pending-effort.** It is:
   - **The §2.3 non-goal verbatim**: "not a transparent distributed
     system"; §165 "actors never observe … migration"; §5.3 forbids
     silent retargeting (a stale ref is `StaleReference`, never rebound).
   - **Doubly blocked even if it were wanted**: it requires §15.2
     *persistent actor state snapshots* (deferred — §8.5 is explicit:
     restart *discards* linear memory; no snapshot exists to move) **and**
     cluster-wide transparent re-addressing (= §15.2 *distributed
     clustering* + would breach §5.3 / §2.3).
   - **Not what BEAM does** (§20 precedent). BEAM has no live-heap
     cross-node process migration; a supervisor *restarts* the process
     elsewhere from its spec. Girder is BEAM-influenced; matching this is
     a feature, not a limitation.

2. **Supervised relocation** — on an *observed* failure (the S8/S9
   substrates), **respawn the actor from its persisted `SpawnSpec` on
   another node**: new `IncarnationId`, **no state transfer**, addressing
   stays **explicit**. This is literally §8.5 restart semantics extended
   across the node boundary, triggered by exactly the detectors S8/S9
   were built to provide. It is the real, honest, in-discipline
   primitive — and it carries **no new mechanism**.

The spike's value is drawing this line firmly *before* any code, so we
do not drift into the transparent-distribution anti-goal under the word
"migration" (the same class of result as S6 "two strategies, not one"
and S7 "contradicts two documented stances").

## Decisions

| # | Decision | Rationale |
|---|---|---|
| **D1** | **Transparent live-state migration is an anti-goal, stated as such — not a backlog item.** No state-transfer, no transparent re-addressing, no caller-invisible mobility. | §2.3 / §165 / §5.3 are explicit and load-bearing. Calling it "deferred" would invite drift; it is *out of model*, like shared-mutable memory. The deferred §15.2 line is reworded to say this. |
| **D2** | **The in-scope primitive is *supervised relocation*: respawn the persisted `SpawnSpec` on a target node, new `IncarnationId`, no state transfer.** Failure-driven (triggered by S8 `PeerDown` / S9 remote `Down`), not load-driven. | This is §8.5 restart semantics with the re-instantiation pointed at a *different* node. BEAM hot-standby precedent (§20). The detectors (S8/S9) were explicitly the substrate for this — it composes them, inventing nothing. |
| **D3** | **Addressing stays explicit (§5.3 / §2.3): a relocated actor is a new incarnation on a new node; old `(NodeId,ActorName)` refs remain `StaleReference`.** No silent cross-node rebinding. The relocation actor/policy is an *observer that re-spawns*, not a transparent failover layer. | Silent retarget is exactly what §5.3 forbids and §2.3's non-transparency rejects. Cluster-wide name resolution is itself §15.2 *distributed clustering* — deferred; v1 is **mechanism**, not automatic transparent failover. |
| **D4** | **v1 assumes the target node can already resolve the `SpawnSpec`'s `ModuleRef`** (same image/paths, or a pre-`CompiledId`). Shipping code across the wire is out of scope. | BEAM hot-standby loads code on the standby *ahead of time*; the same assumption is honest and removes a whole code-distribution concern from this increment. Wire code-transfer is a named, separate future item. |
| **D5** | **Smallest gated increment:** a relocation helper/policy — given an observed `Down` for `(peer, name)` (S8/S9) and a target `Runtime`, `spawn` that actor's `SpawnSpec` on the target; it serves again under a fresh incarnation. **Gate** `c1_relocation_respawns_on_target`: A monitors `svc` on B (S9); B's `svc` traps past its restart limit → `Down`; the policy respawns `svc`'s `SpawnSpec` on node C; a `call_remote(C,"svc",…)` succeeds; the old B-incarnation ref is `StaleReference`. Deterministic; reuses `faulty-actor`, S8/S9, `connect`, the persisted-`SpawnSpec` restart path. | Maximum reuse: no new wire format, no new core type, no state machinery. Only new surface = wiring "observed Down → `spawn` on target." Same gate shape as every C1/S8/S9 increment. |

## Deliberate omissions (deferred or out-of-model — explicit)

| Item | Status | Why |
|---|---|---|
| **True live-state / heap migration** | **Out of model (anti-goal, D1)** | §2.3 non-goal; needs §15.2 state snapshots that §8.5 explicitly does not keep; not what BEAM does. |
| **Automatic transparent failover / cluster-wide name resolution** | Deferred | = §15.2 *distributed clustering* + breaches §5.3/§2.3 if transparent. v1 is the relocation *mechanism*; an explicit policy/membership layer is its own spike. |
| **`SpawnSpec`/module wire-transfer to a node lacking the code** | Deferred (D4) | Code distribution is a separate concern; BEAM assumes code on the standby. |
| **Live connection / correlation / mailbox hand-off** | Out of model | Implies in-flight-state transfer (D1). A relocated actor is a *fresh* incarnation: in-flight work is lost exactly as in a local restart (§8.5). |
| **Load-/policy-driven relocation (vs failure-driven)** | Deferred | v1 is failure-driven (the S8/S9 triggers). Proactive placement is a scheduler/§15.2 concern; no measured need (§18). |

## Status

**RESOLVED → BUILT & gated.** The reframing was banked first
(transparent live-state migration = §2.3 anti-goal, D1), the scoping
call was surfaced (not auto-decided), and on the decision to proceed the
in-scope primitive was implemented exactly as planned:

- **D2/D3** — `Runtime::relocate_on_down(target, spec, events)`: watches
  an S9 `monitor_remote` stream and, on the actor's terminal **failure**
  `Down`, `target.spawn(spec)` — a fresh `IncarnationId` on a new node,
  **no** linear-memory / in-flight transfer. A `Completed` down is not a
  failure → no relocation. Addressing stays explicit: the gate asserts
  the old node's name is **not** silently rebound (`StaleReference`/error
  on B; the relocated actor is a *new* incarnation on C — §5.3 untouched).
- **D4** — `target` instantiates `spec`'s `ModuleRef` itself (same
  `ModuleRef::Path`); no code-over-wire.
- **D5 gate** — `c1_relocation_respawns_on_target`: B's faulty `svc`
  traps past its restart limit; the watcher relocates it onto node C;
  C's `svc` serves under a fresh incarnation; B's name does not rebind.
  Deterministic (crash-driving paced by B's authoritative local
  supervisor stream; reuses `faulty-actor` + S9 + the persisted-
  `SpawnSpec` restart path). Full `ci-local` ALL GREEN (default +
  `--features quic`).

No new wire/core/state mechanism — pure composition of §8.5 restart +
the S8/S9 detectors. The §15.2 rewording (transparent migration →
**anti-goal**; supervised relocation → done) is recorded in `DESIGN.md`
§0 + §8.5/§15.2. Phases 1–3, S8, S9, the runtime seam, and `girder-core`
are untouched. **Nothing remains on supervised relocation v1.**
