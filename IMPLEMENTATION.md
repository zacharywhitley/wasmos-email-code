# Girder Implementation Plan

Companion to `DESIGN.md` v0.7. Section refs (§) point into `DESIGN.md`.

## Strategy

- **Walking skeleton, then vertical slices.** Each milestone is end-to-end and
  demonstrable, not a horizontal layer.
- **Primary-goal-first ordering** (chosen): prove multicore speedup (§2.1) as
  early as physically possible; defer the riskiest novel mode (SIR) until the
  spine is proven; capabilities-`Managed` last (it is explicitly incremental,
  §9.4).
- **Acceptance gates are §18 success criteria**, made measurable per milestone.
  A milestone is not done until its gate is met by a committed benchmark/test.
- **Unmanaged is the critical path** — and it is *less* code (no host cap
  subsystem, §9.1). The MVP default path is the cheapest to build.

Scope boundary = §15.2 (distributed, migration, hot reload, persistent
snapshots, full lineage, guest-observable async, per-subtree cap mode, and full
`Managed` delegation/revocation delivery are all OUT).

---

## Design spikes (resolve before the milestone that needs them)

| Spike | Question | Blocks | When |
|---|---|---|---|
| ~~**S0 — Component actor WIT world**~~ | **RESOLVED** → `wit/actor.wit` + `docs/S0-actor-world.md`. Two worlds (`turn-actor`/`loop-actor`), host-owned correlation, non-blocking `send`, host-async `call`/`recv`. Unmanaged; Managed is additive. | M0 | ✅ done |
| ~~**S1 — SIR core-module ABI**~~ | **RESOLVED** (simpler than planned): the SIR core module's *only* memory is the imported shared region (no multi-memory, no private memory, no ptr/len marshalling). ABI: `handle(offset_i64, count_i64) -> i64`, scalars in/out, dataset read in place. Fixture is hand-written `.wat` (`fixtures/sir-actor/sir_actor.wat`); sidesteps the Rust-multi-memory toolchain gap. | M3 | ✅ done |
| ~~**S2 — Capability shim**~~ | **RESOLVED (no shim needed for MVP):** the enforced-grants increment (§9.4) keeps the guest contract *identical* across modes — only host-side enforcement on the existing `call` import differs by `CapabilityMode`. Source **and** binary portable (better than the planned shim). The full opaque-`CapabilityId` + delegation/revocation model (which *does* need the §9.3 shim, because import sets differ) stays deferred (§15.2). | M4 | ✅ done |
| ~~**S5 — tvm-wasm data-plane substrate**~~ | **RESOLVED (evaluation)** → `docs/S5-tvm-wasm.md`. `~/git/tvm-wasm` is a sibling memory substrate (component-model `tvm:memory@0.1.0`, Wasmtime 44.0.1), **not** Apache TVM. Finding: **complementary to SIR, not a replacement** — keep SIR (§13.3) for whole-dataset zero-copy-into-guest; adopt tvm-wasm as the **§19.2 data-plane** substrate (>4 GB, tiering/spill, component-clean, capability-handle discipline). Carries a **§11 amendment** (typed host WIT incl. `wasi:*` now admissible; recorded in `DESIGN.md` §0/§11). Promoted & **phases 1–6 built** — see milestone **T1** below. | §19.2 data plane | ✅ T1 ph.1–6 done |
| ~~**S6 — tvm fast path: region-to-region vs raw/imported**~~ | **RESOLVED** → `docs/S6-tvm-fast-path.md`. Finding: it is **two strategies, not one**. (a) **WIT region-to-region** (`copy-region`/`read-into`/`write-from`) is **already reachable** — the `bytes` interface is fully imported; **no fork, no engine-config change** → built as **T1 phase 4** (DONE & gated). (b) **Raw imports + imported-memory zero-copy** use the core-wasm linker → a **core-module trusted-actor flavor fork** (sibling of SIR), with an *unresolved* engine-config conflict (`memory_may_move(false)` + pooling/epochs — a build experiment) → **S6-B (raw imports) built & gated** (no engine-config change); **S6-C engine-config experiment RUN — unified config viable** (P1–P4 pass: merged Config builds on-demand+pooled, SIR `SharedMemory` coexists, imported-memory zero-copy works, §7.4 epoch survives `memory_may_move(false)`; committed as regression test `s6c_engine_config_experiment`). **S6-C actor flavor now built & gated** (T1 phase 6): an `ImportedRegion`-backed core-module actor, host-filled, guest reduces in place (true zero-copy, parallel to SIR). | D1+S6-B+S6-C done | ✅ resolved |
| ~~**S7 — C1 phase 3: QUIC transport**~~ | **RESOLVED → BUILT & gated** → `docs/S7-quic-transport.md`. QUIC contradicted two documented stances at once — the leaf-crate "no new deps" discipline and S4's "TLS/auth out of first cut" — so it was spiked, not hacked, then implemented as planned. (D1/D2) `quinn`+`rustls`(ring)+`rcgen` `optional` behind an **off-by-default `quic` cargo feature** (default build byte-for-byte the phases-1/2 dep set; pure-Rust crypto keeps the A1 CI runner C-toolchain-free) — leaf-crate discipline amended exactly as §11 was; (D3) QUIC-TLS adopted as **transport substrate only** (per-listener self-signed cert, verification off for the `127.0.0.1` gate — the QUIC analogue of loopback/TCP having no auth); real PKI/mTLS stays deferred; (D4) `QuicEnd` reuses the **identical** phase-2 `Envelope` framing/demux/`closed`-fast-fail over one role-acquired bi-stream, third `PeerLink::Quic` variant, phases 1–2 + runtime seam byte-for-byte untouched; (D5) gate `c1_two_nodes_request_reply_over_quic` + transport unit tests, scoped `--features quic` CI leg, full default `ci-local` unchanged & green. Perf/auth (D6–D8) explicitly deferred. | C1 phase 3 | ✅ built & gated |
| ~~**S8 — cross-node failure detection + supervision**~~ | **RESOLVED (decision + scoped plan, not code)** → `docs/S8-cross-node-failure-detection.md`. The next distributed primitive after C1 ph.1–3 (can't supervise/migrate what you can't detect dead). Binding constraint: §2.3 (not a distributed-Erlang clone / transparent system) + §15.2 (cross-node supervision deferred) ⇒ (D1) **observation-only, node-scoped, never transparent** — no remote restart/`link`, `girder-core` gains no node concept, local supervision untouched. (D2) Detection v1 = connection-liveness, **reusing the already-built-and-gated phase-2/3 `closed`/`serve_next→None` substrate** — no new wire format, no heartbeat yet. (D3) Surface as a node-local `PeerDown{node}` on `Runtime::monitor_peer(NodeId)` — **not** a `girder-core` fault-taxonomy change (in-flight calls keep the shipped `CalleeFailed` mapping). (D4) Per-remote-actor down while its node lives = deferred behind a wire `Down`-push protocol (that **is** the §15.2 cross-node-supervision item; v1 is its detector). (D5) Gate `c1_peer_down_observed` (deterministic over loopback; TCP/QUIC link-death→None already gated by `{tcp,quic}_connection_drop_fails_fast`), reusing deterministic drop semantics. Heartbeat / partition-vs-death / migration / remote-restart deferred, named. **BUILT & gated:** `PeerDown{node}` + `Runtime::monitor_peer` + emit-on-`serve_next→None` hook in `connect()`; `girder-core`, local supervision, phases 1–3 + runtime seam byte-for-byte untouched; full `ci-local` ALL GREEN (default + `--features quic` leg). | C1 (post-phase) | ✅ built & gated |
| ~~**S9 — cross-node actor monitor**~~ | **RESOLVED (decision + scoped plan, not code)** → `docs/S9-cross-node-actor-monitor.md`. The genuine §15.2 "cross-node supervision" item S8 D4 named: S8 detects coarse **peer/node** loss; S9 delivers a **specific remote actor's** `MonitorEvent` (`Down`/`Restarted`) while its node stays up. Binding constraint unchanged (§2.3): **BEAM `monitor` subset, never `link`** — observation only, the remote node still owns restart; no remote restart/trees; `girder-core` gains no node concept. (D1) Runtime control vocabulary (`@sub`/`@evt` reserved `message_type`) intercepted in `connect()`'s serve loop **before** `self.call` — **transport + core byte-for-byte untouched**. (D2) Push reuses request/reply: each `@evt` is a `WireMsg` request with an empty reply (no fire-and-forget added to the gated leaf crate). (D3) Delivers the **existing** `girder-core::MonitorEvent` via `Runtime::monitor_remote(NodeId,ActorName)` — no new event type. (D4) Lifetime bounded by the **already-built S8 peer-liveness** (link death → `PeerDown` is the terminal signal; no new heartbeat). (D5) Gate `c1_remote_actor_down_observed` (faulty `svc` on B traps past its restart limit → B's local supervisor `Down` observed on A as `Failed(Trap)`, `Restarted` en route) — deterministic, reuses `faulty-actor` + existing supervision. Remote `link`/restart/trees, resync, unsubscribe-GC deferred, named. **BUILT & gated:** `@sub`/`@evt` serve-loop intercepts + `Runtime::monitor_remote` + a runtime-local serde mirror of `MonitorEvent` (`girder-core` stays dep-free); transport, core, phases 1–3 + S8 byte-for-byte untouched; full `ci-local` ALL GREEN (default + `--features quic` leg). | C1 (post-phase) | ✅ built & gated |
| ~~**S10 — actor "migration"**~~ | **RESOLVED (reframing; decision, not code)** → `docs/S10-actor-relocation.md`. The spike *splits the word*: (D1) **transparent live-state migration is an anti-goal**, stated as such — the §2.3 non-goal verbatim (§165 "actors never observe migration"; §5.3 forbids silent retarget), and doubly blocked even if wanted (§15.2 persistent state-snapshots deferred — §8.5 *discards* memory; + cluster-wide transparent re-addressing = §15.2 distributed clustering). Not what BEAM does (§20). **Not** a backlog item — out of model. (D2) The honest in-scope primitive is **supervised relocation**: respawn the persisted `SpawnSpec` on a target node, new `IncarnationId`, **no state transfer**, failure-driven via the S8/S9 detectors — §8.5 restart across the node boundary, BEAM hot-standby precedent. (D3) Addressing stays explicit (§5.3): relocated = new incarnation on a new node; old refs stay `StaleReference`, no silent rebind. (D4) v1 assumes the target already resolves the `ModuleRef` (code-distribution out of scope). (D5) Gate `c1_relocation_respawns_on_target`, reuses `faulty-actor`+S9+persisted-SpawnSpec restart; no new wire/core/state mechanism. Decision point was surfaced (S10 narrows the request) and **the in-scope primitive was approved & BUILT**: `Runtime::relocate_on_down(target, spec, S9-events)` — on terminal failure `Down`, `target.spawn(spec)`; `Completed`≠failure; old node's name not silently rebound (gate asserts `StaleReference`). Deterministic (crash-driving paced by B's local supervisor). Phases 1–3, S8, S9, runtime seam, `girder-core` untouched; full `ci-local` ALL GREEN (default + `--features quic`). | C1 (post-phase) | ✅ built & gated |
| ~~**S11 — cluster membership + failure detector**~~ | **RESOLVED (scoped; decision, not code)** → `docs/S11-cluster-membership.md`. Consolidates the three items S8/S9/S10 each deferred: heartbeat/positive-liveness, partition-vs-death, automatic-failover-driving. Reframed (cf. S10): (D1) transparent clustering / location-independent naming / gossip / quorum stays **anti-goal-adjacent** (§2.3 / §5.3) — **not** built; the in-scope half is an **explicit, opt-in failure detector that drives the already-built primitives** (no new `girder-core` failure surface). (D2) Positive liveness = fixed-interval `@ping`/`@pong` over the *existing* S9 control path (transport+core untouched); miss-count thresholds, **not** φ-accrual (deterministically testable). (D3) Per-peer `Up→Suspect→Down`, `Down` terminal v1 (no auto-rejoin); partition reported *as* `Down` (one node can't disambiguate — stated honestly). (D4) Transitions **feed** the S8 `PeerDown` (now also from heartbeat-timeout) + optional S10 `relocate_on_down` — pure composition, zero API churn. (D5) Gate `c1_membership_detects_wedged_peer` (wedged-but-connected peer that S8 link-close alone cannot catch). Decision surfaced and **the in-scope half approved & BUILT & gated**: `join_membership`/`monitor_membership` + `@ping` (empty-reply pong) + per-peer `Up→Suspect→Down`; `signal_peer_down` is now the single idempotent down-funnel (link-close *and* heartbeat-timeout → `PeerDown` + membership `Down`, "first caller wins"); transport, core, S8–S10 untouched; full `ci-local` ALL GREEN (default + `--features quic`). **C1 distributed track complete at its principled boundary — no further distributed scope planned.** | C1 (post-phase) | ✅ built & gated |
| **S13 — girder in the browser** | **OPEN — #2 build started; D5 walking skeleton BUILT & gated** → `docs/S13-girder-in-the-browser.md`. *How can we run girder in the browser?* The answer is structural. (D1) **"in the browser" ≠ "compiled to wasm": nesting the native host (Wasmtime + Tokio) inside the browser is impossible, not just hard** — the sandbox forbids Cranelift's native codegen and the browser is *already* a wasm host, so no engine-in-engine. (D2) **Three readings, ranked by surgery + §2.3-honesty:** #2 **browser-as-engine** (run actor components in the browser over the polyfill with girder's runtime-plane in TS — **the path**); #3 **edge node** (a thin RPC client to a server-side runtime — **declined by the user:** runs no actors in the browser, so it does not answer the question, and is redundant given D6's component-running substrate); #1 nest-the-host (anti-goal). (D3) **S12's `girder:host` seam is the template:** re-implement `girder:host` in JS/TS over `WebAssembly` + the event loop; `girder:control` + the `girder:actor` components port via `jco` unchanged — the control plane is portable, the runtime plane is rewritten. (D4) **Preemption degrades, honestly:** the browser has no engine-owned epoch preemption; the only kill primitive is `Worker.terminate()` (coarse) — either a worker-per-shard (terminate = the trap mechanism) or single-context cooperative (`girder-wasmtime`'s existing epoch-OFF "fairness counterfactual" made permanent, losing §7.4 fairness). Grounded findings: `girder-core` is portable (dep-free, 0 `tokio::`); four substrate deps have no browser equivalent (Cranelift JIT `lib.rs:714`, OS-thread epoch ticker `lib.rs:723`, multi-thread Tokio, native sockets); components need `jco` to run in-browser. (D5) **smallest gated increment for #2, IF greenlit:** a browser walking skeleton — load one `girder:actor` component (e.g. `echo-actor`) via the polyfill's `RuntimeBindgen`, implement a minimal `girder:actor/host` plugin, drive one message turn end-to-end (gate `c13_actor_turn_in_browser`, a Playwright/headless e2e in the browser harness, not the Rust suite); mailbox/scheduler/supervision layer on after. (D4, **resolved** — density + worker escape) preemption is tiered by actor world: **Tier C** cooperative shared context for turn-actors (density, §18; turn-boundary scheduling = §5.4 reduction model), **Tier W** Web Worker + `terminate()` for loop-actors and untrusted/unbounded (the `DeadlineExceeded`/`SupervisorKilled` mechanism; closes the native loop-hang gap), **Tier A** reduction-counting instrumentation deferred (software epochs = the BEAM-faithful upgrade). Honest delta: Tier C can't deadline-kill a runaway single turn (mitigation: promote to Tier W / instrument). (D6) **the browser substrate is `@tegmentum/wasi-polyfill`** (`~/git/wasi-polyfill`, user direction) — a built in-org (sibling of `tvm-wasm`) WASIp2 browser host providing the WASI imports (§11), runtime component loading (`RuntimeBindgen` = jco), a capability policy engine (≈ §9 `CapabilityMode`), `wasi:threads`/Web Workers (D4a), a WebSocket/`ws-gateway` transport (#3), and a deterministic harness (≈ §11.1); `girder:host`/`girder:control`/`girder:actor/host` register as custom plugins on it, materially de-risking #2 (no from-scratch WASI host). **BUILT & gated in `web/` (`@girder/web`), two `c13_*` browser gates (Playwright/Chromium):** (i) `c13_actor_turn_in_browser` — the §11-clean `echo` turn-actor (imports only the type-only `girder:actor/types`) loads via the polyfill's `RuntimeBindgen` (jco in-browser) and round-trips one turn; (ii) `c13_host_import_plugin` — the `greet` turn-actor *calls* `girder:actor/host` (`self-ref`/`log`/fire-and-forget `send`), the host a TS plugin (`web/src/host.ts`) passed as `additionalImports`, proving the custom-import wiring round-trips; (iii) `c13_scheduler_relay` — the **Tier-C `BrowserRuntime`** (`web/src/runtime.ts`: name→actor registry + per-actor mailbox + cooperative turn scheduler yielding at the turn boundary, §5.4) routes a `host.send` from `fwd` into `sink`'s mailbox and interleaves their turns to quiescence; (iv) `c13_supervision_restart` — **supervision** (§8.3/§8.5): a trap (`WebAssembly.RuntimeError`) restarts the actor as a fresh incarnation up to a limit (recovery proven), then it goes Down and stops serving; (v) `c13_control_actor_governs_supervision` — the **S12 wasm control-actor in the browser** (`web/src/control.ts`, `girder:control` world + a `girder:host/ctl` TS plugin) is the supervision *policy* (`setControlActor`): on a trap the runtime calls its `on-child-exit` for restart-vs-escalate; wasm `limit=2` with native limit 100 ⇒ the wasm decision governs (3 restarts, then escalate → Down) — the browser twin of `c12_wasm_supervisor_restart_decision`. A separate node+Playwright leg, not wired into `scripts/ci-local.sh`; `girder-core`/runtime/`girder-wasmtime` untouched. (D7) **suspending `call`/`recv` SPIKE RESOLVED → JSPI** (not asyncify): jco 1.15.3 `--async-mode jspi --async-imports 'girder:actor/host@0.1.0#call' --async-exports handle` emits `WebAssembly.Suspending`/`promising`; proven end-to-end in node (`caller-actor`'s `host.call` suspends then resumes → `OK:pong-from-peer`) and JSPI confirmed in Chromium 148; build prerequisite was a small polyfill extension forwarding async opts to `jco.generate` (now landed upstream — `RuntimeBindgen` accepts `asyncMode`/`asyncImports`/`asyncExports`). (vi) **`c13_call_request_reply` BUILT & gated** — request/reply via JSPI: a JSPI-transpiled `caller` (`spawn(..., { async: true })`) does a suspending `host.call('echo','ping')`; the guest parks while the now cooperatively-concurrent scheduler runs `echo` and its correlated reply resumes the caller → `OK:ping` (the §10.3 host-async path in real Chromium); (vii) `c13_actor_error_not_a_failure` — the §8.4 split: a returned `Err` (jco `ComponentError`, not a `RuntimeError` trap) is a handled reply, not a failure, so the supervisor does not restart (`fallible-actor`); (viii) `c13_loop_recv_reply` — the **loop-actor** world (§5.4): `run` for life driving suspending `host.recv`/`reply` via JSPI; a turn `caller` does `host.call` against `looper` (loop-echo), which `recv`s/`reply`s → `OK:ping` (loop-actor supervision terminal/Down in v1, restart deferred); (ix) `c13_control_one_for_all` — the control plane **drives** mechanism: the control-actor's `ctl.restart` calls (recorded as actions during the synchronous `on-child-exit`, applied after — no re-entrancy) carry out **one-for-all** (crash `a` → restart healthy `b`,`c` as `supervisor-killed`), the browser twin of `c12_one_for_all_restarts_siblings`. (x) `c13_tier_w_turn` + `c13_tier_w_terminate` — **Tier W** (D4a): a per-actor Web Worker (`web/src/worker.ts` + `tier-w.ts`) runs the polyfill *inside* the worker; a healthy turn round-trips, and a `spin-actor` looping forever is killed by `worker.terminate()` on deadline (`DeadlineExceeded`) — the runaway kill Tier C can't do (the D4 escape, not the default). Both D4 tiers now real; Tier A (instrumentation) still deferred. (xi) `c13_proactive_tick` — the proactive path (§2f): a `ctl.set-timer` at init starts a runtime timer driving the control-actor's `tick`, which `ctl.restart`s on each tick (a never-failing actor restarted purely by the timer). (xii) `c13_control_instantiates_from_template` — the control plane *creates* an actor (§2g): `registerTemplate` + `ctl.instantiate` spawns a `standby` from a template when `trigger` fails; it then serves a message (`girder:host/ctl` now fully driven from the browser: restart/is-up/set-timer/deliver/instantiate). (xiii) `c13_loop_actor_restart` — loop-actor supervision (§8.3/§8.5): a loop `run` trap is supervised like a turn trap via a shared `superviseTrap`. (xiv) `c13_worker_routed` + `c13_worker_deadline_restart` — **Tier-W registry integration**: a `'worker'` kind dispatched by the scheduler (postMessage + deadline; deadline-kill → `superviseTrap`); a turn `host.call` routes to a worker echo via the registry, and a worker spinner is terminate()d + restarted by the runtime. (xv) `c13_worker_outbound_call` — **worker→main outbound routing**: a Tier-W actor's host plugin bridges outbound `send`/`call` back to the main runtime over postMessage (the worker's `call` suspends via JSPI until the reply is posted back); `drain` gained a wake signal for async deliveries. A Tier-W actor is now a full participant, not a leaf. (xvi) **Tier A** (`c13_tier_a_fairness` + `c13_tier_a_kill`) — the shared-context preemption MECHANISM: an actor yields at a reserved `@yield` hook (a `host.call` the runtime intercepts), and the runtime interleaves long turns (mid-turn fairness) + kills a yielding runaway past its deadline by rejecting the yield (DeadlineExceeded **without** a Web Worker) — the two things D4 said a shared context couldn't do. All three D4 tiers now real. (xvii) `c13_tier_a_auto_instrument` — **automatic** Tier-A instrumentation (no source cooperation): `wasm-opt --log-execution` rewrites a core module's loop headers to call `env.log_execution`, the runtime supplies it as a JSPI Suspending import (`web/src/auto-instrument.ts`), and a vanilla tight infinite loop (`fixtures/autoloop/autoloop.wat`) is auto-yielded + killed — software epochs, exactly what BEAM does. (xviii) `c13_tier_a_auto_component` — automatic instrumentation of a real **component**: jco's instantiation-mode glue exposes `instantiate(getCoreModule, imports, instantiateCore)`, and a custom `instantiateCore` injects the `wasm-opt`-added `log_execution` into the component's core (the seam that disproved "infeasible without compiler support") — a CPU-bound `spin` component is auto-killed, no worker/JSPI/cooperation. (xix) `c13_tier_a_component_fair` — component mid-turn FAIRNESS + kill via JSPI, the final residual: **selective instrumentation** (`web/scripts/instrument-fair.mjs` keeps the yield only in `handle`, neutralizing it in the non-promising ABI plumbing by swapping `call $log_execution` → `drop`) so a Suspending yield fires only under the promising `handle` — the `spin-fair` component suspends mid-loop (fairness) and is killed at a yield past the deadline. **Tier A complete for core modules + components (kill + fairness); §18 no-starvation holds at every tier. All S13 #2 items built & gated.** The Tier-A component paths now run through the polyfill's `RuntimeBindgen` like every other actor — the polyfill gained `instrumentCore`/`instantiateCore` hooks upstream (the committed-jco-glue workaround removed; `instrumentCore` swaps the build-time-instrumented core, `instantiateCore` injects `log_execution`). **[2026-09-02 substrate update — supersedes D6]** the `@tegmentum/wasi-polyfill` (jco) substrate D6 committed to has been retired throughout `web/` and replaced with `@tegmentum/wasmos-browser`'s runtime-guest interpreter driven through `wit-js-bindgen`'s typed `bindRuntimeGuest` facades. Substitution is mechanical from the outside: `bootRuntimeGuest` + `registerHostProvider` + `parseComponent` + `instantiateWithImports` replace `createRuntimeBindgen`; `instrumentCore`/`instantiateCore` hooks preserved on `BootRuntimeGuestOptions`. The fixture pipeline drops `jco transpile` for `wasm-tools component unbundle`; sync-kill and JSPI fair-yield share one instrumented core (JS-side `log_execution` hook decides). Every gate above still holds. | — (post-C1; optional) | 🟢 #2 COMPLETE (22 c13_* gates; Tiers C+W+A) |
| ~~**S12 — control plane as a wasm actor**~~ | **RESOLVED → D5 BUILT & gated; broader plane scoped** → `docs/S12-control-plane-as-wasm-actor.md`. Surfaced by the sibling `~/git/webassembly-component-orchestration`, whose orchestrator runs its *own logic in wasm* over a tiny `compose:host` pass-through. Reframed: (D1) **control-plane-in-wasm (in scope) ≠ runtime-in-wasm (anti-goal)** — only a native runtime can own the engine + epoch-preempt (the orchestrator's own irreducible finding); the data plane stays native. (D2) **decisive line = frequency:** *cold* control decisions (on-child-exit, placement, membership) may cross the wasm boundary; the *hot* path (per-message routing, per-turn scheduling) stays native — girder's one difference from the orchestrator, which has no hot path. (D3) WIT worlds mirroring `compose:host`; `girder-core` stays dep-free. (D4) the control-actor *is* a girder actor, root bootstrapped natively — host shrinks to a **microkernel**. (D5) smallest increment **BUILT**: a wasm control-actor governs the *component* supervisor's restart-vs-escalate decision. **D5a** `wit/control.wit` + `control-actor` fixture + `girder-wasmtime` seam (`bind_control`/`ControlActorInstance`/`ControlDecision`), gate `c12_control_actor_decides`. **D5b** `Runtime::set_control_actor` + `supervise()` consults it (host keeps count/backoff; fail-safe escalate on control error), gate `c12_wasm_supervisor_restart_decision` (native limit 1000 but wasm policy limit 2 ⇒ Down after exactly 2 restarts — the wasm decision, not the native limit, governs). **D5c** the payoff — a *class-aware* policy a flat native limit can't express: gate `c12_class_aware_policy` (one control-actor, native limit 50; traps Down after 2 restarts, a `ResourceExhausted` blowout Down after 0). **Smaller than the label:** only `girder:control` was needed (restart-vs-escalate is a *decision*; the host already owns instantiation), so the `girder:host` pass-through is deferred to the first increment where the control plane must *drive* mechanism (placement). All supervisor flavors covered: a shared `should_escalate` helper routes the decision for the component, SIR, and three tvm supervisors (gate `c12_control_governs_sir_supervisor`). **The control plane *acts* (#2a/#2b):** `Runtime::stop_actor(name)` (cooperative terminal `SupervisorKilled`, gate `c12_stop_actor_supervisor_killed`) + `restart_actor(name)` (cycle an incarnation via a generalized registry signal + shared `rebind` helper, gate `c12_restart_actor_cycles_incarnation`) — the first external actor-control primitives, all flavors. Then the **`girder:host` pass-through** (`wit-control/`, `ctl.restart`/`ctl.stop`): the control-actor *imports and calls* it (sync import → `ControlDriver` → `restart_actor`/`stop_actor`, no fiber/re-entrancy hazard), driving **one-for-all** — gate `c12_one_for_all_restarts_siblings` (group `{a,b,c}` in the wasm policy; crashing only `a` restarts healthy `b`,`c` — provable only if the control-actor drove the host; runtime stays flat one-for-one). The D3 finding still stands (a richer return could express one-for-all without the import), but the faithful inversion was chosen deliberately to realize the second WIT world. **#2c** rounds `girder:host` toward D3 with runtime-info (`ctl.is-up`, gate `c12_policy_queries_liveness` — a `requires=` policy escalates when a dep is down). **#2d** rest-for-one (a second strategy in the wasm policy, gate `c12_rest_for_one_restarts_successors`). **#2e** live policy hot-swap (supervisors read the control *slot* per failure, so `set_control_actor` swaps a running actor's policy, gate `c12_control_actor_hot_swap`). **#2f** `set-timer` — the *proactive* (non-reactive) path: the control-actor requests a cadence (`host.set-timer`) and the runtime drives its `tick` export (timer task per control-actor, aborted on hot-swap), gate `c12_proactive_tick_restart` (a never-failing actor restarted purely by the timer). **#2g** completes D3's `girder:host`: `deliver` (fire-and-forget notify, gate `c12_control_delivers_message`) + `instantiate` (spawn a new actor from a registered `SpawnSpec` template via a shared `spawn_component`; the driver holds a `Weak` to the control slot to govern the new actor without a `Runtime`↔control cycle; gate `c12_control_instantiates_from_template`). `girder:host` = restart/stop/is-up/set-timer/deliver/instantiate — **fully realized**. Single-node, control-plane-only; data plane + `girder-core`/`girder-transport` untouched; **does not reopen C1**. Thirteen `c12_*` gates; `ci-local` ALL GREEN (default + `--features quic`). | — (post-C1 architecture; optional) | ✅ built & gated |

---

## Phase 0 — Workspace & toolchain bootstrap

- Cargo workspace, 4 crates (§16): `girder-core`, `girder-runtime`,
  `girder-wasmtime`, `girder-cli`.
- Pin deps (§10.1): `wasmtime = "~44.0.1"` (features: `component-model`,
  `async`, `pooling-allocator`), `tokio = "1"` (`rt-multi-thread`, `macros`,
  `sync`, `time`), `tracing`. **No** `wasmtime-wasi` / `wasmtime-wasi-io`.
- `girder-core`: foundational types everything depends on — `IncarnationId`
  (u128 newtype), `ActorName`, `ActorRef { name, incarnation }`, `Message`
  (§6.2), `Lane`, `FailureClass` (§8.4), error enums, budget/`SpawnSpec`
  structs (§8.5).
- Guest test-fixture toolchain: choose component build path (`cargo component`
  / `wit-bindgen`) for component actors; a minimal core-module fixture
  (Rust→`cdylib` wasm or hand WAT) for deterministic unit tests. Commit
  fixtures + a build script. *This is a real blocker for M0 — establish it
  early or it slows everything.*
- Resolve **S0** here. ✅ (`wit/actor.wit`, `docs/S0-actor-world.md`)

**Decisions made:**
- *Hermetic skeleton:* §10.1 pins recorded in `[workspace.dependencies]`;
  `wasmtime`/`tokio` wired in at the milestone that needs them (M0+), so
  Phase 0 builds offline and the unverified Wasmtime-44 API is isolated to M0.
- *`girder-core` is dependency-free* (manual `Display`/`Error`), native `u128`
  for `IncarnationId` (the WIT hi/lo split was only a WIT limitation).
- *Cargo.lock committed* (this is an application/runtime — reproducibility,
  §11.3).
- *Guest fixture toolchain (sub-decision):* `cargo component` / `wit-bindgen`
  for component-actor fixtures; hand-written WAT or a tiny core module for
  deterministic unit tests. Needs network/toolchain → validated at M0 start,
  where the first fixture is built (it is M0's first task anyway).

**Status: ✅ COMPLETE.** `cargo build --workspace` green offline (4 crates);
`cargo test -p girder-core` 3/3. The "trivial component fixture" moved to M0
(it needs the guest toolchain + network and is M0's first task regardless).

---

## M0 — Walking skeleton (single-threaded, one round-trip)

**Goal:** the spine works end-to-end on one thread. No parallelism,
preemption, supervision, or capabilities (Unmanaged = no cap code).

**Progress:**
- ✅ Environment verified: cargo/rustc 1.93.0; `wasm32-wasip2` +
  `wasm32-unknown-unknown` targets; `cargo-component` 0.21.1.
- ✅ **wasmtime 44.0.1 compiles** in `girder-wasmtime` with the §10.1 pin +
  features (`component-model`,`async`,`pooling-allocator`,`cranelift`) — the
  biggest M0 risk eliminated.
- ✅ **S0 WIT validated**: `fixtures/echo-actor` (a `turn-actor`) builds to a
  real component; host-side binding paths confirmed
  (`bindings::girder::actor::types::*`, `bindings::Guest`).
- ✅ `girder-wasmtime` Engine/Config + component instantiate + host-import
  surface + turn drive; `girder-runtime` actor loop + two-lane mailbox +
  registry + `Runtime` (spawn/call/send); `girder-cli` round-trip.
- ✅ **Acceptance gate met**: round-trip through a real component (CLI:
  `reply: round-trip works`); `MailboxFull` non-blocking overflow and
  `StaleReference` rejection are committed tests (girder-runtime 2/2,
  girder-core 3/3).

**Status: ✅ COMPLETE.**

**v44 API confirmed:** `bindgen!` uses `imports/exports:{default:async}`
(no `async:true`) + `require_store_data_send:true`; native async-fn trait
impl (no `async_trait`); `add_to_linker::<_, HasSelf<T>>`;
`Config::async_support` is deprecated/no-op (async always on).

**Decisions forced by M0 (traceable):**
- *Epoch interruption → M2.* Enabling `epoch_interruption(true)` without a
  per-store deadline + ticker traps the first instruction `interrupt`. M2
  adds it with `set_epoch_deadline` + ticker (§7.4) — it is not a free config
  toggle.
- *Pooling allocator → M1.* `PoolingAllocationConfig::default()` limits
  reject components; tuning belongs with the §10.4/§17 benchmark. M0 uses
  default on-demand allocation.
- *Fixtures built for `wasm32-unknown-unknown`.* `cargo-component`'s default
  `wasm32-wasip1`+adapter injects `wasi:cli/*` imports; §11 mandates **no**
  `wasi:*` surface. `wasm32-unknown-unknown` yields a component importing
  only `girder:actor/*`.

- `girder-wasmtime`: `Engine`/`Config` builder (`async_support=true`;
  pooling allocator on; `memory_init_cow(true)`; component-model;
  `epoch_interruption(true)` configured but ticker not yet running). Component
  compile + instantiate; S0 world bindings.
- `girder-runtime`: the unified **actor loop** (one Tokio task + one `Store`
  per actor) in turn-based mode; `ActorRegistry` (`ActorName`→incarnation→
  handle); two-lane bounded mailbox (non-blocking `try_send` → `MailboxFull`;
  reserved reply lane, §6.1/§6.5); request/reply with `correlation_id`;
  `ActorRef` stale detection (§5.3).
- `girder-cli`: spawn one actor from a `.wasm`, send a message, print reply.

**Acceptance gate:** a message round-trips through a real Wasm component
instance; overflow returns `MailboxFull` (no blocking → no deadlock by
construction, §6.5); a stale `ActorRef` is rejected with `StaleReference`.

**Risks:** Wasmtime 44 component-async API surface; `call_async` + Store-per-
actor + `Send` across awaits; guest toolchain friction.

---

## M1 — Multicore parallelism — THE PRIMARY GOAL

**Goal:** prove §2.1 — throughput scales with worker/core count. The project's
entire reason to exist. If this fails, the premise is revisited before
building further.

**Status: ✅ COMPLETE — the thesis holds.**

Measured (debug host build, this machine, `examples/parallel_mapreduce`):
```
cores=12  actors=24  tasks=2048  (one Wasm instance per actor)
  1 worker :  2.102s  ( 974 tasks/s)
  12 workers:  0.267s  (7678 tasks/s)
  speedup  : 7.88x  (ideal ≈12x)  → PASS
```
Correctness asserted: parallel reduce == serial reference == 1-worker result.
Genuine per-actor Wasm isolation, **zero shared memory, zero wasi-threads**
(§2.1, §3.1). Gap to ideal = honest overhead (per-run actor spawn +
2048-task dispatch + debug host; release tightens it). Component is now
compiled once and cached (§10.4); pooling allocator tuned incl. `total_stacks`
for async fibers. Fiber-stack accounting beyond "turn releases between turns"
is observed but not yet instrumented — folded into M2 observability.
*Honest scope kept:* fairness under a CPU-bound adversary is **not** claimed
here — that is M2's gate.

- Tokio multi-thread runtime; many actors, each its own `Store` (Store is
  `Send`) → genuine parallel execution across worker threads.
- Scheduler v0: round-robin / least-loaded placement (§4, MVP-trivial);
  work-stealing deferred (§7.3).
- Pooling allocator tuned (`PoolingAllocationConfig`) for thousands of
  instances (§10.4); `Component` compiled once, shared `Send+Sync`, cheap
  per-actor instantiate; `memory_init_cow`.
- Fiber-stack accounting baseline: verify turn-based actors release stack
  between turns; measure idle-actor memory ≈ 0 stack (§10.4).
- Benchmark harness (§17): **parallel map/reduce + speedup-vs-core-count**
  (the headline gate), actor spawn rate, message throughput.

**Acceptance gate (§18, primary):** measured speedup scaling with worker/core
count under parallel map/reduce; thousands of actors within pooling/stack
budgets; acceptable spawn rate. *Honest scope:* M1 uses well-behaved
(short/cooperative) guests — fairness under CPU-bound adversaries is M2's gate,
not M1's. Do not claim fairness yet.

**Risks (highest in the project):** runtime/registry/mailbox contention under
many actors; pooling-allocator limits; Store `Send` ergonomics across awaits.

---

## M2 — Epoch preemption + minimal supervision

**Goal:** a single CPU-bound actor cannot starve its worker (§18); failures
isolated and recovered (§8, minimal).

**Status: ✅ COMPLETE (Stage A + Stage B).**

**Stage A — epoch preemption ✅ (headline gate met & demonstrated).**
Detached epoch ticker (`girder-epoch` thread, 1 ms) + per-store
`set_epoch_deadline` + `epoch_deadline_async_yield_and_update` (the §7.4
reduction model). v44 API confirmed first try. Measured
(`examples/fairness`, single Tokio worker, ~2 s CPU hog + 200 tiny calls):
```
  cooperative (no preempt): all tiny done by 2.013s  (hog 1.980s)  blocked
  preemptive  (§7.4 epoch): all tiny done by 0.425s  (hog 2.003s)  interleaved
  → PASS: a CPU-bound actor cannot starve its worker
```
A `preempt:bool` knob (`Runtime::new_cooperative()`) exists *only* to
demonstrate the counterfactual. M0/M1 regression-clean (M1 7.08x with
preemption on; ~0.8x yield overhead, acceptable).

**Stage B — failure taxonomy + minimal supervisor ✅ (demonstrated).**
`HostState` is now a `ResourceLimiter` (linear-memory budget, §13.2) and the
epoch async-yield was replaced by an `epoch_deadline_callback` that yields for
fairness up to `Budgets.max_turn_slices` then traps → `DeadlineExceeded`
(§7.4/§8.4). `handle` splits fatal (trap/deadline/resource → `Err`,
incarnation dies) from graceful guest `actor-error` (instance alive, caller
informed). `classify_failure` maps to the §8.4 taxonomy. A per-actor
supervisor task does `ONE_FOR_ONE` restart from the persisted `SpawnSpec`
(fresh `IncarnationId`, fresh mailbox, registry rebind), exponential backoff,
restart-limit → `Down`, with `Restarted`/`Down` broadcast monitors.
v44 API confirmed first try (`ResourceLimiter`, `Store::limiter`,
`epoch_deadline_callback`, `UpdateDeadline::Yield`, `Trap`). Measured
(`examples/supervision`, restart_limit=2):
```
  1 alive: echo ok (incarnation 1)
  2 trap → Restarted: 1 → 2 (fatal Trap classified)
  3 recovered: restarted incarnation echoes ok (persisted SpawnSpec)
  4 pre-crash ref → StaleReference (not retargeted, §5.3)
  5 limit exceeded after 2 restarts → Down(Failed(Trap("unreachable")))
  → PASS
```
Regression-clean: tests 5/5; echo ok; M1 7.34x; fairness still PASS (the
callback preserves the yield behavior).

- Epoch ticker (background timer thread) + per-Store epoch deadline; fiber
  yields to Tokio every N epochs (§7.4 — the reduction model). Define
  `scheduler_latency` = yield→resume (§14.1).
- Failure taxonomy wired (§8.4): trap / `ResourceLimiter` / epoch-deadline /
  kill → `Trap` / `ResourceExhausted` / `DeadlineExceeded` /
  `SupervisorKilled`.
- `StoreLimits`/`ResourceLimiter` for memory budgets (§13.2); fuel optional,
  off by default (§7.4).
- Minimal supervisor: `ONE_FOR_ONE`; restart = discard instance +
  re-instantiate from **persisted `SpawnSpec`** + new `IncarnationId` +
  `ActorName` rebind; monitors emit `Down`/`Restarted`; restart limits +
  exponential backoff (§8.3); incarnation-scoped correlation (late reply from
  a dead incarnation dropped, §5.3).
- Cancellation semantics (§6.6): finish-and-discard default; trap+restart on
  deadline.
- Re-run M1 benchmarks **with a CPU-bound adversary actor** → fairness holds.

**Acceptance gate (§18):** CPU-bound actor doesn't starve its worker;
supervised restart recovers via fresh incarnation from persisted `SpawnSpec`;
stale refs / late replies handled; scoped determinism (§11.1) holds.

**Risks:** epoch interruption × async fiber interaction (deepest engine
unknown); deadline tuning for deadlock detection.

---

## M3 — SIR (Shared Immutable Regions)  *(resolve S1 first)*

**Goal:** zero-copy read-only fan-out for trusted core-module actors (§13.3);
the §19.2 data plane.

**Status: ✅ COMPLETE (gate met & demonstrated).**

S1 resolved (see spike table). `girder-wasmtime`: `Config::wasm_threads` +
`shared_memory` + `wat` features (v44: `shared_memory` is a *separate* knob
from `wasm_threads` — found by iterating); `create_region` (allocate
`SharedMemory` → fill once host-side, the crate's only `unsafe`, deny+local
allow → seal); core-module `SirActorInstance` sharing the epoch/limiter
machinery; module cache. `girder-runtime`: `create_region`/`spawn_sir` + a
minimal `sir` loop reusing the generic mailbox/`call` path (16-byte
`(offset,count)` request, 8-byte reply). Fixture `sir-actor.wat` (read-only).
Measured (`examples/sir_zerocopy`, 16 MiB, 256 tasks, 24 actors):
```
  SIR : 0.002s   bulk bytes across boundary: 0          (1 shared region)
  COPY: 0.026s   bulk bytes across boundary: 16 MiB     (§6.4)
  correctness: both == serial reference  → PASS
```
This realizes the **actor-model split** the design flagged as the largest MVP
scope risk (component path vs core-module SIR path). Regression-clean: tests
5/5, echo, M1, fairness, supervision all still PASS.

**Honest M3 scoping (deferred, documented):**
- *~~SIR supervision/restart/classification~~ → **resolved in B2**.* SIR
  actors are now `ONE_FOR_ONE`-supervised (`supervise_sir`): a trap is
  classified (§8.4) and restarted from the spawn inputs; `Runtime::monitor`
  works for them. (SIR `ResourceExhausted` accounting — its store has no
  `ResourceLimiter` — remains a minor refinement.)
- *Confined-fault* (§13.3 limitation 2) is **by construction**, not a code
  demo: Wasm memory isolation (wasmtime-enforced) bounds any rogue write to
  the region's own pages — it cannot reach host or another actor's private
  memory. The fixture is read-only anyway. No extra bad-writer fixture built.
- *Cooperative immutability* (§13.3 limitation 1) stands: the engine cannot
  mark linear memory read-only; immutability is the trust-boundary contract.

- `Config` enables shared-memory + multi-memory (**SIR path only**;
  component/Unmanaged actors still import no shared memory — regression-guard
  that the default path stays shared-nothing).
- `wasmtime::SharedMemory`: allocate → producer fill → **seal** →
  `SharedRegionId` → Arc-refcounted → wire as memory-1 import into
  core-module instances per `SpawnSpec`.
- Core-module actor flavor driven by the *same* actor loop via the S1 ABI.
- Budgets: SIR count + total shared bytes (§13.2).
- Benchmark: **SIR zero-copy fan-out vs boundary-copy** — N actors scanning a
  shared columnar buffer vs copy-per-actor (§17/§18).
- Tests pinning the honest limits: a deliberate bad write corrupts shared
  bytes for all readers but does **not** escape the sandbox or touch private
  memory — the confined-fault behavior (§13.3, limitation 2). Document; do not
  pretend immutability is engine-enforced.

**Acceptance gate (§18):** measurable zero-copy win vs copy; confined-fault
demonstrated; default component path provably still shared-nothing.

**Risks:** actor-model split doubles `girder-wasmtime` surface (acknowledged,
§0/§5.4 — budget for it); SharedMemory × async × pooling-allocator
interactions; Wasmtime 44 multi-memory.

---

## M4 — Managed capabilities (incremental)  *(resolve S2 first)*

**Goal:** enforced inter-actor authority when selected (§9); source-portable
with `Unmanaged` (§9.3).

**Status: ✅ COMPLETE (gate met & demonstrated). MVP §15.1 closed.**

S2 resolved (no shim for MVP — see spike table). Delivered the *first
guest-initiated inter-actor `call`* (guest → host import → per-runtime router
task → target → reply → guest; prior milestones were host-driven only).
`CapabilityMode` (`Unmanaged` default / `Managed`); `HostState::call` enforces
`call:<to>`/`call:*` grants from the `SpawnSpec` host-side *before* routing in
`Managed`, no check in `Unmanaged`. `RoutingCtx` threaded through the
supervisor (identical across restarts, §8.5). Measured
(`examples/managed_caps`, one `caller_actor.wasm` binary):
```
  Unmanaged          caller→target : OK:ping
  Managed  +grant    good→target   : OK:ping
  Managed  no grant  bad→secret    : ERR:…capability denied (no grant for call:secret)
  → PASS (same binary all modes; denial is host-side, unforgeable)
```
Regression-clean: tests 5/5 + all 6 gate examples PASS.

**Deferred (documented, per §9.4/§15.2):** full opaque-`CapabilityId`,
cross-actor delegation, revocation, per-subtree `CapabilityMode`, and the
§9.3 binary-portability shim — all post-MVP. ~~A capability-denied result is
mapped to `call-error::callee-failed` with a marker string~~ → **resolved in
A3**: typed `call-error::unauthorized` / `revoked` (all fixtures rebuilt, the
acknowledged component-model cost).

- `CapabilityMode` runtime config (runtime-global; per-subtree deferred).
- **Increment 1 — enforced grants:** opaque `CapabilityId`; O(1) validity/
  ownership check at guarded imports; `Unmanaged` stays a zero-overhead
  no-cap-code path.
- **Increment 2 — delegation + revocation:** transport-mediated scope-narrowed
  child minting (§12); DFS revocation; `CapabilityRevoked` soft /
  `SupervisorKilled` hard.
- S2 guest-side shim → same actor source builds for both modes.
- Metrics: grant/revoke counts (§14.1).

**Acceptance gate (§18):** `Unmanaged` adds zero host overhead and is default;
`Managed` enforces unforgeably; identical actor source runs both modes.

**Risks:** highest-effort subsystem (design-flagged) — keep strictly behind
the mode flag; ship enforcement before delegation/revocation.

---

## Cross-cutting (continuous from M0, not a milestone)

- **Observability (§14):** counters + `tracing` spans on `correlation_id`
  from M0; core/worker-utilization & parallel-speedup is the M1 headline
  metric.
- **Benchmark suite (§17):** grows per milestone; each lands as a CI
  regression gate with a smoke threshold.
- **Test strategy:** unit (core types, mailbox overflow/FIFO, registry,
  stale-ref) → integration (actor loop + real tiny guests) → property
  (mailbox invariants) → confined-fault SIR test → benchmarks-as-acceptance.
- **CI:** build workspace + guest fixtures; run tests + bench smoke.

---

## Risk register (top)

1. **M1 thesis risk** — if multicore speedup doesn't materialize (runtime
   contention, Store ergonomics), the premise is revisited. *This is why M1 is
   early.*
2. **Wasmtime async × epoch × fiber-stack** (M2) — deepest engine-integration
   unknown; prototype in isolation.
3. **Actor-model split** (M3) — SIR ~doubles the wasmtime-layer surface;
   schedule for it explicitly.
4. **Guest toolchain friction** (Phase 0/M0) — establish first or it taxes
   every milestone.
5. **Cooperative immutability** (M3) — a documented *non-enforced* property;
   tests must pin the confined behavior, not assert enforcement.

---

## Immediate next steps

1. ~~S0: component actor WIT world~~ — **done** (`wit/actor.wit`).
2. ~~Scaffold the 4-crate workspace; pin deps~~ — **done** (builds offline).
3. ~~Define `girder-core` types~~ — **done** (3/3 tests).
4. ~~M0 walking skeleton~~ — **done** (round-trip + invariants; gate met).
5. ~~M1 multicore parallelism~~ — **done** (7.88x/12 cores; thesis holds).
6. ~~M2 epoch preemption + minimal supervision~~ — **done** (fairness PASS;
   ONE_FOR_ONE restart/recovery/Down PASS).
7. ~~M3 SIR~~ — **done** (zero-copy fan-out PASS: 0 vs 16 MiB bulk copied).
8. ~~M4 Managed capabilities~~ — **done** (Unmanaged default + Managed
   enforced, same binary; PASS).

**✅ MVP COMPLETE (§15.1).** All milestones M0–M4 done; every §18 gate
demonstrated with a counterfactual and committed. Then hardened, **and the
full Managed capability model delivered** (see the two sections below).
Still post-MVP per §15.2: distributed transport, transparent migration, hot
reload, persistent snapshots, full lineage, guest-observable
component-model async, SIR supervision, and the two documented capability
refinements (incarnation-scoped ownership; the §9.3 source-portability shim).

---

## Hardening pass (post-MVP)

1. **`fmt` + `clippy` gate.** `cargo fmt --all` applied; `cargo clippy
   --workspace --all-targets` is **clean** (the only 2 warnings were trivial
   and in example code — library/runtime crates were already clippy-clean).
   CI enforces both with warnings-as-errors.
2. **Graceful epoch-ticker shutdown.** The detached forever-thread is now
   owned by a `Ticker` (`Arc`-shared); when the last `GirderEngine` clone
   drops, `Drop` clears a flag and **joins** the thread (exits within one
   `EPOCH_PERIOD`). No detached thread outliving the runtime.
3. **Release-profile numbers.** M1 `7.23x`/12 cores (1w 2.037s, 12w 0.282s);
   SIR 0.001s vs COPY 0.015s. *Honest finding:* release ≈ debug, because the
   parallelized compute runs as wasmtime-JITted guest code (cranelift's opt
   level, independent of the host cargo profile) — the host profile only
   affects orchestration overhead, and the speedup ceiling is Amdahl
   (per-run actor spawn + task dispatch), not host codegen.
4. **CI** (`.github/workflows/ci.yml`): toolchain + wasm targets, rust-cache,
   `fmt --check`, `clippy -D warnings`, `cargo test`, build all 5 buildable
   fixtures, then run all 6 §18 gates as smoke checks (grep their verdicts).
   *Authored and locally verified command-by-command; not executed here (no
   runner/remote).*

Regression-clean after all of the above: tests 5/5, all 6 gates PASS.

---

## Post-MVP: full Managed capability model (§9.2/§9.3)

Moves the full model out of §15.2-deferred into **done**.

- **WIT (additive).** `wit/actor.wit` `host` gains `capability` (opaque u64),
  `cap-error`, and `my-caps` / `call-cap` / `delegate` / `revoke`. Additive on
  purpose: the **five existing fixtures were NOT rebuilt** and still
  instantiate — confirming component-model structural import subtyping (a
  component importing a subset is satisfied by a superset host). Verified by
  the full regression.
- **Host capability table** (`girder-wasmtime`): `mint_root` / `check` /
  `delegate` / `revoke` (DFS cascade). Shared per-runtime via
  `Arc<Mutex<CapTable>>` in `RoutingCtx`; root caps minted from
  `SpawnSpec.capability_grants` at spawn.
- **Demonstrated** (`examples/full_caps`, Managed):
  ```
  cap confers authority · forgery by a non-owner → unauthorized ·
  delegate → scoped child · revoke(root) → child cascaded revoked  → PASS
  ```
- Regression-clean: clippy clean, tests 5/5, **all 7 gates PASS**.

**Design choices made (honest, documented):**
- *~~Name-scoped ownership~~ → **incarnation-scoped (resolved in A2)**.*
  Capabilities are now bound to the owning incarnation; a restart mints a new
  incarnation so handles tied to the dead one stop verifying ("caps die on
  restart", §5.2/§8.5). The name→incarnation resolver (spike S3) is injected
  via `RoutingCtx` — no new crate dependency. See the A2 roadmap entry.
- *Explicit `delegate` import* realizes §9.2's semantics without the
  "transport intercepts a `CapabilityId` in the payload" mechanism, which
  would require typed (non-opaque) message payloads. Same security
  properties; simpler and implementable on the current `list<u8>` payloads.
- *§9.3 source-portability shim → resolved (D4): the **simple-case shim
  was a no-op** and is now formally gated.* The additive WIT means
  `Unmanaged` actors simply don't import the cap funcs, and the *same wasm
  binary* loads and runs under either mode (the host enforces against
  `SpawnSpec` grants in Managed mode, ignores caps in Unmanaged). No
  recompile, no shim. Gate
  `d4_same_binary_runs_both_modes_byte_identical` proves it by hashing
  the caller-actor wasm and asserting the bytes stay identical across an
  Unmanaged-success run and a Managed-with-grant run. **Single-source
  for the *full* Managed model** (`call-cap`/`delegate`/`revoke`) stays
  declined — those are Managed-only concepts, and a Rust helper "hiding
  the difference" would just stub them in Unmanaged, which is the same
  no-op property this gate already proves.

---

## Post-MVP: integration test suite

Converts the project from "demonstrated once + CI greps stdout" to
**deterministic regression protection** — the highest-leverage gap at this
maturity.

- `crates/girder-runtime/tests/integration.rs`: 7 `#[tokio::test]`s asserting
  every §18 behaviour — round-trip + `NoSuchActor`; parallel map/reduce
  correctness vs a serial reference; epoch preemption (a tiny call must
  return under a multi-second hog on a 1-worker runtime — deterministic);
  supervision restart + recovery + stale-ref + `Down`; SIR in-place reduce ==
  reference; capability modes; full delegation + transitive revocation.
  Correctness is asserted here; the `examples/` keep the demos + perf numbers.
- `ensure_fixtures()` builds the six component fixtures once (idempotent,
  `OnceLock`-guarded), so `cargo test` is self-contained.
- Totals: **12 tests** (3 core + 2 runtime unit + 7 integration), all green;
  clippy clean incl. the suite.
- CI reordered: cargo-component + fixtures build **before** `cargo test`,
  which is now the authoritative gate; examples run after as
  defence-in-depth demos.

**Design correction surfaced by parallel tests (honest):** the §10.4 pooling
allocator pre-reserves `total_slots × max_slot_size` of *virtual* address
space (~hundreds of GB with the placeholder limits). Fine for one engine per
process (the examples) but pathological when a parallel test binary builds N
engines → multi-TB mmap → failure. Resolution: **default to on-demand
allocation** (correctness-identical; M0 proved it; spawn cost is amortized so
the §2.1 speedup gate is unaffected — re-verified). The pooling allocator
becomes a deliberate opt-in scale knob whose real numbers come from the §17
benchmark (already deferred per §10.4) — not the default. This also makes
embedding multiple `Runtime`s in one process sane.

---

## Post-MVP: the "Amdahl gap" investigation (honest outcome)

**Goal:** close the ~7.2x/12-core speedup gap. **Finding: there is no
significant software Amdahl bottleneck — the gap was a measurement artifact.**

Two correctness-preserving optimizations were made (kept — net-positive
hygiene, regression-clean): the registry `Mutex` critical section no longer
spans the channel send (clone an `Outbox` under the lock, send after), and
`wit_message` now *moves* the message instead of a per-turn deep copy. They
did **not** move the macro speedup.

Three hypotheses were then systematically *falsified* by measurement, not
guesswork:
1. *Harness single-task fan-in* — bumped to 192 tasks × 8M iters
   (work-dominated): still ~7.7x. Not it.
2. *Registry lock / message clone* — repeated runs after the optimizations:
   still 7.0–7.4x (the one-off 11.4x was machine-load noise: an inflated
   1-worker baseline). Not it.
3. *§7.4 epoch preemption* — `GIRDER_BENCH_COOP=1` (preemption off): 7.20x
   vs 7.19x preemptive. Not it.

**Root cause (CPU topology):** the host is an Apple **M2 Max — 8 performance
+ 4 efficiency cores** (12 physical, no SMT). `available_parallelism()=12`
over-counts usable CPU-bound throughput; the 1-worker baseline runs on a fast
P-core. The honest scaling **sweep** now in `examples/parallel_mapreduce`:
```
  workers  speedup
     1      1.00x
     2      1.99x   near-linear
     4      3.97x   near-linear
     8      7.06x   ~88% efficiency across the 8 P-cores
    12      8.26x   8→12 adds only +1.2x (4 E-cores ≈ 0.3x each)
```
Girder scales **near-linearly across the performance cores** — the
shared-nothing actor model has essentially zero software serial overhead. The
deficit vs "12" is entirely the slow efficiency cores. §2.1 is *more*
validated, not less.

**Deliverable = an honest metric.** `examples/parallel_mapreduce` is now a
tunable scaling sweep (1,2,4,8,P) with env knobs (`GIRDER_BENCH_TASKS`,
`GIRDER_BENCH_ITERS`, `GIRDER_BENCH_COOP`) that shows the saturation curve
instead of a misleading "ideal = logical cores". The optimizations stay as
hygiene; the real lesson is to *measure before optimizing* — the gap was in
the measurement, not the code.

---

## Post-MVP: regression-net hardening

Made the just-built suite *trustworthy on the machines that run it* (a
flaky/vacuous net is worse than none).

- **`m2_preemption_prevents_starvation` de-flaked and made non-vacuous.**
  Old version baked an absolute `1500ms` budget that included *cold
  component instantiation* (could exceed it on a slow 2-vCPU CI runner →
  false fail) and used a racy `yield_now` that could let the test pass
  *before the hog even started* (vacuous). New design: warm both actors
  outside the timed window; run an *effectively unbounded* hog (cannot
  finish within `SLOW=15s` at any machine speed); 250 ms settle so the hog
  is provably mid-fiber first. The property — "the tiny call returns at all
  while an unfinishable hog holds the only worker" — is now machine-speed
  independent and a true §7.4 proof.
- Supervision-test timeouts raised to the generous shared `SLOW` constant
  (success paths return in ms, so the margin is free; it only bounds a real
  hang).
- **Stability verified:** the two timing tests run 3× back-to-back,
  deterministic ~5.1 s each, 0 variance. Full strict CI gate reproduced
  locally: `cargo fmt --all -- --check`, `cargo clippy --workspace
  --all-targets -- -D warnings`, `cargo test --workspace` — all green
  (12 tests).
- **Honest caveat:** this validates everything reproducible *without a
  runner*. The CI workflow has still never executed on a real GitHub
  runner (this repo has no remote; I cannot push). Final CI validation
  requires a `git push` to a remote — the one step that remains the
  operator's, called out so it is not mistaken for done.

---

## Post-MVP roadmap (remaining items)

**Sequencing principle** (the discipline that paid off twice this session —
the test suite caught the pooling bug, the Amdahl probe caught a framing
overclaim): *close correctness/trust debts on already-shipped subsystems, and
make the foundation provably trustworthy, before adding net-new scope.* Every
item is "done" only with a committed **integration test** (suite discipline,
not a one-off demo); perf items need an **honest sweep**; items with an open
design decision get a **spike** first. Effort S/M/L; Risk L/M/H.

| ID | Item | Phase | Effort | Risk |
|----|------|-------|--------|------|
| A1 | CI green on a real runner | A | S | M |
| A2 | Incarnation-scoped capability ownership | A | M | M |
| A3 | Typed `cap-error::unauthorized` WIT variant | A | S | M |
| ~~A4~~ | **DONE** — pooling opt-in (`new_pooled`), gate `a4_pooled_thousands_of_actors` (10k), perf sweep `examples/scale` | A | M | M |
| B1 | Loop-actor mode (the unbuilt half of §5.4) | B | M | M |
| B2 | SIR supervision (M3 was explicitly minimal) | B | M | M |
| ~~B3~~ | **DONE** — `ModuleRef::CompiledId`; opaque incarnations on spawn *and* restart (`mint_incarnation`/splitmix64, gate `b3_restart_incarnation_is_opaque`). UUIDv7 declined-by-design (a dep for time-ordering §5.2 doesn't need) | B | S | L |
| C1 | Distributed transport (§12.2) | C | L | H |
| C2 | Backlog (§15.2 remainder) | C | — | — |
| D1 | Untrack fixtures/*/target + .gitignore | D | XS | L |
| D2 | Loop-actor tight-loop-no-recv liveness budget | D | S | M |
| D3 | §17 demo verdicts as real regression-gates | D | M | L |
| ~~D4~~ | **DONE** — §9.3 simple-case shim was a no-op; gated `d4_same_binary_runs_both_modes_byte_identical` | D | S | L |
| E1 | tvm host-side enforcement (untrusted) — **deferred-by-rationale, needs upstream tvm-wasm hook** | E | L | H |
| E2 | Cross-node cap delegation + revocation | E | L | H |
| E4 | Per-subtree `CapabilityMode` on `SpawnSpec` | E | M | M |
| E3 | mTLS + QUIC perf (S7 D6-D8, per-feature) | E | L | M |

### Phase A — make the foundation provably trustworthy

- **A1 CI on a real runner.** The workflow is authored + strict-verified
  locally but has never executed on a runner (no remote; operator must
  `git push`). *We* de-risk it: add a `scripts/ci-local.sh` that runs the
  exact gate, and pre-empt likely Linux/slow-runner deltas (cargo-component
  install time; the timing tests are already slow-runner-safe). **Gate:** one
  green CI run on a remote (the push itself is the operator's step).
  **Status: 🟡 partially done; one landmine fixed.** `scripts/ci-local.sh`
  delivered and dogfooded end-to-end (now 19 integration + 4 engine-config
  + core/transport tests, 6 demos → ALL GREEN) — "green here ⇒ green on a
  runner". The push was made; the run (`gh run 25980193129`) **could not
  start: GitHub billing block** ("recent account payments have failed /
  spending limit") — *not* a code or workflow defect. Blocked on org
  billing (`tegmentum`), an operator action outside the repo.
  **Landmine fixed (this revision):** the T1 `tvm-wasmtime` *path*
  dependency (`../../../tvm-wasm/...`) would have failed `ci.yml` on a
  fresh runner *independent of billing* — a runner checks out `girder`
  alone, so cargo could not resolve the sibling. `ci.yml` now does a
  **dual checkout** (girder + `tegmentum/tvm-wasm` as a sibling, matching
  the local layout), `working-directory: girder` defaults, cache scoped to
  `girder`, and its fixture list re-synced with `ci-local.sh` (incl.
  `tvm-actor`). `ci-local.sh` gained a sibling-presence guard (clear error
  on a girder-only checkout). **New operator prerequisite (honest,
  layered on the billing block):** tvm-wasm is private, so the operator
  must add a read-only `TVM_WASM_PAT` secret (fine-grained PAT / deploy
  key) for the cross-repo checkout — documented in `ci.yml`. The
  green-on-runner gate now needs *both* org billing cleared *and* that
  secret; everything reproducible without a runner stays green.
  **`act` mitigation (this revision):** until the repo goes public and
  the GitHub-hosted runner is free (or the billing block clears), the
  workflow is now runnable locally via [`nektos/act`](https://github.com/nektos/act).
  `scripts/ci-act.sh` executes the *same* `.github/workflows/ci.yml`
  inside `catthehacker/ubuntu:act-latest` (linux/arm64 native on Apple
  Silicon — no QEMU; pattern mirrors `~/git/sqlite-wasm/.actrc`). The
  cross-repo tvm-wasm checkout is now `if: ${{ !env.ACT }}`; under `act`
  the wrapper bind-mounts the local sibling `../tvm-wasm` at
  `/tvm-wasm-local` and a new ACT-only step symlinks it into the
  workspace, so the path dep resolves identically without needing a PAT
  locally. `.actrc` pins the image, architecture, and `--reuse` (so the
  Rust toolchain install + cargo cache survive across runs). This
  doesn't replace the real green-on-runner gate (still needed for
  authoritative CI), but it closes the *practical* feedback gap: every
  workflow change can now be exercised end-to-end before push.
- **A2 Incarnation-scoped capability ownership.** Debt vs §5.2/§8.5: caps are
  name-scoped, so they survive an owner restart (a delegated cap should die).
  **Spike S3:** a name→incarnation resolver across the wasmtime↔runtime
  boundary — reuse the router-channel decoupling pattern (don't add a
  girder-wasmtime→girder-runtime dep). **Gate:** integration test — a
  delegated cap is rejected once the owner restarts as a new incarnation;
  pre-restart handles `unauthorized`.
  **Status: ✅ DONE.** `CapEntry.owner` is now the owning *incarnation*
  (u128), not the actor name; `caller_incarnation()` is host-established from
  `self_ref`. Spike S3 resolved as planned: `RoutingCtx.resolver:
  IncResolver` (`Arc<dyn Fn(&str)->Option<u128>>`), built by the supervisor
  capturing the registry — no new dep, no async channel; `delegate` binds the
  child to the target's *live* incarnation. Roots are now minted by the
  supervisor **per incarnation** (re-derived from the persisted SpawnSpec on
  every restart, §8.5), so a restarted actor regains its grants as fresh ids
  while handles tied to a dead incarnation stop verifying. Gate met:
  `a2_capabilities_are_incarnation_scoped` (delegate-holder restart → cap
  unauthorized; root-owner restart → old root unauthorized + re-minted root
  works). Regression-clean: clippy `-D warnings`, 13 tests
  (`full_managed_caps`, `m4_capability_modes` still green — behaviour
  preserved under incarnation scoping).
- **A3 Typed `unauthorized` variant.** Today capability-denied is a
  `callee-failed` marker string. Add `cap-error::unauthorized` use at the
  `call` boundary. *Honest cost:* adding a case to a component-model
  `variant` is breaking — **all fixtures must rebuild** (acknowledged in the
  M4 notes). **Gate:** `full_caps`/`m4` tests assert the typed variant; all
  fixtures rebuilt; suite green.
  **Status: ✅ DONE.** Added `unauthorized` + `revoked` to the `call-error`
  WIT variant (both §9.3-meaningful, caller-branchable; one breaking change
  regardless, so do both) + `girder_core::CallError::{Unauthorized,Revoked}`.
  The MVP `call` deny path and `call_cap` (Unauthorized/Revoked; NoSuch also
  → Unauthorized, no oracle) return the typed cases; the marker strings are
  gone. All 6 fixtures rebuilt (component-model variant exactness).
  `m4_capability_modes` updated to assert the typed variant. Regression-
  clean: clippy `-D warnings`, 13 tests.
- **A4 Pooling opt-in + the at-scale criterion.** §18 claims "thousands of
  isolated actors within budgets" but nothing exercises it (M1 used 24). Make
  pooling a `GirderEngine` config opt-in (sized from the §17 benchmark, not
  the old placeholder that blew up virtual memory) and add a spawn-rate /
  ten-thousand-actor bench. **Gate:** ≥10k concurrent actors within budget,
  pooling on, honest sweep; on-demand stays the default (multi-`Runtime`
  safe).
  **Status: ✅ DONE.** `GirderEngine::new_pooled()` / `Runtime::new_pooled()`
  opt in; `new()` stays on-demand. Pool sized to the real fixture footprint
  (the cargo-component echo wasm needs ~1.06 MiB min linear memory, found by
  iterating — `max_memory_size` 2 MiB; 12k slots ⇒ ≈24 GiB *virtual*,
  lazily committed, one engine/process). Gate met:
  `a4_pooled_thousands_of_actors` spawns **10,000** actors and sample-calls
  across the range — all live, ~1.4 s. Verified parallel-safe (a4's pooled
  engine + 8 on-demand engines in one test binary: no mmap blow-up — the
  bounded-reservation lesson holds). Regression-clean: clippy `-D warnings`,
  14 tests.

### Phase B — complete the design's promised-but-unbuilt surface

- **B1 Loop-actor mode.** §5.4 promised a *hybrid* turn + opt-in loop model;
  only turn-based exists. `recv`/`reply` are still
  `unreachable!("loop-actor only")`. This is the largest documented-but-
  unbuilt gap (half the headline execution model). Implement the loop driver
  in the unified actor loop; honour `max_resident_loop_stacks` (§10.4).
  **Gate:** a `loop-actor` fixture that `recv`s N messages and `reply`s,
  supervised-restart-safe; integration test + a fiber-stack-budget test.
  **Status: ✅ DONE.** Second bindgen world `bind_loop` reuses the shared
  `host`/`types` via `with` (one `Host` impl, no duplication — the key
  de-risk). `HostState` gained a bridged loop inbox + pending-reply map;
  `recv` blocks host-async and parks forever on close, `reply` fulfils the
  caller's oneshot by host-assigned correlation. `LoopActorInstance` drives
  `run`; `run_incarnation` branches on `exec_mode`, the loop path bridges the
  real mailbox into the guest inbox and `select!`s run-vs-bridge (mailbox
  close ⇒ graceful `Completed`; trap ⇒ `Failed` → supervised restart).
  Loop actors get fairness-yield only, no per-turn `DeadlineExceeded` (a loop
  legitimately runs for life; a tight-loop-no-recv hang is documented as
  deferred). Gate met: `b1_loop_actor_request_reply_and_restart`
  (request/reply ×2, trap → restart → serves). Regression-clean: the
  `run_incarnation` refactor preserved the turn path — full local CI ALL
  GREEN (10 integration tests, all 6 demos). The supervisor now passes the
  inbox by value (recreated per restart) + `exec_mode`.
- **B2 SIR supervision.** M3 was explicitly minimal (no restart/
  classification for SIR). Fold SIR actors into the §8 supervisor + the §8.4
  taxonomy. **Gate:** a SIR actor that traps is restarted from its spawn
  spec; integration test.
  **Status: ✅ DONE.** `run_sir_incarnation` now returns `Termination` +
  `classify_failure`; `supervise_sir` mirrors the component supervisor
  (`ONE_FOR_ONE`, restart-limit + backoff, registry rebind, `Restarted`/
  `Down` monitors). `spawn_sir` registers a monitor channel and spawns the
  supervisor. Gate met: `b2_sir_actor_is_supervised` (valid call OK →
  out-of-bounds offset traps → supervised restart → restarted SIR serves).
  Regression-clean: clippy `-D warnings`, 16 tests. *Refinement now done:*
  the prior framing was inaccurate — SIR stores *do* set
  `store.limiter(...)` in `SirActorInstance::spawn`, so the
  `ResourceLimiter` was already attached; the gap was a hard-coded
  `false` in `sir.rs`'s classify call, which masked any memory-budget
  overrun as a plain `Trap`. Plumbed `SirActorInstance::mem_tripped()`
  (mirroring every other flavor) and routed it through the supervisor's
  `classify_failure` — a SIR module that declares a *private* growable
  memory alongside the imported shared region now classifies a
  budget-overrun trap as `ResourceExhausted`. Gate
  `b2_sir_memory_overrun_classifies_resource_exhausted` proves it via a
  hand-WAT fixture (`fixtures/sir-mem-actor/`): tight 1-page budget +
  `memory.grow $private 10` → limiter denies → `memory.grow` returns -1
  → guest unreaches → supervisor sees `ResourceExhausted`, not `Trap`.
- **B3 Polish.** UUIDv7 `IncarnationId` (the counter is *technically* fine —
  unique, opaque, non-memory-derived — so this is low-value tidiness, noted
  honestly); precompiled-artifact `ModuleRef::CompiledId` (currently errors).
  **Gate:** unit tests.
  **Status: ✅ DONE.** `IncarnationId` is now a counter run through
  `splitmix64` (a bijection → still unique, but opaque/non-sequential —
  §5.2's intent without a `uuid` crate dependency; UUIDv7 deliberately not
  adopted, documented). `Runtime::precompile(path) -> ModuleRef::CompiledId`
  + `spawn` resolves CompiledId from a per-runtime registry (unknown id =
  fail-fast). Gate met: `b3_precompiled_module_and_opaque_incarnations`
  (compile once → spawn many by id; ids scrambled across the full u128;
  unknown id errors). Regression-clean: clippy `-D warnings`, 17 tests (the
  global id change didn't regress any `assert_ne!(old,new)`).

### Phase D — refinements on already-shipped scope

- **D1 Fixture-target hygiene** — `fixtures/*/target/` was tracked; every
  cargo-component build polluted `git status` with ~30 files and any commit
  that wasn't careful captured megabytes of binary churn.
  **Status: ✅ DONE.** `git rm --cached` on the 612 tracked files,
  `.gitignore` gains `fixtures/*/target/`. Working tree clean across builds.
- **D2 Loop-actor liveness budget** — the native loop driver's epoch
  callback only yielded for fairness (the original code comment said "a
  loop actor runs for life; the turn-deadline trap would be wrong here"),
  so a guest wedged in `loop { /* compute */ }` with no `recv`/await was a
  genuine hang. Reframed as *liveness*, not per-turn: `recv`/`reply` reset
  `turn_slices` (canonical loop-actor progress signal); the callback traps
  when too many slices elapse without progress → `DeadlineExceeded`.
  **Status: ✅ DONE.** Plus surfaced a pre-existing classify bug: every
  epoch callback returned `wasmtime::Error::msg(...)` which classified as
  plain `Trap`; new typed `DeadlineExceededError` sentinel routes all
  deadline traps to `FailureClass::DeadlineExceeded`. Gate
  `d2_loop_actor_tight_loop_killed_by_liveness_deadline`. Follow-up
  surfaced under load: a loop-actor's `init` accumulates slices that
  shouldn't bias `run`'s liveness budget — reset on init-return + run-entry.
- **D3 Regression-gated perf demos** — the `examples/` printed
  PASS/INVESTIGATE verdicts but never exited non-zero; ci-local caught
  only correctness regressions. **Status: ✅ DONE.**
  `parallel_mapreduce`/`fairness`/`sir_zerocopy` now `exit(1)` on
  regression with conservative, machine-speed-independent thresholds
  (`GIRDER_BENCH_MIN_SPEEDUP` env-tunable). Replaces the "observed not
  rigorous A/B" caveat from T1 ph.6b.
- **D4 §9.3 source-portability** — see the post-MVP Managed-model footnote.
  Outcome: the simple-case shim was a *no-op* and is now gated; the
  full-Managed-model shim stays declined-by-rationale.

### Phase E — real subsystem work on already-shipped scope

- **E1 tvm host-side enforcement (untrusted) → ✅ DONE (this revision).**
  The originally-deferred framing was right that the substrate needed
  an upstream hook — and that hook now exists: tvm-wasm landed
  `PerActorTvmHost`, a per-store wrapper around `SharedTvmHost` that
  enforces an outstanding-bytes budget without breaking the shared
  substrate. Honest mechanism: per-store accounting + an `overrun`
  flag the embedder polls; the guest sees the existing
  `AllocationFailed` (no WIT change), and the host reclassifies the
  graceful path as fatal *for this actor* because a restart releases
  this actor's regions (substrate-wide exhaustion is still graceful
  because it doesn't). `Budgets::max_tvm_outstanding_bytes` (0 =
  unlimited, default — preserves the T1 ph.3 behaviour exactly) +
  `TvmTurnActorInstance::handle`'s post-turn check + `classify_failure`'s
  `"tvm budget"` arm. Gate `e1_tvm_untrusted_budget_overrun_resource_exhausted`:
  128-byte budget on the existing tvm-actor, 1 KiB write denied,
  Down{Failed(ResourceExhausted("tvm outstanding-bytes budget"))}. The
  pre-E1 deferral was correct about scope (it needed the upstream
  hook); landing the hook turned it into M-effort and clean.

### Phase C — net-new scope (§15.2), largest, spike-gated

- **C1 Distributed transport (§12.2)** — the headline long-term vision and
  the biggest single effort/risk. **Spike S4:** wire format + `Message`/
  handle serialization + node identity; cross-node capability delegation is
  *explicitly out* of the first cut. Sequence: loopback transport → TCP →
  QUIC. **Gate:** two nodes exchange request/reply over TCP; integration
  test; the `ActorName`/incarnation indirection (already designed for this,
  §12) needs no redesign.
  **Status: 🟢 Phase 1 (loopback) + Phase 2 (TCP) + Phase 3 (QUIC, spike
  S7, off-by-default `quic` feature) all DONE & gated. C1 complete bar
  the S4/S7-deferred distributed concerns (auth, supervision, migration).**
  New leaf crate `girder-transport` (serde + postcard + tokio; `girder-core`
  untouched). `WireMsg`/`WireReply` postcard frames; `loopback()` duplex
  exercises real (de)serialization in-process. `Runtime` gained an opaque
  `NodeId`, `connect(peer, end)` (spawns a server routing inbound frames
  through the *unchanged* local registry, one sub-task per request) and
  `call_remote(peer, name, mt, payload)`. Local `ActorName`/§5.3 semantics
  unchanged — cross-node address is `(NodeId, ActorName)`, resolved
  node-side locally (no core redesign, §12).
  **Phase 2 (TCP):** `TcpEnd` — a multiplexed request/reply link over one
  `tokio::net::TcpStream`: `u32`-BE-length-prefixed postcard `Envelope`
  datagrams, a per-connection request-id table demuxing concurrent
  in-flight replies, one writer task serializing socket writes, and
  connection-drop → `Closed` for every waiter (a `closed` flag makes a
  *post-drop* `request` fail fast, never hang — S4 invariant). The
  "behind the same seam" generalization is a closed `enum PeerLink`
  (Loopback | Tcp), **not** a `dyn Transport` trait — the transport set
  is finite and object-safe `async fn` would pull in `async-trait`,
  which the leaf-crate discipline forbids; `connect` takes
  `impl Into<PeerLink>` so phase 1 is byte-for-byte untouched. Phase 3
  (QUIC) is a third variant behind the identical shape.
  Gates met: `c1_two_nodes_request_reply_over_loopback` **and**
  `c1_two_nodes_request_reply_over_tcp` (the *same* two-node assertions —
  A→B round-trip with real serialization, remote-error propagation,
  unknown-peer fail-fast — now over a real `127.0.0.1` socket), plus
  transport unit tests `tcp_concurrent_demux_round_trip` (16 in-flight
  requests on one connection, replies matched by id not order) and
  `tcp_connection_drop_fails_fast`. Regression-clean: clippy
  `-D warnings`, fmt-clean, full girder workspace green (3 core + 2 unit
  + 22 integration + 3 transport + 4 wasmtime[+1 ignored] + 7 demos +
  cli).
  **Phase 3 (QUIC) — spike S7 RESOLVED → BUILT & gated** →
  `docs/S7-quic-transport.md`. `quinn`+`rustls`(ring)+`rcgen` are
  `optional` behind the **off-by-default `quic`** feature
  (`girder-runtime`'s `quic` forwards into `girder-transport`'s) — the
  default build is byte-for-byte the phases-1/2 dep set, leaf-crate
  discipline amended exactly as §11 was (minimal-by-default, opt-in).
  `QuicEnd` is a `TcpEnd` twin reusing `datagram()`/`Envelope`/demux/
  `closed`-fast-fail verbatim over one role-acquired bi-stream; QUIC-TLS
  is substrate-only (per-listener self-signed `rcgen` cert, verification
  off for the `127.0.0.1` gate — real PKI/mTLS S4/S7-deferred). Third
  `PeerLink::Quic` variant, all `#[cfg(feature="quic")]`; phases 1–2 and
  the runtime seam untouched. Gates: `c1_two_nodes_request_reply_over_quic`
  (same two-node assertions over real QUIC) + transport unit tests
  `quic_concurrent_demux_round_trip` / `quic_connection_drop_fails_fast`;
  `ci-local.sh` + `ci.yml` gained a scoped `--features quic` leg after
  the default gate. Full `ci-local` ALL GREEN (default path unchanged +
  QUIC leg). Deferred with rationale (S7 D6–D8): cross-node auth/mTLS,
  QUIC perf (per-request streams / 0-RTT / datagram / migration), and
  QUIC-as-default. C1 phases complete. **S8 cross-node failure detection
  v1 — spike RESOLVED → BUILT & gated** → `docs/S8-cross-node-failure-detection.md`:
  observation-only/node-scoped per §2.3 (no remote restart/`link`,
  `girder-core` + local supervision untouched), detection v1 reuses the
  built phase-2/3 `serve_next→None` substrate surfaced as
  `Runtime::monitor_peer(NodeId)→PeerDown{node}` (emit + peer-drop hook in
  `connect()`), gate `c1_peer_down_observed`, full `ci-local` ALL GREEN
  (default + `--features quic`). **S9 cross-node actor monitor — spike
  RESOLVED → BUILT & gated** → `docs/S9-cross-node-actor-monitor.md`: the
  genuine §15.2 cross-node-*monitor* item (S8 D4),
  `Runtime::monitor_remote(NodeId,ActorName)` delivering the existing
  `MonitorEvent` via an `@sub`/`@evt` runtime control vocabulary over the
  existing request/reply (a runtime-local serde mirror keeps `girder-core`
  dep-free; transport + core untouched), lifetime bounded by S8
  peer-liveness, gate `c1_remote_actor_down_observed`, full `ci-local`
  ALL GREEN (default + `--features quic`). **S10 actor "migration" —
  spike RESOLVED (reframing)** → `docs/S10-actor-relocation.md`: the
  spike *splits* the word — transparent live-state migration is the §2.3
  **anti-goal** (doubly blocked: §15.2 state-snapshots deferred + §5.3
  no-silent-retarget), **not** a backlog item; the honest in-scope
  primitive is **supervised relocation** (respawn the persisted
  `SpawnSpec` on another node, new incarnation, no state transfer,
  explicit addressing — §8.5 restart across the node boundary,
  failure-driven via the S8/S9 detectors, BEAM hot-standby precedent
  §20). The scoping decision was surfaced and the in-scope primitive
  **approved & BUILT & gated**: `Runtime::relocate_on_down(target, spec,
  S9-events)` respawns the persisted `SpawnSpec` on a target node on
  terminal failure `Down` (no state transfer; old name not rebound —
  `StaleReference`), gate `c1_relocation_respawns_on_target`, full
  `ci-local` ALL GREEN (default + `--features quic`). The remaining C1
  surface: remote `link`/restart/supervision-trees (§2.3
  non-goal-adjacent), heartbeat/partition disambiguation, automatic
  transparent failover / cluster membership (§15.2) — each its own
  spike, not started. **S11 cluster membership — spike RESOLVED
  (scoped)** → `docs/S11-cluster-membership.md`: consolidates the three
  items S8/S9/S10 deferred (heartbeat / partition-vs-death / automatic
  failover). Reframed (like S10) — transparent clustering stays
  anti-goal-adjacent (§2.3); the in-scope half is an **explicit opt-in
  failure detector** (`@ping`/`@pong` over the S9 control path → a
  per-peer Up/Suspect/Down view) that **drives the already-built
  `PeerDown`/`relocate_on_down`** with zero API churn, no new core
  failure surface. D5 + gate `c1_membership_detects_wedged_peer`
  (detects a wedged-but-connected peer S8 alone cannot). The decision
  was surfaced and the in-scope half **approved, BUILT & gated**:
  `join_membership`/`monitor_membership` + `@ping` + the idempotent
  `signal_peer_down` down-funnel feeding `PeerDown`/`relocate_on_down`;
  full `ci-local` ALL GREEN (default + `--features quic`). **The C1
  distributed arc is complete at its principled boundary — transport
  ph.1–3 + observe (S8/S9) + recover (S10) + detect (S11). No further
  distributed scope is planned**; the remaining named items (gossip,
  quorum, transparent clustering, remote `link`/restart-trees) are
  anti-goal-adjacent or need a real deployment. The standing gap is the
  operator-side **A1** (green CI on a real runner: org billing +
  `TVM_WASM_PAT`), which no feature work closes.

  **S4 resolution (concrete decisions):**
  - *Node identity.* `NodeId` = opaque random `u128` (same construction as
    incarnations). Cross-node address = `(NodeId, ActorName)`. Local
    `ActorRef` (name+incarnation) and §5.3 semantics are **unchanged**;
    node-scoping lives in the transport layer, not `girder-core`.
  - *Crate.* New `girder-transport` (the post-MVP §16 split). It owns
    serialization; `girder-core` stays dependency-free except an *optional*
    `serde` feature (default off) for derive on `Message`/ids.
  - *Wire format.* Length-prefixed frames; body = `postcard`-encoded
    `WireMsg { to: ActorName, message_type, payload, correlation }`.
    Request/reply extends the existing router pattern: a remote `call`
    frames a correlation; the peer routes into its local registry; the
    reply frames back. Correlation is per-connection.
  - *Phasing.* (1) in-process `LoopbackTransport` (two `Runtime`s, channel
    pair) to validate the routing/serialization seam with a deterministic
    integration test; (2) `tokio::net` TCP; (3) QUIC.
  - *Explicitly OUT of the first cut (honest scope):* cross-node capability
    delegation/revocation (per-node `CapTable`; needs a distributed
    protocol), cross-node supervision (§15.2), partition detection beyond
    "connection drop → `NoSuchActor`/`Cancelled`", and transport TLS/auth.
  - *Why not built autonomously.* The smallest honest increment (loopback +
    TCP request/reply with a real integration-test gate) is still a large,
    multi-session unit (new crate, serialization, async networking,
    connection manager, failure mapping). Doing it hastily would risk the
    green core; the session's rule is *spike before big work, never commit
    shaky*. The spike is resolved so the next session can implement directly.
- **T1 tvm-wasm integration, phases 1–6 (spike S5 → milestone)** —
  **Status: 🟢 DONE & gated.** The §19.2 data-plane substrate wired into a
  real Girder actor: cross-actor sharing, the spill/load lifecycle SIR
  cannot do, honest §8.4-aligned fault taxonomy, region-to-region bulk
  movement that skips guest linear memory, a raw-imports core-module
  flavor (S6-B), and imported-memory true zero-copy (S6-C, parallel to
  SIR — engine-config experiment resolved).
  - *WIT.* New `wit-tvm/` composes `world tvm-actor` = the turn-actor
    contract (`init`/`handle`, `girder:actor/host`) **+** `tvm:memory/
    {manager,bytes}`. Cross-package refs are version-qualified
    (`@0.1.0`). Dual-resolver layout: `deps/` symlinks (wasm-tools /
    `bindgen!`) + explicit Cargo.toml target deps (cargo-component);
    `girder:actor` symlinked to the canonical contract (no dup),
    `tvm:memory` vendored from tvm-wasm with provenance.
  - *Host.* `girder-wasmtime` gains `tvm-wasmtime` (path dep) + a third
    `bindgen!` (`bind_tvm`) reusing Girder's `host`/`types` **and**
    tvm-wasm's generated bindings via `with:` (no duplicate trait impls);
    `HostState: AsMut<SharedTvmHost>`; `add_shared_to_linker` on the one
    shared linker (sync tvm imports coexist with Girder's async ones);
    `TvmTurnActorInstance` mirrors `TurnActorInstance`.
  - *Runtime.* `ExecMode::Tvm` (parallel to B1's `Loop`); the `Runtime`
    owns one `SharedTvmHost`, threaded supervisor→`run_incarnation`→
    `run_tvm`, cloned into every tvm actor — so a region written by one
    actor is readable by another (the point of the integration).
  - *Phase 2 — tiering/spill (the SIR-impossible lifecycle).*
    `Runtime::new_tvm_spill(dir)` builds a **disk-backed**
    `SharedTvmHost` (`with_backing`); `with_engine` now takes the
    substrate (4 ctors pass `SharedTvmHost::new()`). Fixture gains
    `write-spillable` (BlobArena — tvm-core policy: HotHeap/CodeCache/
    DeviceState are *not* spillable; BlobArena/ObjectArena/PageStore
    are), `spill`, `load`. No WIT change (`manager` already imported).
  - *Phase 3 — honest fault taxonomy + the §8.4 graceful rationale.*
    Today a tvm fault leaked as `CalleeFailed("ActorError::Internal(
    \"...escaped nested Debug...\")")`. Fix: (a) runtime —
    `TvmTurnActorInstance::handle` surfaces the actor-error's **clean
    inner message** via `actor_error_msg`, not `{:?}` (tvm-path-scoped;
    turn/loop unchanged — their strings are asserted by the suite); (b)
    fixture — `tvm_msg` maps each `tvm-error` variant to §8.4
    vocabulary (`tvm resource-exhausted: allocation-failed`, `tvm
    invalid-op: stale-handle`, …). **Design finding (honest):** a tvm
    fault is *never incarnation-fatal* — `SharedTvmHost` outlives the
    incarnation, so a restart cannot remediate it (contrast §13.2
    linear memory, fatal precisely because killing the actor frees it).
    So all tvm faults are surfaced **gracefully** (actor survives); a
    fatal+restart mapping would crash-loop pointlessly. Host-side
    enforcement for *untrusted* tvm actors stays deferred (the guest is
    the only party that sees the typed error).
  - *Gate.* Ph.1: `t1_tvm_actor_roundtrips_a_region` +
    `t1_tvm_two_actors_share_one_substrate`. Ph.2:
    `t1_tvm_region_survives_spill_and_load` — actor A writes a spillable
    region, spills it to disk (memory freed), loads it back, and a
    *different* actor reads the original bytes (lifecycle **and**
    cross-actor, under the runtime/supervisor). Ph.3:
    `t1_tvm_fault_is_graceful_and_typed` — a bad handle yields a clean
    `tvm …` taxonomy message (no Debug leak) **and** the same
    incarnation still serves (graceful, not fatal). Ph.4:
    `t1_tvm_region_to_region_copy` — the actor moves a payload region
    A→B via `copy-region` (host scratch only, never through guest
    linear memory) and reads B back intact. Suite 13→**18**; full
    `ci-local` ALL GREEN (fmt mirrors ci.yml, clippy `-D`, 8
    fixtures, workspace tests, 6 demos).
  - *Coupling (honest).* tvm-wasm is a path dep; `cargo fmt --all`
    recurses into it, so tvm-wasm is kept rustfmt-clean in its own repo
    (committed there: `style: apply rustfmt`). A fresh CI checkout needs
    **both** repos at their tips (cross-repo; push both together).
  - *Phase 4 — WIT region-to-region (spike S6 D1), DONE & gated.* New
    fixture `copy` op + `alloc_region` helper: payload region A→B via
    `bytes::copy_region` (host scratch only, never through guest linear
    memory). Component lane — **no fork, no engine-config change, no new
    flavor**; reuses phases 1–3 wholesale. The §19.2 bulk-movement win
    at near-zero risk. Perf (copy-count) stays asserted by tvm-wasm's
    own benches (S6 D3 / §18); the gate asserts correctness under the
    runtime/supervisor.
  - *Phase 5 — S6-B raw-imports core-module flavor, DONE & gated.*
    The speculative perf fork (user: "this is foundational, we can
    justify speculative performance work" — waived S6's measured-need
    gate). A trusted **core-module** actor on the tvm-wasm *raw imports*
    (module `tvm`, plain core-wasm calls, 1 host scratch copy, i32 error
    codes, **no canonical ABI**), parallel to SIR: hand-WAT fixture
    `fixtures/tvm-raw-actor/tvm_raw_actor.wat`, host-owned per-actor
    region (raw imports expose no `create`; `add_raw_imports` needs
    `AsMut<TvmHost>` — no shared variant upstream), `RawTvmState` +
    `RawTvmActorInstance` (girder-wasmtime), `raw_tvm.rs` supervised
    loop + `Runtime::spawn_tvm_raw` (both mirror SIR). **No engine-config
    change needed — confirmed** (that conflict is S6-C's, the
    imported-memory path, not raw imports). Gate
    `s6b_raw_tvm_round_trips_via_raw_imports`: 4 KiB round-tripped
    through the region via raw alloc/write/read, checksum == host
    reference. Suite 18→**19**; full `ci-local` ALL GREEN.
  - *S6-C engine-config experiment — DONE (unified config viable).*
    "An uncertain outcome is what makes it an experiment." Ran 4 probes
    (`girder-wasmtime` test mod `s6c_engine_config_experiment`, kept as
    a committed regression test): **P1** merged Config builds (on-demand
    *and* pooled); **P2** SIR growable `SharedMemory` + bounded imported
    `Memory` coexist under `memory_may_move(false)` (no SIR breakage);
    **P3** imported-memory true zero-copy works (host reads the guest's
    in-place write, no copy call); **P4** §7.4 epoch preemption still
    traps `Interrupt`. Conclusion: **one unified engine — no separate
    engine, no SIR regression, preemption intact.** S6-C blocker gone.
  - *Phase 6 — S6-C imported-memory TRUE zero-copy flavor, DONE & gated.*
    `ImportedTvmActorInstance` (girder-wasmtime) + `imported_tvm.rs`
    supervised loop + `Runtime::spawn_tvm_imported`, parallel to SIR/S6-B.
    Core-module fixture `fixtures/tvm-imported-actor/tvm_imported_actor.wat`
    whose **only memory** is a host-filled tvm `ImportedRegion`
    (`AllocatorKind::Bump`, `PlacementPolicy::for_kind`); the guest
    XOR-reduces it **in place** — no host call, no canonical ABI (SIR S1
    ABI, identical shape). Runs on the plain `GirderEngine` — zero-copy
    *correctness* needs no config change; the `memory_may_move(false)`
    *perf* tuning is applied (below). Per-actor by nature (a `Memory` is
    store-bound; cross-actor sharing is SIR's `SharedMemory`). Gate
    `s6c_imported_memory_zero_copy_reduce`: host fills N u64s, guest
    reduces in place, == serial reference. Suite 19→**20**.
  - *Phase 6b — `memory_may_move(false)` perf tuning, DONE.* Applied to
    `GirderEngine::build_with` (`memory_may_move(false)` + `multi_memory`
    + `custom_page_sizes`, mirroring tvm-wasm's `imported_region_engine_
    config`): with `ImportedRegion`'s `max == min` memory types the JIT
    hoists the region base pointer out of hot loops (LICM). Engine-wide,
    so validated by the **whole suite staying green across every flavor**
    (component/loop/SIR/raw/tvm/imported, on-demand + pooled a4 10k) —
    exactly what the experiment (P1/P2/P4) predicted. Artifact:
    `examples/tvm_zerocopy` (request-time bulk bytes 0 vs whole-dataset;
    correctness == reference; wall-clock *observed*, not a rigorous A/B —
    the §17 benchmark harness stays deferred).
  - *Phase 6c — cross-actor-shared raw substrate, DONE & gated.*
    Upstream `add_raw_shared` landed in tvm-wasm (`b75e5dd`): the
    *minimal correct subset* (alloc/write/read) — locks the shared
    `TvmHost` per call and fetches guest memory **uncached** so no
    per-store `cached_memory` pointer crosses stores (the hazard the
    earlier framing missed; surfaced from source, not hacked). Girder:
    `create_shared_region` + `SharedRawTvmState`/
    `SharedRawTvmActorInstance` (girder-wasmtime) + `shared_raw_tvm.rs`
    + `Runtime::{create_tvm_region, spawn_tvm_raw_shared}`. Fixture
    `fixtures/tvm-raw-shared-actor/…wat` (wr/rd). Gate
    `s6b_raw_shared_cross_actor`: actor A raw-writes a region in the
    runtime's shared substrate, actor B raw-reads the handle, exact
    bytes. Suite 20→**21**; tvm-wasm + Girder full suites green.
  - *Phase 6d — wider shared-raw surface, DONE upstream.*
    `add_raw_shared` is now a **full drop-in peer** of `add_raw_imports`
    (tvm-wasm `119f593`): all 26 funcs (+ dealloc/read_gather/
    copy_region/last_error/the reducer suite), each byte-identical to
    `add_raw_imports` after the uniform `let host = &mut *g;`
    substitution; memory-touching ones uncached. Additive only
    (`add_raw_imports` untouched → existing tvm-wasm suite unaffected);
    tvm-wasm tests `+raw_shared_wider_surface_parity` (sum_u8 +
    byte_histogram). **No Girder code/gate change**: the integration
    path (a Girder shared-raw actor → `add_raw_shared`) is already
    gated by `s6b_raw_shared_cross_actor`; the 23 new ops ride the
    *identical* linker path, so per-op Girder gates would only
    duplicate upstream coverage (same rationale as >4 GB). Girder
    `ci-local` re-verified ALL GREEN against the expanded path dep.
    Honest caveat: `last_raw_error` is shared/racy across concurrent
    shared actors — the per-call return code is the primary, correct
    error channel.
  - *Phase 6e — >4 GB composed regions, DONE (opt-in gated).*
    **Framing correction (honest):** earlier docs called this
    "heavy/runner-hostile" — that conflated the Vec-backed path with
    the *imported* path. Reading tvm-wasm's own
    `cross_region_above_4gib` showed the truth: with
    `memory_may_move(false)` + bounded `MemoryType` (both already in
    `GirderEngine` since phase 6b) three 2 GiB imported regions are
    ~6 GiB *virtual* but **<1 MiB physical RSS** (only touched pages
    fault) — it runs in ~10 ms, not heavy. Added
    `s6c_engine_config_experiment::p5_compose_above_4gib_under_girder_config`:
    on the *actual* `GirderEngine` config (`merged_config`), composes
    3×2 GiB, sparse sentinels at start/mid/end-8 of each, guest reads
    them back via native `i64.load $rN` — proving >4 GiB aggregate
    addressing past the single-memory ceiling. **`#[ignore]`d** (opt-in
    `cargo test -p girder-wasmtime -- --ignored`) — not for slowness but
    to keep the PR-gate process's address-space reservation bounded and
    because tvm-wasm gates the mechanism directly. Verified passing;
    `#[ignore]` confirmed (default gate: `4 passed; 1 ignored`).
  - *Nothing remaining* on the tvm-wasm program — see
    `docs/S6-tvm-fast-path.md`. (Operator-only: A1 billing +
    `TVM_WASM_PAT`.)
- **C2 Backlog**, deferred with rationale, each a one-liner until promoted:
  *work-stealing* (honest reassessment: tokio already work-steals actor-loop
  tasks — an explicit Girder placement engine is only needed for NUMA/
  distributed, i.e. folds into C1, **not** a standalone item); transparent
  migration (depends on C1); hot reload; persistent state snapshots; full
  message-lineage graphs (§14.2); guest-observable component-model async
  (blocked on WASIp3 maturity — a hard external dependency); per-subtree
  `CapabilityMode`; the §9.3 source-portability shim (ergonomics-only,
  lowest value — keep deferred unless single-source multi-mode portability
  becomes a real user need).

**Recommended order:** A1 → A2 → A3 → A4 → B1 → B2 → B3 → (spike S4) → C1.
Rationale: A is small and removes credibility/correctness debt on things
already presented as done; B finishes what the design *promises*; C is the
only genuinely large new surface and should sit on a fully trustworthy,
debt-free core.
