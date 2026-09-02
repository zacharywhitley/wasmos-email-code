# S13 — girder in the browser (OPEN — #2 build in progress; 2 browser gates green)

> **2026-09-02 substrate update — supersedes the D6 pick recorded below.**
> The `@tegmentum/wasi-polyfill` substrate D6 committed to has been retired
> throughout `web/` and replaced with `@tegmentum/wasmos-browser`'s
> runtime-guest interpreter driven through `wit-js-bindgen`'s typed
> `bindRuntimeGuest` facades. Every gate in the log below still holds — the
> substitution is mechanical from the outside: `bootRuntimeGuest` +
> `registerHostProvider` + `parseComponent` + `instantiateWithImports`
> replaces `createRuntimeBindgen`; the `instrumentCore`/`instantiateCore`
> hooks that unlocked the Tier-A auto-component gates were preserved on
> `BootRuntimeGuestOptions` verbatim. `jco transpile` is out of the fixture
> pipeline too (`wasm-tools component unbundle` extracts the embedded core
> for wasm-opt). The historical D6 narrative below is preserved to keep the
> decision log honest; `web/README.md` describes the current substrate.

A **new** design spike, banked like S8–S12 as *a decision and a scoped
plan* — but unlike them **not yet greenlit to build**. The question:
*how can we run girder in the browser?* The honest answer is structural,
so this spike records the substrate analysis, the one architectural seam
that makes a browser port conceivable at all (S12's `girder:host`), the
degraded execution model the browser forces, and a smallest gated
increment to attempt **if** greenlit. Section refs (§) → `DESIGN.md`.

## The reframing: "in the browser" is three different questions

"Run girder in the browser" is not one request. It splits the way S12's
"runtime in wasm" did — into things that are impossible, large, or cheap:

1. **girder-as-a-host, in the browser** — ship the native runtime
   (Wasmtime + Tokio) *into* the browser so it hosts other wasm. This is
   the literal reading and it is **impossible, not merely hard**: the
   browser sandbox forbids the native codegen (`mmap`+exec) Cranelift
   needs, and the browser is *already a wasm host* — you cannot nest a
   second JIT engine inside it. "girder in the browser" can therefore
   **never** mean "girder compiled to wasm and run." **Anti-goal /
   out of model.**
2. **The browser AS the engine** — drop Wasmtime; use the browser's own
   `WebAssembly` engine as the executor and re-implement the runtime
   plane (scheduler, mailboxes, supervision mechanism, instantiation)
   against browser primitives, behind `girder-core`'s seams. This is the
   *true* port. It is large, and it forces a tiered preemption model
   (D4, resolved). **In scope; this is the path (D2).**
3. **The browser as an edge node over the transport** — the native
   runtime stays on a server; the browser is just a participant that
   sends and receives messages over a browser-reachable transport
   (WebTransport / WebSocket). Lowest surgery, and the most §2.3-honest
   reading (girder was never a transparent distributed system; a browser
   tab is simply another node that speaks the wire). **Declined (D2):** it
   runs no actors in the browser, so it does not answer the question.

The decisive framing: **girder is a host that embeds an engine; the
browser is itself a host.** So a browser girder is never a recompile — it
is either a *re-implementation of the runtime plane against a different
substrate* (#2) or a *client that talks to a native runtime* (#3).

## What exists / the precise gap

Grounded in the tree as it stands:

- **`girder-core` is genuinely portable.** Its `[dependencies]` is empty
  and it has **zero** `tokio::` references — it compiles to `wasm32`
  untouched. The vocabulary and any pure scheduling/supervision logic
  living there is the one asset that crosses the boundary for free.
- **Everything below core is substrate-bound.** Four hard dependencies,
  each confirmed, have **no** browser equivalent:
  - Cranelift JIT — `Engine::new(&config)` with the `cranelift` feature
    (`girder-wasmtime/src/lib.rs:714`). The browser runs its *own* engine.
  - An **OS-thread epoch ticker** — a `std::thread` named `girder-epoch`
    calling `increment_epoch()` (`girder-wasmtime/src/lib.rs:723`). The
    browser has no equivalent way to preempt running wasm.
  - **Multi-thread Tokio** — `rt-multi-thread`, 39 `tokio::` sites across
    `girder-runtime`. No threads/epoll on the JS event loop.
  - **Native sockets** — `tokio::net` TCP + QUIC in `girder-transport`.
    The browser exposes only WebSocket / WebTransport / fetch.
- **The actors themselves already target wasm** (`wasm32-unknown-unknown`
  guest fixtures), but they are *components* (`girder:actor` world). The
  browser runs **core** wasm only; running a component in the browser
  needs `jco transpile` (Bytecode Alliance) to lower it to JS glue + core
  wasm. That path is mature enough to rely on.

The gap S13 names: **the runtime plane has no substrate abstraction.**
There is no `Engine`/`Executor`/`Backend` trait — `girder-wasmtime` *is*
the substrate, hardcoded. A browser port is therefore a *second backend*,
not a flag; the only existing seam that points the way is S12's.

## The seam that already exists — S12

S12 split the system into **`girder:host`** (the thin pass-through *the
host implements* — `restart`/`stop`/`is-up`/`set-timer`/`deliver`/
`instantiate`) and **`girder:control`** (the policy the wasm control-actor
*exports*). That split is exactly the lever for the browser:

> In the browser, you re-implement `girder:host` in **JS/TS over the
> browser's own `WebAssembly` API + the event loop**, instead of in
> native Rust over Wasmtime + Tokio. The control-actor and the
> application actors are already wasm components — `jco` lowers them and
> they port **unchanged**.

So the **control plane is portable; the runtime plane is what gets
rewritten.** S12 did not anticipate the browser, but by factoring the
host into a typed pass-through it drew the line a browser backend would
need anyway. This is the strongest reason the port is *conceivable* at
all rather than a from-scratch rewrite.

## The browser substrate: `@tegmentum/wasi-polyfill`

The #2 path needs a browser-side WASI host + component loader + capability
gate. That substrate already exists in-org: **`@tegmentum/wasi-polyfill`**
(`~/git/wasi-polyfill`, MIT, `0.1.0`) — the sibling of `tvm-wasm` (which
girder already path-deps), so the upgrade-cadence coupling is an
*established, accepted* pattern (§11 / `tvm-wasm` precedent), not a new
risk. It is the chosen browser **target** (user direction). What it
provides, all built (WASIp1/p2/p3 "complete", 77 test files):

- **Runtime component loading** — `RuntimeBindgen` / `ComponentLoader`
  transpile a component to JS + core wasm *at runtime* via jco's browser
  build and instantiate from `.wasm` bytes or a URL. This **is** D3's jco
  step, wrapped and productized — girder's actor and control components
  load with no pre-transpile build step.
- **The WASI imports actors need** — the §11 amendment lets `girder:actor`
  worlds import `wasi:*` as typed capabilities; the polyfill *provides*
  exactly those (`random`, `clocks`, `io`, `cli`, `filesystem`, `sockets`,
  `http`, …) as the `imports` for `WebAssembly.instantiate`.
- **A capability policy engine** — `createPolicy({defaultAllow, allow,
  deny, …})`, `Safe`/`Cli`/`DenyAll` presets. This is structurally
  girder's §9 `CapabilityMode` (Unmanaged/Managed) on the browser side —
  the same allow-by-grant discipline, same shape.
- **`wasi:threads` over Web Workers** — the exact plumbing D4's
  *worker-per-shard* model needs (`terminate()` as the kill primitive).
- **A WebSocket socket gateway** (`ws-gateway`) + native WebSocket — the
  browser-reachable transport D5's #3 edge node needs (tunnels TCP/UDP, or
  speak the wire directly).
- **A deterministic test harness** — seeded random + virtual clocks. This
  directly answers §11.1: importing `wasi:random`/`wasi:clocks`
  reintroduces nondeterminism, and the harness makes a browser gate
  deterministic *anyway* — so `c13_*` gates can be reproducible despite
  WASI imports.

**The precise division of labour.** The polyfill is WASI + browser-host
interfaces + a generic component loader + a capability framework. It does
**not** know about `girder:host` / `girder:control` (those are girder's
own WIT, not `wasi:*`). But its **plugin / import-provider** architecture
(`registerPlugin`, the returned `imports` map) is exactly where they are
registered — as custom plugins alongside the `wasi:*` ones, governed by
the **same** policy engine. So a browser girder is: **the polyfill** (WASI
host + loader + policy + workers + WebSocket) **+ girder's runtime-plane in
JS/TS** (scheduler, mailboxes, supervision mechanism, the `girder:host`/
`girder:control`/`girder:actor` plugins) **+ `girder-core`'s vocabulary,
compiled to wasm32 or mirrored in TS.** The polyfill is the substrate; the
girder runtime-plane is the layer on top.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| **D1** | **"girder in the browser" ≠ "girder compiled to wasm." Nesting the native host inside the browser is an anti-goal — it is impossible, not just costly.** The browser sandbox forbids the native codegen Cranelift needs, and the browser is already a wasm host; a second engine cannot live inside it. | Same irreducible finding as S12-D1 from the other side: only a native runtime can own an engine. In the browser, the *browser* is that native runtime — so girder cannot *be* the engine there; it can only *use* the browser's engine (#2) or *talk to* a native one (#3). |
| **D2** | **#2 (browser-as-engine) is the path; #3 (edge node) is declined; #1 (nest the host) stays an anti-goal.** #3 was originally ranked first as the cheapest reading, but it only makes a *server-side* girder *reachable* from a tab (a thin RPC client) — it runs no actors in the browser, so it does not answer the question. | The user's call, and the honest one: #3 dodges the whole question — and, conveniently, the D4 preemption problem — by not running anything in the browser. It is also redundant given D6: you would not pull in a WASI *component-running* substrate (`@tegmentum/wasi-polyfill`) merely to send WebSocket frames. So the effort goes to #2 — actually running actor components in the browser over the polyfill (which D6 materially de-risks: it supplies the WASI host, loader, policy, workers, transport, so #2 is the girder runtime-plane *on top of* a built substrate, not a from-scratch backend). D4 (preemption) is therefore resolved (density + worker escape), not sidestepped. |
| **D3** | **The S12 `girder:host` seam is the template for #2.** A browser backend re-implements `girder:host` (and registers `girder:control` + `girder:actor/host`) as **plugins on `@tegmentum/wasi-polyfill`** (D6) — its plugin/import-provider framework + event loop, *not* raw `WebAssembly` glue; `girder:control` and the `girder:actor` components load via the polyfill's `RuntimeBindgen` (jco) unchanged. The runtime plane (scheduler/mailbox/supervision mechanism/instantiation) is rewritten in JS/TS behind `girder-core`. | The control plane is already wasm and substrate-agnostic by construction (S12). Reusing the seam means a browser port inherits the supervision *policy* for free and only re-homes *mechanism* — exactly the mechanism/policy split S12-D1 drew. The polyfill turns "re-implement the host over `WebAssembly`" into "register three plugins," because girder's host capabilities and the polyfill's plugin model are the *same* allow-by-grant shape (§9 ≈ the polyfill policy engine). |
| **D4 (RESOLVED — density + worker escape)** | **Preemption is tiered by actor world, mirroring native's two-job epoch.** Native epoch does two jobs the browser cannot do *inside one synchronous wasm call*: a **mid-turn fairness yield** and a **deadline trap** (turn-actor `girder-wasmtime/src/lib.rs:824`; loop-actors get the yield only, never the trap, `lib.rs:1102`). Browser resolution: **Tier C (default)** — trusted bounded **turn-actors** run cooperatively in one shared JS context, the TS scheduler interleaving them at *turn boundaries* (the §5.4 reduction-boundary model — *more* faithful to "never mid-fiber" than native's mid-turn yield); maximum density (§18 thousands-of-actors). **Tier W** — **loop-actors** and untrusted/unbounded actors each run in a Web Worker (the polyfill's `wasi:threads`, D6); `Worker.terminate()` is the `DeadlineExceeded`/`SupervisorKilled` mechanism (a runtime watchdog terminates a worker past its deadline) and the trap-isolation boundary — it even **closes** the native loop-actor-hang gap (`lib.rs:1102` defers it; Tier W can kill it). **Tier A (mechanism BUILT; auto-instrumentation deferred)** — a `@yield` reduction-boundary hook gives the shared context mid-turn fairness + kill (gates `c13_tier_a_fairness`/`c13_tier_a_kill`); the remaining piece is the binaryen back-edge pass to insert `@yield` automatically (software epochs = literally what BEAM does) rather than the actor hand-instrumenting. The runtime picks the tier from the actor *world* (as native picks epoch behavior from the world); operators may promote a turn-actor to Tier W. | The user's call (density default), and the BEAM-faithful one: BEAM is **density + reduction-scheduling**, not a process per actor — so Tier W (worker-per-actor) is the thing BEAM *avoids*, the escape, not the default. **Honest delta:** Tier C cannot `DeadlineExceeded` a runaway *single turn* (native can); the mitigation is explicit — a possibly-runaway turn-actor belongs in Tier W or gets Tier-A instrumentation. Everything else is preserved: §7.4 fairness *across* actors (turn-granular in C, OS-preemptive in W), §18 no-starvation for bounded turns, §8.4 kill for the unbounded. Staged: v1 = Tier C (the D5 walking skeleton's home), then W, then A. |
| **D5 (BUILT & gated)** | **Walking skeleton — one girder actor, one turn, in the browser.** `web/` (`@girder/web`): the §11-clean `echo` turn-actor component (`wasm32-unknown-unknown`, imports only the type-only `girder:actor/types`) is loaded in headless Chromium via the polyfill's `RuntimeBindgen` (jco transpiling **in the browser**) and drives **one** message turn end-to-end — `send → handle → reply`. No scheduler, no mailbox, no supervision, no host plugin yet (echo never calls `girder:actor/host`). **Gate `c13_actor_turn_in_browser`** (`web/tests/echo.spec.ts`, Playwright/Chromium) — green: the echo round-trips in a real browser. **Increment 2 — the `girder:actor/host` plugin (BUILT & gated):** the `greet` turn-actor *calls* `girder:actor/host` (`self-ref`/`log`/fire-and-forget `send` — the non-suspending UNMANAGED imports, §9.1); the host is a TS plugin (`web/src/host.ts`) passed to RuntimeBindgen as `additionalImports` (merged straight into jco's import map under `girder:actor/host`). **Gate `c13_host_import_plugin`** (`web/tests/host.spec.ts`) — green: the reply is derived from the host-assigned name (`self-ref` round-tripped), and `log` + `send` reached the host. **Increment 3 — the Tier-C scheduler (BUILT & gated):** `web/src/runtime.ts` (`BrowserRuntime`) — a name→actor registry, a per-actor mailbox, and a cooperative turn scheduler that runs one turn per actor per pass, yielding at the turn boundary (§5.4, never mid-turn) until quiescent; `host.send` now routes into the target's mailbox. **Gate `c13_scheduler_relay`** (`web/tests/scheduler.spec.ts`) — green: `fwd` (forward-actor → target `sink`) relays its message via `host.send`; the scheduler routes it and runs `sink`'s (echo's) turn — two interleaved turns, then quiet. **Increment 4 — supervision (BUILT & gated):** the scheduler catches a trap (a `WebAssembly.RuntimeError` thrown from `handle`, §8.4 Trap) and restarts the actor as a fresh incarnation up to `restartLimit`, then it goes **Down** (§8.3/§8.5). **Gate `c13_supervision_restart`** (`web/tests/supervision.spec.ts`) — green: `faulty` traps, restarts twice (limit 2), a restarted incarnation serves a healthy message (recovery), then Down stops serving. **Increment 5 — the S12 control plane in the browser (BUILT & gated):** the wasm control-actor (`web/src/control.ts`, `girder:control` world + a `girder:host/ctl` TS plugin) is installed as the supervision *policy* (`BrowserRuntime.setControlActor`, the analogue of `Runtime::set_control_actor`); on a trap the runtime calls its `on-child-exit` for restart-vs-escalate (host owns the count, §8.3). **Gate `c13_control_actor_governs_supervision`** (`web/tests/control.spec.ts`) — green: wasm `limit=2` with the native limit at 100 ⇒ the *wasm* decision governs (3 restarts, then escalate → Down), the browser twin of S12 `c12_wasm_supervisor_restart_decision`. **Increment 6 — request/reply via JSPI (BUILT & gated, on D7):** a JSPI-transpiled `caller` (`spawn(..., { async: true })` → `asyncMode:'jspi'`, the `call` import suspending, `handle` promising) does `host.call('echo','ping')`; the guest fiber **parks** while the now **cooperatively-concurrent** scheduler runs `echo`'s turn, whose correlated reply resolves the call and resumes the caller → `OK:ping`. **Gate `c13_call_request_reply`** (`web/tests/call.spec.ts`) — green: the §10.3 host-async path works in real Chromium. **Increment 7 — §8.4 graceful `actor-error` vs trap (BUILT & gated):** a returned `Err` surfaces as jco's `ComponentError` (not a `WebAssembly.RuntimeError`), so the supervisor classifies it `actor-error` — a handled reply, not a failure — and does **not** restart. **Gate `c13_actor_error_not_a_failure`** (`web/tests/actor-error.spec.ts`, `fallible-actor`) — green: `Err` on `"fail"` then a served `"ok"`, zero supervision events. **Increment 8 — loop-actors / `recv` (BUILT & gated):** the `loop-actor` world (§5.4) — `run` once for life, driving itself via suspending `host.recv` + `host.reply` (JSPI: `recv` async, `run` promising); the runtime wakes a parked `recv` on delivery and resolves `reply` to a caller's correlation. **Gate `c13_loop_recv_reply`** (`web/tests/loop.spec.ts`) — green: a turn `caller` does `host.call` against `looper` (loop-echo), which `recv`s and `reply`s → `OK:ping`. (Loop-actor *supervision* is terminal/Down in v1 — restart needs loop-activity quiescence tracking, deferred.) **Increment 9 — the control plane *drives* mechanism (BUILT & gated):** the control-actor's `ctl.restart`/`ctl.deliver` calls (recorded as structured actions during the synchronous `on-child-exit`, applied by the runtime *after* it returns — no re-entrancy) carry out **one-for-all**. **Gate `c13_control_one_for_all`** (`web/tests/one-for-all.spec.ts`) — green: group `{a,b,c}` in the wasm policy; crashing only `a` restarts healthy `b`,`c` (`supervisor-killed`) — the browser twin of S12 `c12_one_for_all_restarts_siblings`. (`instantiate`/`set-timer`-tick driving deferred.) **Increment 10 — Tier W (BUILT & gated, D4a):** a per-actor Web Worker (`web/src/worker.ts` + `web/src/tier-w.ts`) — the polyfill runs *inside* the worker; `worker.terminate()` is the kill primitive, used as the `DeadlineExceeded` (§8.4) runaway-kill the cooperative Tier-C scheduler cannot perform. **Gates `c13_tier_w_turn`** (a healthy turn round-trips through a worker) and **`c13_tier_w_terminate`** (a `spin-actor` looping forever is killed by `terminate()` when its deadline fires) — green. The D4 *escape* for loop-actors / the unbounded, not the default (BEAM is density, not a process per actor). (`WorkerActor` is driven directly today; routing it into the registry/`send`/supervision is follow-on.) **Increment 11 — proactive tick (BUILT & gated, §2f):** a `ctl.set-timer` the policy drives at init starts a runtime timer that drives the control-actor's `tick` on that cadence; the policy `ctl.restart`s on each tick. **Gate `c13_proactive_tick`** (`web/tests/tick.spec.ts`) — green: a never-failing actor restarted purely by the timer (no failure). **Increment 12 — instantiate from template (BUILT & gated, §2g):** `registerTemplate` + the `instantiate` ctl action — the control-actor `ctl.instantiate`s a new actor from a registered template. **Gate `c13_control_instantiates_from_template`** (`web/tests/instantiate.spec.ts`) — green: crashing `trigger` brings a `standby` into being from a template, which then serves a message. `girder:host/ctl` is now fully driven from the browser (restart/is-up/set-timer/deliver/instantiate). **Increment 13 — loop-actor supervision (BUILT & gated):** a loop-actor `run` trap is supervised like a turn trap via a shared `superviseTrap` (restart → re-run, up to the limit, then Down). **Gate `c13_loop_actor_restart`** (`web/tests/loop-restart.spec.ts`) — green: loop-echo with limit 1 restarts once then escalates (the gate polls, as loop supervision is async — re-instantiation transpiles). **Increment 14 — Tier-W registry integration (BUILT & gated):** a `'worker'` kind in the registry, dispatched by the scheduler (postMessage with a deadline; a deadline-kill → `superviseTrap`). **Gates `c13_worker_routed`** (a turn `host.call` routes to a worker echo via the registry → `OK:ping`) and **`c13_worker_deadline_restart`** (a worker spinner exceeds its deadline, the runtime terminate()s + restarts it). `send`/`call`/supervision now reach Tier-W actors through the registry. **Worker→main outbound routing (BUILT & gated):** a Tier-W actor's host plugin bridges outbound `send`/`call` back to the main runtime over postMessage (the worker's `call` suspends via JSPI until the main runtime posts the reply); the scheduler's `drain` gained a wake signal so an async outbound-call delivery re-pumps. **Gate `c13_worker_outbound_call`** — a caller-actor in a worker calls a main `echo` and resumes with `OK:ping`. A Tier-W actor is now a full participant, not a leaf. **Tier A — shared-context preemption MECHANISM (BUILT & gated):** an actor yields at a reserved `@yield` hook (a `host.call` the runtime intercepts); the runtime **interleaves** long turns (mid-turn fairness) and **kills** a yielding runaway past its deadline by rejecting the yield (DeadlineExceeded **without** a Web Worker) — the two things D4 said a single shared context couldn't do. **Gates `c13_tier_a_fairness`** (two long turns interleave a,b,a,b) + **`c13_tier_a_kill`** (a yielding runaway killed mid-turn, no worker). **Automatic** instrumentation is now also **BUILT & gated** (no source cooperation): `wasm-opt --log-execution` rewrites a core module's loop headers to call `env.log_execution`, and the runtime supplies it as a JSPI Suspending import (`web/src/auto-instrument.ts`) — fairness + mid-turn kill. **Gate `c13_tier_a_auto_instrument`**: a vanilla tight infinite loop (`fixtures/autoloop/autoloop.wat`) is auto-yielded and killed, the actor never cooperating — software epochs, exactly what BEAM does. And it now works on a real **component** too: jco's instantiation-mode glue exposes `instantiate(getCoreModule, imports, instantiateCore)`, and `instantiateCore` is an **injection seam** — a custom one supplies the instrumented core module's `log_execution` (which the component never declared), so a CPU-bound component loop is auto-killed. **Gate `c13_tier_a_auto_component`** (`web/src/auto-component.ts`, build-time jco + `wasm-opt --log-execution`): the `spin` component's runaway is killed mid-loop, no worker / JSPI / cooperation. (The earlier "infeasible without compiler support" claim was wrong — the `instantiateCore` seam threads the import in.) **Component mid-turn fairness (BUILT & gated):** the final residual is closed by **selective instrumentation** — `web/scripts/instrument-fair.mjs` keeps the yield only in `handle` and neutralizes it in the non-promising ABI plumbing by swapping `call $log_execution` → `drop` (identical stack effect, no suspension point), so a JSPI Suspending yield only ever fires under the promising `handle`. **Gate `c13_tier_a_component_fair`**: the `spin-fair` component suspends mid-loop each iteration (fairness) and is killed at a yield past the deadline. Tier A is complete for components — sync kill *and* JSPI fairness+kill. The §18 no-starvation invariant now holds at every tier in the browser. | The M0 walking-skeleton analogue, re-homed to the browser: the smallest thing that proves the chosen substrate (D6) runs *girder's own* components — not just any wasm — and completes a turn. Increment 2 proves the **custom-import** wiring (girder's own `girder:actor/host`, not `wasi:*`, is a plugin on the same polyfill mechanism); increment 3 is the **Tier-C runtime-plane core** (registry + mailbox + cooperative scheduler — the thing that makes `send` deliver and the §18 density model real); increment 4 is the **supervision half** (trap → bounded restart → Down, §8.3/§8.5); increment 5 puts the **S12 wasm control plane in the browser** (the control-actor decides restart-vs-escalate, the native limit demoted to a fallback); increment 6 lands **request/reply via JSPI** (D7) — a suspending `host.call` parks the guest while a cooperatively-concurrent scheduler runs the callee and resumes the caller. **Honest divergence from S0–S12:** these gates live in the browser e2e harness (Playwright), a different gate substrate than the `c12_*` Rust tests, and a separate leg from `scripts/ci-local.sh`. Next increments: `recv` for loop-actors (the `loop-actor` world — `call` for turn-actors is done), the §8.4 graceful `actor-error` vs trap split, the control-actor *driving* mechanism (group fan-out via `ctl.restart`, the proactive `tick` — recorded today, not acted on), then Tier W (Web Worker + `terminate()`) for loop-actors and the unbounded. |
| **D6** | **The browser execution substrate is `@tegmentum/wasi-polyfill` (user direction), not a hand-rolled WASI host.** It provides the WASI imports (`wasi:*` typed capabilities, §11), runtime component loading (`RuntimeBindgen` = jco, D3), a capability policy engine (≈ §9 `CapabilityMode`), `wasi:threads`/Web Workers (D4a), a WebSocket/`ws-gateway` transport (D5/#3), and a deterministic test harness (≈ §11.1, makes `c13_*` gates reproducible). `girder:host`/`girder:control`/`girder:actor/host` are registered as **custom plugins** on it. | Sibling tegmentum repo, like `tvm-wasm` (which girder already path-deps) — the upgrade-cadence coupling is the *same accepted pattern* (§11), not new risk. Reusing a built, tested (77 test files), in-org substrate beats re-implementing WASI for the browser, and its plugin/policy architecture is already the girder host-capability discipline in TS. **Honest caveat:** it is `0.1.0` (early) and does not know `girder:*` WIT — those are net-new plugins girder writes. |
| **D7 (SPIKE RESOLVED — async via JSPI)** | **Suspending `call`/`recv` (§10.3) use JSPI, not asyncify.** A synchronous-looking WIT import that suspends the guest becomes genuinely async in the browser via **JSPI**: jco 1.15.3 `--async-mode jspi --async-imports 'girder:actor/host@0.1.0#call' --async-exports handle` emits `new WebAssembly.Suspending(...)` (the import) + `WebAssembly.promising(handle)` (the export). **Proven end-to-end in node**: the `caller-actor`'s `handle` calls `host.call`, suspends until a later-tick reply, and resumes → `OK:pong-from-peer`; `handle` returns a Promise. JSPI is present in node 25 **and** the target Chromium 148 (`WebAssembly.Suspending`/`promising` are functions — verified). Per-actor & per-import: only call/recv-using actors transpile async (it makes `handle` promising); the Tier-C scheduler already `await`s, and the guest yields at the call/recv suspension point — a §5.4 reduction boundary, cooperative, so it stays Tier C (consistent with D4). | JSPI is the clean path — no asyncify code-size/perf bloat (and asyncify is not even a jco `--async-mode` choice in 1.15.3); it is broadly shipped by 2026 (Chrome 137+). **Build prerequisite (the spike's other finding):** the polyfill's `RuntimeBindgen` does **not** forward async options to `jco.generate` today (only name/instantiation/tlaCompat/base64Cutoff/noNodejsCompat; `jcoOptions` has no async fields), so the build needs either **(a)** a small polyfill extension forwarding `asyncMode`/`asyncImports`/`asyncExports` (recommended — keeps the runtime-transpile substrate uniform; propose upstream, in-org), or **(b)** pre-transpiling async actors with the jco CLI at build time. The build — a `girder:actor/host` `call`/`recv` routing request/reply through the mailbox, a per-actor async flag, and awaiting async handles — is the next increment. |

## Deliberate omissions (deferred / anti-goal — explicit)

| Item | Status | Why |
|---|---|---|
| **Nesting the native host (Wasmtime + Tokio) inside the browser** | Anti-goal / impossible (D1) | Sandbox forbids Cranelift's native codegen; the browser is already a wasm host. No engine-in-engine. |
| **The edge node (#3) — a thin RPC client over a browser transport** | Declined (user, D2) | Makes a *server-side* girder reachable from the browser but runs no actors there, so it does not answer "run girder in the browser"; redundant given D6's component-running substrate. Analyzed and recorded, not pursued. |
| **The full browser-as-engine executor (#2) in one step** | Deferred / staged (D2/D5) | The path, but not a single leap: the girder runtime-plane (scheduler/mailbox/supervision) on top of the polyfill + the `girder:*` plugins is a milestone. D5 stages it — walking skeleton first, then mailbox/scheduler, supervision, worker-per-shard. |
| **Engine-fair *mid-call* epoch preemption in a shared context** | Not achievable in Tier C (D4) | No browser primitive preempts running wasm; mid-turn fairness/kill needs Tier W (`Worker.terminate()`) or Tier A (instrumentation). Resolved by tiering, not by a single mechanism. |
| **Automatic Tier-A instrumentation** | BUILT (core modules + components); mid-turn fairness-for-components deferred (D4) | `wasm-opt --log-execution` + an injected `log_execution` auto-kill a non-cooperating CPU-bound loop — for core modules (`c13_tier_a_auto_instrument`, JSPI yield+kill) and real components (`c13_tier_a_auto_component`, via jco's `instantiateCore` seam, sync kill). Remaining nuance: mid-turn *fairness* for components needs JSPI + *selective* instrumentation (handle+callees only — `--log-execution` also hits the non-promising ABI plumbing). |
| **Transparent location independence** (a browser actor and a native actor indistinguishable, silently re-addressed) | Anti-goal-adjacent | §2.3 / §5.3, exactly as S10/S11 held the line. A browser node is an *explicit* node; refs to a gone actor stay `StaleReference`, never silently rebound. |
| **The data plane in the browser** (SIR / tvm-wasm zero-copy, >4 GB, shared native regions) | Out of scope for v1 | wasm32 in the browser caps linear memory at 4 GB and has no shared *native* regions; the §19.2 data-plane substrate does not cross. The browser path is control-plane/messaging first. |
| **Distributed browser↔native clustering** (membership, gossip, quorum spanning tabs and servers) | Anti-goal-adjacent | Past the C1/§2.3 boundary S11 closed at its principled edge. S13 #3 is point-to-point edge messaging, not cluster expansion. |

## Status

**OPEN — #2 build started; D5 walking skeleton BUILT & gated.** The
substrate verdict (D1) and the degraded-preemption finding (D4) are firm
conclusions; the three readings (D2), the S12-seam template (D3), and **the
chosen browser target — `@tegmentum/wasi-polyfill` (D6)** — are recorded;
and the **first increments are now built**: `web/` runs girder turn-actors
in headless Chromium over the polyfill's `RuntimeBindgen` — five `c13_*`
gates green: `c13_actor_turn_in_browser` (echo, one turn),
`c13_host_import_plugin` (the `greet` actor driving `girder:actor/host` via
a TS plugin), `c13_scheduler_relay` (the Tier-C `BrowserRuntime` routing a
`send` between two actors), `c13_supervision_restart` (a trapping actor
restarted to a limit, then Down), `c13_control_actor_governs_supervision`
(the S12 wasm control-actor deciding restart-vs-escalate), and
`c13_call_request_reply` (a suspending `host.call` round-tripping via JSPI),
`c13_actor_error_not_a_failure` (a graceful error not restarting), and
`c13_loop_recv_reply` (a loop-actor `recv`/`reply`/`run`), and
`c13_control_one_for_all` (the control plane driving a one-for-all restart),
`c13_tier_w_turn`/`c13_tier_w_terminate` (a worker-isolated actor + the
`terminate()` runaway-kill, Tier W), `c13_proactive_tick` (a timer-driven
restart), and `c13_control_instantiates_from_template` (the control plane
spawning from a template). The honest headline: *as it stands girder cannot run in the
browser, because it is a Wasmtime+Tokio host and neither runs there; the
path is #2 — a girder runtime-plane atop `@tegmentum/wasi-polyfill` (the
browser's own engine + a built WASI host/loader/policy substrate), with
S12's `girder:host` seam making it a port (three plugins) rather than a
rewrite.* **The edge node (#3) is declined** (D2) — it runs no actors in
the browser, so it does not answer the question, and is redundant given
the component-running substrate D6 names. **D4 (preemption) is resolved:**
density + worker escape — **Tier C** (cooperative shared context) for
turn-actors, **Tier W** (Web Worker + `terminate()`) for loop-actors and
the untrusted/unbounded, **Tier A** (reduction-counting instrumentation)
deferred as the BEAM-faithful upgrade. D5 (the browser walking skeleton),
the `girder:actor/host` plugin, the **Tier-C scheduler** (registry + mailbox
+ cooperative turn loop, `send` routing), **supervision** (trap → bounded
restart → Down), and the **S12 wasm control-actor as the supervision policy**
are **built and gated** in `web/`, and **request/reply via JSPI** (D7,
increment 6) — a suspending `host.call` parks the guest while a
cooperatively-concurrent scheduler runs the callee and resumes the caller —
is **built and gated** too, as is the §8.4 graceful-error split and the
**loop-actor** world (`run`/`recv`/`reply` via JSPI), the control plane
*driving* the full `girder:host/ctl` surface (**one-for-all** + **proactive
tick** + **instantiate-from-template**), and **Tier W** (worker-isolated
actors + `terminate()`, D4a) — **thirteen `c13_*` browser gates**. The
polyfill gained the async-options extension upstream (`RuntimeBindgen`
forwards `asyncMode`/`asyncImports`/`asyncExports`). Both D4 tiers are now
real (Tier C cooperative + Tier W worker-isolated); Tier A (reduction-counting
instrumentation) remains the deferred BEAM-faithful upgrade; loop-actor
supervision is gated; and **Tier-W actors are now routed through the registry**
(`send`/`call`/supervision reach worker-isolated actors — `c13_worker_routed`,
`c13_worker_deadline_restart`). All of S13's named refinements are built (including
worker→main outbound routing), and the **Tier-A mechanism** (shared-context
mid-turn fairness + kill via the `@yield` hook) is gated, and **automatic**
Tier-A instrumentation is gated too — for **core modules** (`c13_tier_a_auto_instrument`)
*and* for real **components** (`c13_tier_a_auto_component`, via jco's
`instantiateCore` seam): `wasm-opt --log-execution` + an injected `log_execution`
auto-kills a non-cooperating CPU-bound loop, software epochs, no worker. All three
D4 tiers are real and the BEAM-faithful upgrade is proven end to end — including
component mid-turn fairness via **selective instrumentation** (`c13_tier_a_component_fair`:
only `handle` suspends, ABI yields neutralized to `drop`). Tier A is complete for
both core modules and components (kill + fairness); the §18 no-starvation invariant
holds at every tier in the browser. **All S13 #2 items are built and gated.** The
Tier-A component paths now run through the polyfill's `RuntimeBindgen` like every
other actor — the polyfill gained `instrumentCore`/`instantiateCore` hooks
upstream (girder's earlier committed-jco-glue workaround is removed; `instrumentCore`
swaps in the build-time-instrumented core, `instantiateCore` injects `log_execution`).
The standing operator-side gap
is still **A1** (green CI on a real runner) — and the browser e2e adds a
second, node+Playwright leg not yet wired into `scripts/ci-local.sh`.
